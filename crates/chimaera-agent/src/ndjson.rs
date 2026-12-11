//! Line-oriented JSON transport over a child process's stdio.
//!
//! Shared by both agent clients: Claude's stream-json and Codex's app-server
//! are the same framing (one JSON object per line on stdin/stdout). stderr is
//! kept as a small tail ring — when a handshake fails, those bytes are the
//! only diagnostic the daemon has.

use std::collections::VecDeque;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

/// stderr kept for diagnostics only — a runaway child must not grow memory.
const STDERR_TAIL_BUDGET: usize = 8 * 1024;
/// Empty lines still allocate ring entries; the byte budget alone does not
/// bound them.
const STDERR_TAIL_LINES: usize = 256;
/// Hard ceiling on a single stdout line. A real stream-json / app-server frame
/// (diffs, small inline images) fits well under this; a child that emits bytes
/// without a newline (binary garbage, a wedged CLI) must never grow the read
/// buffer without bound on a shared login node — the overflow is discarded.
const MAX_STDOUT_LINE_BYTES: usize = 8 * 1024 * 1024;
/// stderr is diagnostics only; a much tighter per-line cap suffices.
const MAX_STDERR_LINE_BYTES: usize = 16 * 1024;

/// A length-capped async line reader. Unlike [`tokio::io::Lines`], the buffer
/// for one line can never exceed `max`: once a line reaches the cap the reader
/// keeps consuming (and discarding) input until the next newline, so a child
/// that never emits `\n` cannot blow the daemon's RSS budget.
///
/// The line being assembled lives on the reader, not in the future, so
/// `next_line` is cancel-safe: a driver `select!` or a `recv` timeout that
/// drops a read midway keeps the bytes already consumed for the next call.
struct CappedLines<R> {
    reader: BufReader<R>,
    max: usize,
    partial: Vec<u8>,
    overflowed: bool,
}

impl<R: AsyncRead + Unpin> CappedLines<R> {
    fn new(inner: R, max: usize) -> Self {
        Self {
            reader: BufReader::new(inner),
            max,
            partial: Vec::new(),
            overflowed: false,
        }
    }

    /// Next line without its trailing `\n`. `Ok(None)` = EOF. Invalid UTF-8 is
    /// replaced lossily rather than failing the session.
    async fn next_line(&mut self) -> std::io::Result<Option<String>> {
        loop {
            let available = self.reader.fill_buf().await?;
            if available.is_empty() {
                if self.partial.is_empty() && !self.overflowed {
                    return Ok(None);
                }
                break;
            }
            match available.iter().position(|&b| b == b'\n') {
                Some(pos) => {
                    push_capped(
                        &mut self.partial,
                        &available[..pos],
                        self.max,
                        &mut self.overflowed,
                    );
                    self.reader.consume(pos + 1);
                    break;
                }
                None => {
                    let len = available.len();
                    push_capped(&mut self.partial, available, self.max, &mut self.overflowed);
                    self.reader.consume(len);
                }
            }
        }
        if std::mem::take(&mut self.overflowed) {
            tracing::warn!(cap = self.max, "agent output line exceeded cap; truncated");
        }
        Ok(Some(
            String::from_utf8_lossy(&std::mem::take(&mut self.partial)).into_owned(),
        ))
    }
}

/// Append `chunk` to `buf` but never past `max`; flag once truncation begins.
fn push_capped(buf: &mut Vec<u8>, chunk: &[u8], max: usize, overflowed: &mut bool) {
    let room = max.saturating_sub(buf.len());
    if chunk.len() > room {
        buf.extend_from_slice(&chunk[..room]);
        *overflowed = true;
    } else {
        buf.extend_from_slice(chunk);
    }
}

/// A spawned agent process speaking newline-delimited JSON on stdio. Holds
/// its three independently-owned halves so framing, spawn, and shutdown have
/// exactly one implementation, shared by the probe clients (which use the
/// whole child) and the driver harness (which [`split`](Self::split)s it).
pub struct JsonlChild {
    sink: JsonlSink,
    stream: JsonlStream,
    guard: ChildGuard,
}

