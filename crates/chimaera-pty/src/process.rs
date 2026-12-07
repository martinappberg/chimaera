//! One bounded program on a pseudo-terminal, with no session around it: no
//! headless `Term`, no scrollback, no registry, no attachments. For a CLI
//! that refuses to run unless its stdin (and sometimes its stdout) is a
//! terminal, run by a daemon job that reads its output and types a line into
//! it (an agent's sign-in). The daemon on Windows uses it where Unix hands a
//! `tokio::process::Command` a pty end as stdio: a ConPTY owns the child's
//! creation, so there is no such end to hand.
//!
//! The same care as a session's spawn ([`crate::session`]): Ctrl+C is taken
//! back before the spawn, the child tree is a Job Object that dies with the
//! daemon, and the console's startup cursor query is answered (nobody else
//! will: no client ever attaches here). Dropping it ends the program's
//! console programs but not a program with windows it opened: the browser a
//! sign-in opens stays open, as it does on Unix. Output is one stream — a console
//! merges stdout and stderr — read on its own thread into a bounded channel;
//! input goes through another thread, since the pty's writer blocks.
//! Neither thread ever blocks the async reactor.

use std::io::{self, Read, Write};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
use tokio::io::{AsyncRead, ReadBuf};
use tokio::sync::{mpsc, watch};

use crate::lock_unpoisoned;

/// Output chunks held for a reader that is behind: with the 4 KiB reads below
/// at most 256 KiB, after which the reader thread waits (the program then
/// blocks on its own writes, as it would on a full pipe).
const OUTPUT_CHUNKS: usize = 64;
/// Writes queued for the writer thread (lines of typed input).
const INPUT_CHUNKS: usize = 8;

/// A cursor position report request (DSR 6). ConPTY sends one before
/// anything else and draws nothing until it is answered; a CLI may send its
/// own later. A fresh console starts at the top left, and nothing here keeps
/// a screen, so every one is answered with that.
const CURSOR_QUERY: &[u8] = b"\x1b[6n";
const CURSOR_REPLY: &[u8] = b"\x1b[1;1R";

/// A program running on its own pseudo-terminal. Dropping it ends the
/// program and every console program in its tree, as `kill_on_drop` plus a
/// process-group kill would, and lets the programs with windows it opened
/// live on (Windows: `ProcessTree::end_except_windowed`); [`Self::kill`]
/// ends those too.
pub struct PtyProcess {
    output: Option<PtyOutput>,
    input: PtyInput,
    pid: Option<u32>,
    exit: watch::Receiver<Option<Option<i32>>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    /// The program's Job Object (kill-on-close until this is dropped).
    /// `None` where adoption failed: the kill then ends the program alone.
    #[cfg(windows)]
    tree: Option<chimaera_core::proc::ProcessTree>,
    /// The console, until the program has exited (the wait thread closes it
    /// then) or this is dropped.
    console: Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>,
}

impl PtyProcess {
    /// After the program exits, how long the console is kept before it is
    /// closed: closing it is what ends the output stream on Windows (ConPTY
    /// keeps the pipe open for as long as the console lives), and the console
    /// needs a moment to draw the program's last words. A reader that wants
    /// those words waits at least this long past the exit for the output's end.
    pub const CLOSE_GRACE: Duration = Duration::from_millis(150);