impl JsonlChild {
    pub fn spawn(
        bin: &str,
        args: &[String],
        cwd: &Path,
        env: &[(String, String)],
        env_remove: &[String],
    ) -> Result<Self> {
        let mut cmd = Command::from(chimaera_core::proc::command(bin));
        // Its own tree: the executable can be a launcher (npm's codex entry
        // is a node script around the native binary), and killing only the
        // direct child would strand that native process, still running and
        // still holding the stdout pipe open. A process group on Unix, a
        // Job Object adopted right after spawn on Windows.
        chimaera_core::proc::TreePolicy::default().prepare(cmd.as_std_mut());
        cmd.args(args)
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // The daemon owns the child's lifetime; a dropped session must
            // never leave an orphaned agent billing in the background.
            .kill_on_drop(true);
        for (k, v) in env {
            cmd.env(k, v);
        }
        // Strip inherited launcher-context vars AFTER the adds (disjoint sets
        // today, but removal winning is the safe invariant).
        for k in env_remove {
            cmd.env_remove(k);
        }
        let mut child = cmd
            .spawn()
            .with_context(|| format!("failed to spawn {bin}"))?;
        // Without the tree only the direct child is killable (kill_on_drop);
        // a session still runs, so a failed adopt is logged, not fatal.
        let tree = child.id().and_then(|pid| {
            match chimaera_core::proc::TreePolicy::default().take(pid) {
                Ok(tree) => {
                    // Kill-on-close (Windows), so a daemon killed outright
                    // takes the agent and its children with it: a restarted
                    // daemon resumes the conversation with a fresh agent and
                    // must not find the old one still working on it. A
                    // planned restart ends every agent before it exits
                    // anyway (`stop_all_for_exit`), sparing only the
                    // programs with windows it opened
                    // (`ChildGuard::end_tree`). Set apart from the policy so
                    // a failure here keeps the tree.
                    if let Err(err) = tree.set_end_with_owner(true) {
                        tracing::warn!(%err, bin, "the agent may outlive a crashed daemon");
                    }
                    Some(tree)
                }
                Err(err) => {
                    tracing::warn!(%err, bin, "agent process tree not adopted");
                    None
                }
            }
        });

        let stdin = child.stdin.take().context("child stdin unavailable")?;
        let stdout = child.stdout.take().context("child stdout unavailable")?;
        let stderr = child.stderr.take().context("child stderr unavailable")?;

        let stderr_tail: Arc<Mutex<VecDeque<String>>> = Arc::default();
        let tail = Arc::clone(&stderr_tail);
        let stderr_task = tokio::spawn(async move {
            let mut lines = CappedLines::new(stderr, MAX_STDERR_LINE_BYTES);
            while let Ok(Some(line)) = lines.next_line().await {
                let mut tail = tail.lock().expect("stderr tail lock");
                tail.push_back(line);
                let mut total: usize = tail.iter().map(|l| l.len()).sum();
                // The newest line stays even when it alone exceeds the byte
                // budget (a line can be up to MAX_STDERR_LINE_BYTES): popping
                // it would turn a long stack trace into an empty tail.
                while (total > STDERR_TAIL_BUDGET && tail.len() > 1)
                    || tail.len() > STDERR_TAIL_LINES
                {
                    match tail.pop_front() {
                        Some(dropped) => total -= dropped.len(),
                        None => break,
                    }
                }
            }
        });

        Ok(Self {
            sink: JsonlSink { stdin },
            stream: JsonlStream {
                lines: CappedLines::new(stdout, MAX_STDOUT_LINE_BYTES),
                frames: 0,
            },
            guard: ChildGuard {
                child,
                tree,
                #[cfg(windows)]
                ctrl_break: false,
                stderr_tail,
                stderr_task,
            },
        })
    }

    /// Write one JSON value as a single line and flush it.
    pub async fn send(&mut self, value: &Value) -> Result<()> {
        self.sink.send(value).await
    }

    /// Next JSON line from stdout, bounded by `timeout`. `Ok(None)` means EOF
    /// (child closed stdout). Non-JSON lines are skipped with a warning rather
    /// than failing the session — one stray diagnostic line must not kill a
    /// conversation.
    pub async fn recv(&mut self, timeout: Duration) -> Result<Option<Value>> {
        tokio::time::timeout(timeout, self.stream.next())
            .await
            .context("timed out waiting for agent output")?
    }

    /// Last stderr lines, for handshake-failure diagnostics.
    pub fn stderr_tail(&self) -> String {
        self.guard.stderr_tail()
    }

    /// Close stdin (the polite shutdown for both protocols), give the child a
    /// grace period to exit, then kill it.
    pub async fn shutdown(self, grace: Duration) -> Result<Option<i32>> {
        drop(self.sink);
        Ok(self.guard.shutdown(grace).await)
    }

    /// The child's pid: on Unix also its process group's id, on Windows the
    /// first process of its Job Object.
    pub fn pid(&self) -> Option<u32> {
        self.guard.child.id()
    }

    /// Windows: a question-only handle on the child's Job Object, so the
    /// host can ask what a stop would end. `None` when the tree was not
    /// adopted or the handle could not be duplicated.
    #[cfg(windows)]
    pub fn tree_view(&self) -> Option<chimaera_core::proc::TreeView> {
        self.guard.tree.as_ref()?.view().ok()
    }

    /// Split into independently-owned halves so a driver can `select!` over
    /// inbound frames and outbound commands without fighting the borrow of a
    /// single struct.
    pub fn split(self) -> (JsonlSink, JsonlStream, ChildGuard) {
        (self.sink, self.stream, self.guard)
    }
}

/// Write half of a split [`JsonlChild`].
pub struct JsonlSink {
    stdin: ChildStdin,
}

impl JsonlSink {
    pub async fn send(&mut self, value: &Value) -> Result<()> {
        let mut line = serde_json::to_vec(value)?;
        line.push(b'\n');
        self.stdin
            .write_all(&line)
            .await
            .context("agent stdin write")?;
        self.stdin.flush().await.context("agent stdin flush")?;
        Ok(())
    }
}

/// Read half of a split [`JsonlChild`]. stderr diagnostics stay with the
/// [`ChildGuard`] half, so the split read loop carries only stdout framing.
pub struct JsonlStream {
    lines: CappedLines<ChildStdout>,
    frames: u64,
}

impl JsonlStream {
    /// How many JSON frames the agent has written so far: whether a startup
    /// that ran out of time had heard from the agent at all.
    pub fn frames_read(&self) -> u64 {
        self.frames
    }

    /// Next JSON frame, no deadline — an idle agent is silent for as long as
    /// the user thinks. `Ok(None)` = EOF.
    pub async fn next(&mut self) -> Result<Option<Value>> {
        loop {
            let line = self.lines.next_line().await.context("agent stdout read")?;
            let Some(line) = line else {
                return Ok(None);
            };
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<Value>(&line) {
                Ok(value) => {
                    self.frames += 1;
                    return Ok(Some(value));
                }
                Err(err) => {
                    tracing::warn!(%err, line = %truncate(&line, 200), "skipping non-JSON agent output line");
                }
            }
        }
    }
}

/// Bound on waiting for the stderr reader to drain after the child died —
/// EOF is immediate once the last write end closes; the bound covers a
/// grandchild that inherited the fd and outlives the agent.
const STDERR_SETTLE: Duration = Duration::from_secs(1);

/// Owns the child for lifecycle: bounded shutdown, kill, stderr diagnostics.
pub struct ChildGuard {
    child: Child,
    /// The child's tree: its process group on Unix, named by the leader's
    /// pid, so it is signalled only while the leader is unreaped; its Job
    /// Object on Windows, named by handle, so it stays valid after the
    /// leader is reaped. `None` once ended, or when adoption failed.
    tree: Option<chimaera_core::proc::ProcessTree>,
    /// Whether [`Self::terminate`] sends Ctrl+Break ([`Self::stop_with_ctrl_break`]).
    #[cfg(windows)]
    ctrl_break: bool,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
    stderr_task: tokio::task::JoinHandle<()>,
}