    /// Run `command` (its program, arguments, working directory and
    /// environment changes; its stdio settings mean nothing here) on a new
    /// pseudo-terminal of `cols` x `rows`.
    ///
    /// The environment is the daemon's own plus `command`'s changes: an
    /// `env_clear()` on `command` cannot be seen through `std::process::Command`
    /// and is lost, so a caller that needs a clean environment removes each
    /// name it must not pass instead.
    ///
    /// Blocking but brief (open the console, create the process, adopt it into
    /// its job, start three threads), like `tokio::process::Command::spawn`,
    /// which async callers run in place too; nothing here waits on the program.
    pub fn spawn(command: &std::process::Command, cols: u16, rows: u16) -> io::Result<Self> {
        crate::validate_dimensions(cols, rows).map_err(io::Error::other)?;
        let pty = native_pty_system()
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(io::Error::other)?;
        // The daemon may have been started ignoring Ctrl+C; the program
        // would inherit that (`crate::session` does the same).
        #[cfg(windows)]
        if let Err(e) = chimaera_core::proc::take_ctrl_c() {
            tracing::warn!(error = %e, "Ctrl+C may not reach the program");
        }
        let mut child = pty
            .slave
            .spawn_command(builder(command))
            .map_err(io::Error::other)?;
        // Only the child holds the terminal now, so the output ends with it
        // on Unix (ConPTY: when the console is closed, below).
        drop(pty.slave);
        let pid = child.process_id();
        // Straight after the spawn: a grandchild started before this is
        // outside the job. Kill-on-close, so the tree never outlives the
        // daemon, which a Unix pty's hangup would see to.
        #[cfg(windows)]
        let tree = pid.and_then(|pid| {
            let tree = chimaera_core::proc::ProcessTree::adopt(pid)
                .map_err(|e| tracing::warn!(error = %e, "no job object for the program's tree"))
                .ok()?;
            if let Err(e) = tree.end_with_owner() {
                tracing::warn!(error = %e, "the program's tree may outlive the daemon");
            }
            // As a terminal's job: only an explicit breakaway leaves.
            if let Err(e) = tree.allow_breakaway() {
                tracing::warn!(error = %e, "a daemon the program starts will die with it");
            }
            Some(tree)
        });
        let killer = child.clone_killer();
        let mut reader = pty.master.try_clone_reader().map_err(io::Error::other)?;
        let mut writer = pty.master.take_writer().map_err(io::Error::other)?;
        let console = Arc::new(Mutex::new(Some(pty.master)));

        let (input_tx, mut input_rx) = mpsc::channel::<Bytes>(INPUT_CHUNKS);
        let (output_tx, output_rx) = mpsc::channel::<Bytes>(OUTPUT_CHUNKS);
        let (exit_tx, exit) = watch::channel(None);

        std::thread::Builder::new()
            .name("pty-process-write".into())
            .spawn(move || {
                while let Some(data) = input_rx.blocking_recv() {
                    if writer
                        .write_all(&data)
                        .and_then(|()| writer.flush())
                        .is_err()
                    {
                        break;
                    }
                }
            })?;

        {
            let replies = input_tx.clone();
            std::thread::Builder::new()
                .name("pty-process-read".into())
                .spawn(move || {
                    let mut buf = [0u8; 4096];
                    let mut output = Some(output_tx);
                    loop {
                        let n = match reader.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => n,
                            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                            Err(_) => break,
                        };
                        let chunk = answer_cursor_queries(&buf[..n], &replies);
                        // Once nobody reads, keep draining unkept: a console
                        // whose output pipe is full never finishes closing.
                        if let Some(tx) = &output {
                            if !chunk.is_empty() && tx.blocking_send(Bytes::from(chunk)).is_err() {
                                output = None;
                            }
                        }
                    }
                })?;
        }

        {
            let console = Arc::clone(&console);
            std::thread::Builder::new()
                .name("pty-process-wait".into())
                .spawn(move || {
                    let code = child.wait().ok().map(|s| s.exit_code() as i32);
                    let _ = exit_tx.send(Some(code));
                    std::thread::sleep(PtyProcess::CLOSE_GRACE);
                    // ClosePseudoConsole can wait for the console host to
                    // finish; this thread is the place to wait, but never
                    // under the lock (a `drop(lock().take())` would hold the
                    // guard for the whole close).
                    let closing = lock_unpoisoned(&console).take();
                    drop(closing);
                })?;
        }