impl ChildGuard {
    /// Ask the child to stop: SIGTERM, the stop both CLIs handle. Claude's
    /// handler ends its background tasks (Bash shells and Monitors, which it
    /// starts DETACHED, in their own sessions) and exits in ~0.3 s; a closed
    /// stdin alone left its background shell running past the grace, stopped
    /// only the Monitor, and woke a (billed) turn to react to that stop — and
    /// the grace's SIGKILL then orphans whatever is left on the host. Codex
    /// exits 0 either way. Live-probed claude 2.1.281 / codex 0.156.1
    /// (PROTOCOL.md Pass 32). A no-op once the child has been reaped (tokio
    /// clears the pid then, so a recycled pid is never signalled).
    ///
    /// Windows has no SIGTERM. Its stand-in is Ctrl+Break into the child's
    /// own hidden console (`proc::terminate_pid`), sent only when the
    /// driver said the agent stops cleanly on it
    /// ([`Self::stop_with_ctrl_break`]): an agent without a handler is ended
    /// by Windows' default one at once (`STATUS_CONTROL_C_EXIT`), cutting
    /// short whatever it was writing, where a closed stdin lets it exit on its
    /// own. Otherwise this does nothing there: the closed stdin and the
    /// shutdown grace are the only notice, and the grace ends in a kill of the
    /// whole job.
    ///
    /// Windows: the break borrows the agent's console under a process-wide
    /// lock and, while the daemon's own console is closing, waits on the
    /// thread that handles that close; it runs on a blocking thread, never
    /// on a reactor worker, and this waits for it.
    pub async fn terminate(&self) {
        #[cfg(windows)]
        if !self.ctrl_break {
            return;
        }
        let Some(pid) = self.child.id() else {
            return;
        };
        #[cfg(unix)]
        chimaera_core::proc::terminate_pid(pid);
        #[cfg(windows)]
        let _ = tokio::task::spawn_blocking(move || chimaera_core::proc::terminate_pid(pid)).await;
    }

    /// Windows: let [`Self::terminate`] send Ctrl+Break, for an agent whose
    /// own handler stops it the way SIGTERM does on Unix
    /// ([`crate::driver::Driver::stops_on_ctrl_break`]). A no-op on Unix,
    /// where SIGTERM always goes.
    pub fn stop_with_ctrl_break(&mut self, yes: bool) {
        #[cfg(windows)]
        {
            self.ctrl_break = yes;
        }
        #[cfg(not(windows))]
        let _ = yes;
    }

    /// Give the child a grace period after sinks were dropped, then kill. The
    /// harness's only reap path — an unbounded wait can't leak a lingering
    /// child (a normally-exiting one returns its status within the grace).
    pub async fn shutdown(self, grace: Duration) -> Option<i32> {
        self.shutdown_with_stderr(grace).await.0
    }

    /// Reap like [`Self::shutdown`] and return the SETTLED stderr tail with
    /// the status: the reader task gets a bounded moment to drain the pipe
    /// after the child died. A fast-crashing child otherwise loses the race
    /// and its failure diagnostics read as an empty tail.
    ///
    /// On unix the whole process group is SIGKILLed once the leader has
    /// exited or the grace has run out, so a launcher's native child or a
    /// helper left in the group does not outlive the session. The leader's
    /// exit is observed without reaping it (`exited_unreaped`), so its pid,
    /// and with it the group id, cannot be recycled before the group kill.
    ///
    /// On Windows the job is ended at the same point: when the leader has
    /// exited or the grace has run out. The job handle, not a pid, names the
    /// tree, so reaping the leader first is safe there. Programs with windows
    /// the agent opened (a browser, an editor) are spared
    /// ([`Self::end_tree`]).
    pub async fn shutdown_with_stderr(mut self, grace: Duration) -> (Option<i32>, String) {
        let deadline = Instant::now() + grace;
        #[cfg(unix)]
        if let Some(pid) = self.child.id() {
            while Instant::now() < deadline && !exited_unreaped(pid) {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            self.end_tree().await;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        let status = match tokio::time::timeout(remaining, self.child.wait()).await {
            Ok(Ok(status)) => {
                #[cfg(windows)]
                self.end_tree().await;
                status.code()
            }
            _ => {
                #[cfg(windows)]
                self.end_tree().await;
                self.child.start_kill().ok();
                self.child.wait().await.ok().and_then(|s| s.code())
            }
        };
        let _ = tokio::time::timeout(STDERR_SETTLE, &mut self.stderr_task).await;
        let tail = self.stderr_tail();
        (status, tail)
    }

    pub fn stderr_tail(&self) -> String {
        let tail = self.stderr_tail.lock().expect("stderr tail lock");
        tail.iter().cloned().collect::<Vec<_>>().join("\n")
    }

    /// End the tree once, except for the programs with windows the agent
    /// opened and what they started (`ProcessTree::end_except_windowed`): a
    /// browser it opened for a sign-in, an editor it opened on a file. Its
    /// console programs, and theirs, end. Unix: SIGKILL to the group (a
    /// program there opens a window outside it), called only while the
    /// leader is unreaped. Later calls (the drop after a shutdown) are
    /// no-ops.
    async fn end_tree(&mut self) {
        let Some(tree) = self.tree.take() else {
            return;
        };
        // A group signal is one syscall; the Windows sweep reads
        // executables' headers and waits on exits.
        #[cfg(unix)]
        tree.end_except_windowed();
        #[cfg(windows)]
        let _ = tokio::task::spawn_blocking(move || tree.end_except_windowed()).await;
    }
}

impl Drop for ChildGuard {
    /// A shutdown future dropped midway (its caller cancelled) or a guard
    /// never shut down still ends the tree and its stderr reader: a
    /// descendant holding the stderr pipe would otherwise keep the reader
    /// task alive, and the tree running, after the session is gone. A no-op
    /// for an ended tree, and on Unix for a reaped child (tokio clears its
    /// pid then, and the group id may be another's).
    fn drop(&mut self) {
        self.stderr_task.abort();
        #[cfg(unix)]
        if self.child.id().is_some() {
            if let Some(tree) = self.tree.take() {
                tree.end_except_windowed();
            }
        }
        // The same end as `end_tree`, on a thread of its own: a drop
        // can't wait, and the sweep blocks.
        #[cfg(windows)]
        if let Some(tree) = self.tree.take() {
            let _ = std::thread::Builder::new()
                .name("agent-tree-end".into())
                .spawn(move || tree.end_except_windowed());
        }
    }
}

/// Whether our direct child has exited, without reaping it (its pid, and so
/// its process-group id, stays reserved until the real wait).
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn exited_unreaped(pid: u32) -> bool {
    let mut info = std::mem::MaybeUninit::<nix::libc::siginfo_t>::zeroed();
    // SAFETY: waitid writes into `info`; WNOWAIT leaves the child waitable.
    let result = unsafe {
        nix::libc::waitid(
            nix::libc::P_PID,
            pid,
            info.as_mut_ptr(),
            nix::libc::WEXITED | nix::libc::WNOHANG | nix::libc::WNOWAIT,
        )
    };
    if result != 0 {
        // ECHILD: already reaped, nothing left to wait for. Any other error
        // (EINTR, a rejected flag) says nothing about the child; reporting
        // it as an exit would cut the grace short and SIGKILL the group
        // before the leader's own SIGTERM cleanup has run.
        return std::io::Error::last_os_error().raw_os_error() == Some(nix::libc::ECHILD);
    }
    // SAFETY: zero-initialised and possibly written by waitid above.
    let info = unsafe { info.assume_init() };
    #[cfg(target_os = "macos")]
    let observed = info.si_pid;
    #[cfg(target_os = "linux")]
    // SAFETY: si_pid is valid for a WEXITED waitid result.
    let observed = unsafe { info.si_pid() };
    observed == pid as i32
}
#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn exited_unreaped(_: u32) -> bool {
    false
}

fn truncate(s: &str, max: usize) -> &str {
    match s.char_indices().nth(max) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn partial_output_survives_canceled_line_reads() {
        let (mut input, output) = tokio::io::duplex(256);
        let mut lines = CappedLines::new(output, 32);
        input.write_all(b"{\"proof\":").await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(20), lines.next_line())
                .await
                .is_err()
        );
        assert!(!lines.partial.is_empty());
        input.write_all(b"true}\n").await.unwrap();
        assert_eq!(
            lines.next_line().await.unwrap().unwrap(),
            "{\"proof\":true}"
        );
        assert!(lines.partial.is_empty());
        input.write_all(&[b'x'; 64]).await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(20), lines.next_line())
                .await
                .is_err()
        );
        assert_eq!(lines.partial.len(), 32);
        assert!(lines.overflowed);
        input.write_all(b"\n{}").await.unwrap();
        assert_eq!(lines.next_line().await.unwrap().unwrap().len(), 32);
    }

    #[tokio::test]
    async fn blank_stderr_lines_cannot_grow_the_diagnostic_ring() {
        let child = JsonlChild::spawn(
            "/bin/sh",
            &["-c".into(), "i=0; while [ $i -lt 10000 ]; do printf '\\n' >&2; i=$((i+1)); done; printf 'tail-marker\\n' >&2".into()],
            Path::new("/"),
            &[],
            &[],
        )
        .unwrap();
        let (sink, _stream, guard) = child.split();
        drop(sink);
        let (status, tail) = guard.shutdown_with_stderr(Duration::from_secs(5)).await;
        assert_eq!(status, Some(0));
        assert!(tail.ends_with("tail-marker"));
        assert!(tail.lines().count() <= STDERR_TAIL_LINES);
    }

    #[tokio::test]
    async fn an_oversize_stderr_line_is_kept_not_dropped() {
        let over_budget = STDERR_TAIL_BUDGET + 1024;
        let child = JsonlChild::spawn(
            "/bin/sh",
            &[
                "-c".into(),
                format!("head -c {over_budget} /dev/zero | tr '\\0' x >&2; printf '\\n' >&2"),
            ],
            Path::new("/"),
            &[],
            &[],
        )
        .unwrap();
        let (sink, _stream, guard) = child.split();
        drop(sink);
        let (status, tail) = guard.shutdown_with_stderr(Duration::from_secs(5)).await;
        assert_eq!(status, Some(0));
        assert_eq!(tail.trim_end().len(), over_budget, "{}", tail.len());
    }

    #[tokio::test]
    async fn dropping_a_guard_cancels_its_stderr_reader() {
        let child = JsonlChild::spawn(
            "/bin/sh",
            &["-c".into(), "read ignored".into()],
            Path::new("/"),
            &[],
            &[],
        )
        .unwrap();
        let (_sink, _stream, mut guard) = child.split();
        // Model a pipe kept open by a detached descendant: killing the direct
        // child cannot make this reader finish by itself.
        let reader = std::mem::replace(
            &mut guard.stderr_task,
            tokio::spawn(std::future::pending::<()>()),
        );
        reader.abort();
        let reader = guard.stderr_task.abort_handle();
        drop(guard);
        tokio::time::timeout(Duration::from_secs(1), async {
            while !reader.is_finished() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    // Model npm's codex entry: a launcher that forwards TERM to its native
    // child, which ignores it. Both hold stdout until they exit; the native
    // child would on its own exit only after 6 s.
    async fn launcher_cleanup(cancel_shutdown: bool) {
        let child = JsonlChild::spawn(
            "/bin/sh",
            &[
                "-c".into(),
                r#"
native=
trap 'if [ -n "$native" ]; then kill -TERM "$native"; fi' TERM
/bin/sh -c 'trap "" TERM INT HUP; printf "{\"ready\":true}\n"; sleep 6' &
native=$!
wait "$native"
wait "$native"
"#
                .into(),
            ],
            Path::new("/"),
            &[],
            &[],
        )
        .unwrap();
        let (sink, mut stream, guard) = child.split();
        let owns_group = {
            let pid = guard.child.id().unwrap() as i32;
            // The unreaped child pins this pid while it is inspected.
            unsafe { nix::libc::getpgid(pid) == pid && pid != nix::libc::getpgrp() }
        };
        let ready = tokio::time::timeout(Duration::from_secs(1), stream.next()).await;
        guard.terminate().await;
        drop(sink);
        let stopped = if cancel_shutdown {
            // Drop the shutdown future while its grace is still running.
            tokio::time::timeout(
                Duration::from_millis(20),
                guard.shutdown(Duration::from_secs(3)),
            )
            .await
            .is_err()
        } else {
            guard.shutdown(Duration::from_secs(3)).await;
            true
        };
        let eof = tokio::time::timeout(Duration::from_millis(500), stream.next()).await;
        let closed_promptly = matches!(eof, Ok(Ok(None)));
        // Without the fix the native child outlives the launcher; let it end
        // on its own before asserting, so a failing run leaves nothing behind.
        let settled = closed_promptly
            || matches!(
                tokio::time::timeout(Duration::from_secs(8), stream.next()).await,
                Ok(Ok(None))
            );
        drop(stream);
        assert!(settled, "finite launcher/native pipe did not settle");
        assert!(matches!(ready, Ok(Ok(Some(ref frame))) if frame["ready"] == true));
        assert!(stopped, "shutdown did not reach its intended cutpoint");
        assert!(
            closed_promptly,
            "native child survived launcher teardown (own group: {owns_group})"
        );
        assert!(owns_group, "the launcher inherited the daemon's group");
    }

    #[tokio::test]
    async fn launcher_shutdown_ends_its_native_child() {
        launcher_cleanup(false).await;
    }

    #[tokio::test]
    async fn canceled_launcher_shutdown_still_ends_its_native_child() {
        launcher_cleanup(true).await;
    }

    /// A child that exits on its own is reaped as soon as it does, and what
    /// it left running in its process group is still ended.
    #[tokio::test]
    async fn an_exited_child_is_reaped_at_once_and_its_group_ended() {
        let child = JsonlChild::spawn(
            "/bin/sh",
            &["-c".into(), "sleep 30 & exit 3".into()],
            Path::new("/"),
            &[],
            &[],
        )
        .unwrap();
        let (_sink, _stream, guard) = child.split();
        let group = guard.child.id().unwrap() as i32;
        let started = Instant::now();
        let status = guard.shutdown(Duration::from_secs(10)).await;
        assert_eq!(status, Some(3));
        assert!(
            started.elapsed() < Duration::from_millis(1500),
            "{:?}",
            started.elapsed()
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while nix::sys::signal::killpg(nix::unistd::Pid::from_raw(group), None).is_ok() {
            assert!(Instant::now() < deadline, "the background sleep survived");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use chimaera_core::proc::pid_alive;

    /// A leader that starts a long-lived grandchild, reports both pids as one
    /// JSON line, then waits on stdin like an agent. The grandchild's ping
    /// output shares stdout; non-JSON lines are skipped by the stream.
    fn spawn_leader_with_grandchild() -> JsonlChild {
        let script = "$g = Start-Process -PassThru -NoNewWindow -FilePath ping.exe \
                      -ArgumentList '-n','120','127.0.0.1'; \
                      [Console]::Out.WriteLine('{\"leader\":' + $PID + ',\"grandchild\":' + $g.Id + '}'); \
                      [Console]::Out.Flush(); [Console]::In.ReadToEnd() | Out-Null; Start-Sleep 120";
        JsonlChild::spawn(
            "powershell.exe",
            &[
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-Command".into(),
                script.into(),
            ],
            &std::env::temp_dir(),
            &[],
            &[],
        )
        .expect("spawn powershell")
    }

    /// The leader's first JSON line; a leader that stays silent panics
    /// with what it wrote to stderr.
    async fn frame(stream: &mut JsonlStream, guard: &ChildGuard) -> serde_json::Value {
        match tokio::time::timeout(Duration::from_secs(60), stream.next()).await {
            Ok(frame) => frame
                .expect("read")
                .unwrap_or_else(|| panic!("EOF before a frame; stderr: {}", guard.stderr_tail())),
            Err(_) => panic!(
                "leader did not report within 60 s; stderr: {}",
                guard.stderr_tail()
            ),
        }
    }

    async fn pids(stream: &mut JsonlStream, guard: &ChildGuard) -> (u32, u32) {
        let frame = frame(stream, guard).await;
        let pid = |key: &str| u32::try_from(frame[key].as_u64().expect(key)).expect(key);
        (pid("leader"), pid("grandchild"))
    }

    async fn gone(pid: u32) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while pid_alive(pid) {
            if Instant::now() > deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        true
    }

    #[tokio::test]
    async fn shutdown_ends_the_leader_and_its_grandchild() {
        let (sink, mut stream, guard) = spawn_leader_with_grandchild().split();
        let (leader, grandchild) = pids(&mut stream, &guard).await;
        assert!(pid_alive(grandchild));
        guard.terminate().await;
        drop(sink);
        // The leader outlives its closed stdin (it sleeps), so the grace
        // runs out and the job kill ends both.
        guard.shutdown(Duration::from_millis(500)).await;
        assert!(gone(leader).await, "leader survived shutdown");
        assert!(gone(grandchild).await, "grandchild survived shutdown");
    }

    /// An agent that opened a program with windows (a browser for a sign-in,
    /// an editor on a file) leaves it open when it stops; its console
    /// programs end with it. `wscript.exe` showing a dialog stands in for
    /// the browser: a program with a visible window, which is what the stop
    /// spares (a windowed program that shows nothing is ended like a console
    /// one). The pids are reported only once the window shows.
    #[tokio::test]
    async fn shutdown_spares_a_window_the_agent_opened() {
        let script = chimaera_core::test_support::temp_path(format!(
            "chimaera-agent-gui-{}.vbs",
            std::process::id()
        ));
        std::fs::write(
            &script,
            "CreateObject(\"WScript.Shell\").Popup \"chimaera-agent test window\", 120\r\n",
        )
        .unwrap();
        // Progress goes to stderr so a leader that never reports says how
        // far it got; any failure still reports one JSON line (with
        // `error`) instead of leaving the test to wait out its timeout.
        let command = format!(
            "$ErrorActionPreference = 'Stop'; \
             function Say($m) {{ [Console]::Error.WriteLine('leader: ' + $m) }}; \
             try {{ \
             Say 'starting wscript'; \
             $w = Start-Process -PassThru wscript.exe -ArgumentList '\"{}\"'; \
             Say ('wscript pid ' + $w.Id); \
             $until = (Get-Date).AddSeconds(30); \
             while ($w.MainWindowHandle -eq 0 -and -not $w.HasExited -and (Get-Date) -lt $until) {{ Start-Sleep -Milliseconds 50; $w.Refresh() }}; \
             $shown = ($w.MainWindowHandle -ne 0); \
             Say ('window shown: ' + $shown + ', exited: ' + $w.HasExited); \
             $g = Start-Process -PassThru -NoNewWindow -FilePath ping.exe -ArgumentList '-n','120','127.0.0.1'; \
             Say ('ping pid ' + $g.Id); \
             [Console]::Out.WriteLine('{{\"leader\":' + $w.Id + ',\"grandchild\":' + $g.Id + ',\"window\":' + $shown.ToString().ToLower() + '}}') \
             }} catch {{ \
             [Console]::Out.WriteLine('{{\"error\":\"' + ($_.Exception.Message -replace '[\\\\\"\r\n]', ' ') + '\"}}') \
             }}; \
             [Console]::Out.Flush(); [Console]::In.ReadToEnd() | Out-Null; Start-Sleep 120",
            script.display()
        );
        let child = JsonlChild::spawn(
            "powershell.exe",
            &[
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-Command".into(),
                command,
            ],
            &std::env::temp_dir(),
            &[],
            &[],
        )
        .expect("spawn powershell");
        let (sink, mut stream, guard) = child.split();
        // `leader` carries the window's pid here.
        let frame = frame(&mut stream, &guard).await;
        assert!(
            frame.get("error").is_none(),
            "the leader failed: {frame}
stderr: {}",
            guard.stderr_tail()
        );
        let pid = |key: &str| u32::try_from(frame[key].as_u64().expect(key)).expect(key);
        let (window, grandchild) = (pid("leader"), pid("grandchild"));
        struct Reap([u32; 2]);
        impl Drop for Reap {
            fn drop(&mut self) {
                for pid in self.0 {
                    chimaera_core::proc::kill_pid(pid);
                }
            }
        }
        let _reap = Reap([window, grandchild]);
        assert!(
            frame["window"].as_bool() == Some(true),
            "the window never showed in this session (a stand-in that shows no window proves nothing): {frame}
stderr: {}",
            guard.stderr_tail()
        );
        drop(sink);
        guard.shutdown(Duration::from_millis(500)).await;
        assert!(gone(grandchild).await, "the console grandchild survived");
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(pid_alive(window), "the agent's window was closed with it");
    }

    #[tokio::test]
    async fn dropping_the_guard_ends_the_tree() {
        let (_sink, mut stream, guard) = spawn_leader_with_grandchild().split();
        let (leader, grandchild) = pids(&mut stream, &guard).await;
        drop(guard);
        assert!(gone(leader).await, "leader survived the drop");
        assert!(gone(grandchild).await, "grandchild survived the drop");
    }

    #[tokio::test]
    async fn an_exited_leader_still_has_its_grandchild_ended() {
        let child = JsonlChild::spawn(
            "cmd.exe",
            &[
                "/C".into(),
                "start /B ping -n 120 127.0.0.1 >NUL & exit 3".into(),
            ],
            &std::env::temp_dir(),
            &[],
            &[],
        )
        .expect("spawn cmd");
        let (_sink, _stream, guard) = child.split();
        let started = Instant::now();
        assert_eq!(guard.shutdown(Duration::from_secs(10)).await, Some(3));
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
    }
}