        Ok(PtyProcess {
            output: Some(PtyOutput {
                rx: output_rx,
                pending: Bytes::new(),
            }),
            input: PtyInput { tx: input_tx },
            pid,
            exit,
            killer: Mutex::new(killer),
            #[cfg(windows)]
            tree,
            console,
        })
    }

    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// Everything the program writes to its terminal, in order: once, for
    /// whoever reads it (a task of its own, typically).
    pub fn take_output(&mut self) -> Option<PtyOutput> {
        self.output.take()
    }

    /// Typing into the program's terminal.
    pub fn input(&self) -> PtyInput {
        self.input.clone()
    }

    /// Wait for the program to exit: its exit code, `None` when it could not
    /// be read. Cancel-safe.
    pub async fn wait(&mut self) -> Option<i32> {
        match self.exit.wait_for(Option::is_some).await {
            Ok(code) => code.flatten(),
            // The wait thread is gone without a word: nothing to wait for.
            Err(_) => None,
        }
    }

    /// End the whole tree now, programs with windows included: the job on
    /// Windows, the program on Unix (where it leads its own session, so the
    /// pty's hangup reaches the rest when the console closes).
    pub fn kill(&self) {
        #[cfg(windows)]
        if let Some(tree) = &self.tree {
            tree.kill();
        }
        if self.exit.borrow().is_none() {
            let _ = lock_unpoisoned(&self.killer).kill();
        }
    }
}

impl Drop for PtyProcess {
    fn drop(&mut self) {
        // Unix: the program; the pty's hangup reaches the rest of its
        // session as the console closes, and a program with windows was
        // never in it. Windows: the program too when it has no job.
        #[cfg(windows)]
        let tree = self.tree.take();
        #[cfg(windows)]
        let program_alone = tree.is_none();
        #[cfg(not(windows))]
        let program_alone = true;
        if program_alone && self.exit.borrow().is_none() {
            let _ = lock_unpoisoned(&self.killer).kill();
        }
        // Ending the tree and closing the console both block for a moment
        // (see the wait thread); never on the reactor that drops this.
        let console = Arc::clone(&self.console);
        let _ = std::thread::Builder::new()
            .name("pty-process-close".into())
            .spawn(move || {
                // Its console programs, now: no wait for the console's own
                // close event to reach them. Windowed ones are let go.
                #[cfg(windows)]
                if let Some(tree) = tree {
                    tree.end_except_windowed();
                }
                // Out from under the lock first, then the (blocking) close.
                let closing = lock_unpoisoned(&console).take();
                drop(closing);
            });
    }
}

/// The program's terminal output. Ends (reads 0) once the program and the
/// console are gone.
pub struct PtyOutput {
    rx: mpsc::Receiver<Bytes>,
    pending: Bytes,
}

impl AsyncRead for PtyOutput {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.pending.is_empty() {
            match self.rx.poll_recv(cx) {
                Poll::Ready(Some(chunk)) => self.pending = chunk,
                Poll::Ready(None) => return Poll::Ready(Ok(())),
                Poll::Pending => return Poll::Pending,
            }
        }
        let n = self.pending.len().min(buf.remaining());
        buf.put_slice(&self.pending.split_to(n));
        Poll::Ready(Ok(()))
    }
}

/// Typing into the program's terminal.
#[derive(Clone)]
pub struct PtyInput {
    tx: mpsc::Sender<Bytes>,
}

impl PtyInput {
    /// Queue `bytes` as typed. `Err` once the terminal no longer takes input.
    pub async fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        self.tx
            .send(Bytes::copy_from_slice(bytes))
            .await
            .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))
    }
}

/// `command` as portable-pty's builder: program, arguments, working
/// directory, and each environment change (a removal included) on top of
/// the inherited environment. `get_envs` reports changes only, never an
/// `env_clear()`: a cleared command gets the daemon's full environment here.
fn builder(command: &std::process::Command) -> CommandBuilder {
    let mut cmd = CommandBuilder::new(command.get_program());
    cmd.args(command.get_args());
    if let Some(cwd) = command.get_current_dir() {
        cmd.cwd(cwd);
    }
    for (name, value) in command.get_envs() {
        match value {
            Some(value) => cmd.env(name, value),
            None => cmd.env_remove(name),
        }
    }
    cmd
}

/// Answer each cursor query in `chunk` and return the chunk without them. A
/// query split across two reads goes unanswered; ConPTY's own arrives whole,
/// as its first output.
fn answer_cursor_queries(chunk: &[u8], replies: &mpsc::Sender<Bytes>) -> Vec<u8> {
    let mut out = Vec::with_capacity(chunk.len());
    let mut rest = chunk;
    while let Some(at) = rest
        .windows(CURSOR_QUERY.len())
        .position(|w| w == CURSOR_QUERY)
    {
        out.extend_from_slice(&rest[..at]);
        // A full input queue means the program reads nothing; a lost reply
        // then costs nothing more.
        let _ = replies.try_send(Bytes::from_static(CURSOR_REPLY));
        rest = &rest[at + CURSOR_QUERY.len()..];
    }
    out.extend_from_slice(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_queries_are_answered_and_kept_off_the_output() {
        let (tx, mut rx) = mpsc::channel(4);
        let out = answer_cursor_queries(b"\x1b[6nhello\x1b[6n world", &tx);
        assert_eq!(out, b"hello world");
        assert_eq!(rx.try_recv().unwrap(), CURSOR_REPLY);
        assert_eq!(rx.try_recv().unwrap(), CURSOR_REPLY);
        assert!(rx.try_recv().is_err());
        assert_eq!(answer_cursor_queries(b"plain", &tx), b"plain");
    }

    const TIMEOUT: Duration = Duration::from_secs(30);

    /// A stand-in for a CLI login: refuses a stdin that isn't a terminal
    /// (exit 9), prints a page URL longer than the terminal is wide and its
    /// own pid, then exits 0 only on the line `abc`.
    fn login() -> std::process::Command {
        #[cfg(windows)]
        {
            let mut cmd = std::process::Command::new("powershell.exe");
            cmd.args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "if ([Console]::IsInputRedirected) { exit 9 }; \
                 [Console]::Out.WriteLine('pid=' + $PID); \
                 [Console]::Out.WriteLine('visit https://login.test/' + ('x' * 700) + ' now'); \
                 $c = [Console]::In.ReadLine(); \
                 if ($c -eq 'abc') { [Console]::Out.WriteLine('accepted'); exit 0 } else { exit 1 }",
            ]);
            cmd
        }
        #[cfg(unix)]
        {
            let mut cmd = std::process::Command::new("/bin/sh");
            cmd.args([
                "-c",
                "[ -t 0 ] || exit 9; echo \"pid=$$\"; \
                 printf 'visit https://login.test/%0700d now\\n' 0 | tr 0 x; \
                 read c; [ \"$c\" = abc ] && echo accepted",
            ]);
            cmd
        }
    }

    /// Return as typed by a terminal's user.
    const ENTER: &str = if cfg!(windows) { "\r" } else { "\n" };

    /// Read `output` until `text` (controls stripped of nothing but CR and
    /// LF, so a wrapped line would not match) appears; everything read.
    async fn read_until(output: &mut PtyOutput, text: &str) -> String {
        use tokio::io::AsyncReadExt;
        let mut seen = Vec::new();
        let mut buf = [0u8; 4096];
        tokio::time::timeout(TIMEOUT, async {
            while !String::from_utf8_lossy(&seen).contains(text) {
                let n = output.read(&mut buf).await.unwrap();
                assert!(n > 0, "output ended: {}", String::from_utf8_lossy(&seen));
                seen.extend_from_slice(&buf[..n]);
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{text:?} never came: {}", String::from_utf8_lossy(&seen)));
        String::from_utf8_lossy(&seen).into_owned()
    }

    fn pid_in(text: &str) -> u32 {
        let at = text.find("pid=").expect("pid printed") + 4;
        text[at..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse()
            .unwrap()
    }

    #[tokio::test]
    async fn a_login_that_needs_a_terminal_shows_its_page_and_takes_a_typed_line() {
        let mut process = PtyProcess::spawn(&login(), crate::MAX_TERMINAL_COLS, 24).unwrap();
        let mut output = process.take_output().unwrap();
        let url = format!("https://login.test/{}", "x".repeat(700));
        // Wider than the terminal, yet whole: the page URL survives the wrap.
        let seen = read_until(&mut output, &url).await;
        process
            .input()
            .write_all(format!("abc{ENTER}").as_bytes())
            .await
            .unwrap();
        read_until(&mut output, "accepted").await;
        let code = tokio::time::timeout(TIMEOUT, process.wait()).await.unwrap();
        assert_eq!(code, Some(0), "{seen}");
        // The output ends once the program and its console are gone.
        let rest = tokio::time::timeout(TIMEOUT, async {
            use tokio::io::AsyncReadExt;
            let mut rest = Vec::new();
            output.read_to_end(&mut rest).await.map(|_| rest)
        })
        .await
        .expect("the output ends after the exit");
        assert!(rest.is_ok());
    }

    #[tokio::test]
    async fn kill_ends_the_whole_tree_and_the_output() {
        #[cfg(windows)]
        let tree = {
            let mut cmd = std::process::Command::new("powershell.exe");
            cmd.args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "$p = Start-Process -PassThru -NoNewWindow ping -ArgumentList '-n','120','127.0.0.1'; \
                 [Console]::Out.WriteLine('pid=' + $p.Id + ' up'); \
                 [Console]::In.ReadLine()",
            ]);
            cmd
        };
        #[cfg(unix)]
        let tree = {
            let mut cmd = std::process::Command::new("/bin/sh");
            cmd.args(["-c", "sleep 120 & echo \"pid=$! up\"; read x"]);
            cmd
        };
        let mut process = PtyProcess::spawn(&tree, 80, 24).unwrap();
        let mut output = process.take_output().unwrap();
        let seen = read_until(&mut output, " up").await;
        let grandchild = pid_in(&seen);
        let leader = process.pid().unwrap();
        process.kill();
        tokio::time::timeout(TIMEOUT, process.wait())
            .await
            .expect("the program ends on a kill");
        tokio::time::timeout(TIMEOUT, async {
            use tokio::io::AsyncReadExt;
            let mut rest = Vec::new();
            let _ = output.read_to_end(&mut rest).await;
        })
        .await
        .expect("the output ends after a kill");
        drop(process);
        let deadline = std::time::Instant::now() + TIMEOUT;
        while chimaera_core::proc::pid_alive(grandchild) || chimaera_core::proc::pid_alive(leader) {
            // Unix: the pty's hangup reaches the sleeper once the console
            // closes, a moment after the leader went.
            assert!(
                std::time::Instant::now() < deadline,
                "a process outlived the kill"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// A sign-in that opens a browser and is then dropped (it finished, or
    /// its job was cancelled): its console programs end, the browser stays.
    /// `wscript.exe` sleeping stands in for the browser: a program with
    /// windows that shows none.
    #[cfg(windows)]
    #[tokio::test]
    async fn dropping_it_ends_its_console_programs_but_not_a_window_it_opened() {
        let script = chimaera_core::test_support::temp_path(format!(
            "chimaera-pty-process-gui-{}.vbs",
            std::process::id()
        ));
        std::fs::write(&script, "WScript.Sleep 120000\r\n").unwrap();
        let mut cmd = std::process::Command::new("powershell.exe");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!(
                "$w = Start-Process -PassThru wscript.exe -ArgumentList '\"{}\"'; \
                 $p = Start-Process -PassThru -NoNewWindow ping -ArgumentList '-n','120','127.0.0.1'; \
                 [Console]::Out.WriteLine('pid=' + $p.Id + ' window=' + $w.Id + ' up'); \
                 [Console]::In.ReadLine()",
                script.display()
            ),
        ]);
        let mut process = PtyProcess::spawn(&cmd, 80, 24).unwrap();
        let mut output = process.take_output().unwrap();
        let seen = read_until(&mut output, " up").await;
        let console = pid_in(&seen);
        let window: u32 = seen
            .split("window=")
            .nth(1)
            .and_then(|rest| rest.split(' ').next()?.parse().ok())
            .expect("the window's pid");
        struct Reap([u32; 2]);
        impl Drop for Reap {
            fn drop(&mut self) {
                for pid in self.0 {
                    chimaera_core::proc::kill_pid(pid);
                }
            }
        }
        let _reap = Reap([console, window]);
        drop(process);
        let deadline = std::time::Instant::now() + TIMEOUT;
        while chimaera_core::proc::pid_alive(console) {
            assert!(
                std::time::Instant::now() < deadline,
                "a console program outlived the drop"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(
            chimaera_core::proc::pid_alive(window),
            "the window the program opened was closed with it"
        );
    }
}
