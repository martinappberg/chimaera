//! The stdin of a relay's ssh.
//!
//! The OpenSSH that ships with Windows reads a piped stdin on a new thread
//! per read, a few KiB at a time: 0.13–0.3 MB/s on the loopback, with no
//! network in the way. Its own `scp` moves megabytes a second through the
//! same ssh, because it hands that ssh a pipe opened for overlapped I/O and
//! says so in an environment variable the port's programs pass a child they
//! spawn (`fd_encode_state` in the port's `w32fd.c`). ssh then reads the pipe
//! with one large asynchronous read at a time. [`spawn`] does what `scp`
//! does: 4–9 MB/s on the same loopback, with the same bytes at the far end.
//!
//! An ssh that does not know the variable ignores it and reads the pipe as
//! any other (Git's ssh, tried, is as fast as before). Everywhere else the
//! stdin is an ordinary pipe.

use tokio::io::AsyncWrite;
use tokio::process::{Child, Command};

/// Our end of an ssh's stdin.
pub(crate) type SshStdin = Box<dyn AsyncWrite + Unpin + Send>;

/// Spawn `cmd` with a piped stdin, returning the child and our end of it.
/// `cmd` is consumed: it holds the child's end of the pipe, and a copy left
/// open here would keep a write to a dead ssh from failing.
pub(crate) async fn spawn(mut cmd: Command) -> std::io::Result<(Child, Option<SshStdin>)> {
    #[cfg(windows)]
    match fast::pipe() {
        Ok((ours, theirs)) => {
            cmd.stdin(theirs).env(fast::FD_STATE_VAR, fast::FD_STATE);
            let child = cmd.spawn()?;
            drop(cmd);
            // Already connected (the child's end is open): this only tells
            // the reactor so.
            ours.connect().await?;
            return Ok((child, Some(Box::new(ours))));
        }
        Err(e) => tracing::debug!("no overlapped pipe for ssh's stdin ({e}); using a plain one"),
    }
    cmd.stdin(std::process::Stdio::piped());
    let mut child = cmd.spawn()?;
    let stdin = child.stdin.take().map(|s| Box::new(s) as SshStdin);
    Ok((child, stdin))
}

#[cfg(windows)]
mod fast {
    use std::os::windows::fs::OpenOptionsExt;
    use std::process::Stdio;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};

    /// The variable the Windows port's programs hand a child they spawn.
    pub(super) const FD_STATE_VAR: &str = "c28fc6f98a2c44abbbd89d6a3037d0d9_POSIX_FD_STATE";
    /// Its value for "no handles beyond the standard three; stdin can do
    /// overlapped I/O (type 2), stdout and stderr cannot (type 3)": base64 of
    /// the bytes `00 00 00 00 02 03 03 00`.
    pub(super) const FD_STATE: &str = "AAAAAAIDAwA=";

    const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
    /// Room for a few of ssh's reads (100 KiB each), so a write rarely waits
    /// for one.
    const BUFFER: u32 = 256 * 1024;

    /// A pipe both of whose ends do overlapped I/O: ours to write, and the
    /// end a child reads as its stdin.
    pub(super) fn pipe() -> std::io::Result<(NamedPipeServer, Stdio)> {
        let name = name();
        let ours = server(&name)?;
        let theirs = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OVERLAPPED)
            .open(&name)?;
        Ok((ours, Stdio::from(theirs)))
    }

    /// The end we write. One instance, and it must be the first of its
    /// name: once the child's end is open nothing else can open the pipe,
    /// and a name somebody already made is an error, not a pipe to join.
    pub(super) fn server(name: &str) -> std::io::Result<NamedPipeServer> {
        ServerOptions::new()
            .access_inbound(false)
            .access_outbound(true)
            .first_pipe_instance(true)
            .max_instances(1)
            .reject_remote_clients(true)
            .out_buffer_size(BUFFER)
            .create(name)
    }

    pub(super) fn name() -> String {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or_default();
        format!(
            r"\\.\pipe\chimaera-ssh-stdin-{}-{}-{nanos}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::fast;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::windows::named_pipe::ClientOptions;

    /// What the child's end sees: every byte, then the end when ours closes.
    #[tokio::test]
    async fn what_is_written_reaches_a_reader_and_closing_ends_it() {
        let name = fast::name();
        let mut ours = fast::server(&name).unwrap();
        let mut theirs = ClientOptions::new()
            .read(true)
            .write(false)
            .open(&name)
            .unwrap();
        ours.connect().await.unwrap();
        // A second opener is refused: the pipe has its one reader.
        assert!(ClientOptions::new()
            .read(true)
            .write(false)
            .open(&name)
            .is_err());

        let body: Vec<u8> = (0..1_000_000u32).map(|i| (i % 251) as u8).collect();
        let sent = body.clone();
        let writer = tokio::spawn(async move {
            ours.write_all(&sent).await.unwrap();
            ours.flush().await.unwrap();
        });
        let mut got = Vec::new();
        theirs.read_to_end(&mut got).await.unwrap();
        writer.await.unwrap();
        assert_eq!(got.len(), body.len());
        assert!(got == body);
    }

    /// A write to an ssh that has gone fails. It would not while any copy
    /// of the child's end stayed open in this process.
    #[tokio::test]
    async fn a_write_to_a_child_that_has_gone_fails() {
        let mut cmd = tokio::process::Command::new("cmd");
        cmd.args(["/c", "exit 0"]);
        let (mut child, stdin) = super::spawn(cmd).await.unwrap();
        let mut stdin = stdin.unwrap();
        child.wait().await.unwrap();
        let more = vec![0u8; 2 * 1024 * 1024];
        let wrote = tokio::time::timeout(std::time::Duration::from_secs(20), async {
            stdin.write_all(&more).await?;
            stdin.flush().await
        })
        .await
        .expect("a write to a dead child ends");
        assert!(wrote.is_err());
    }

    /// A child that knows nothing of the hint reads the pipe as its stdin.
    #[tokio::test]
    async fn a_spawned_child_reads_the_pipe_as_its_stdin() {
        // Windows' own `find`, by path: counts the lines on its stdin.
        let find = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join("System32")
            .join("find.exe");
        let mut cmd = tokio::process::Command::new(find);
        cmd.args(["/c", "/v", ""])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        let (child, stdin) = super::spawn(cmd).await.unwrap();
        let mut stdin = stdin.unwrap();
        stdin.write_all(b"one\r\ntwo\r\nthree\r\n").await.unwrap();
        drop(stdin);
        let out = child.wait_with_output().await.unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "3");
    }

    /// The measurement behind this module, against a real ssh and sshd.
    /// `CHIMAERA_SSH_STDIN_RIG` is an ssh command line, split at spaces,
    /// whose remote command reads its stdin to the end and prints
    /// `got <bytes>`.
    #[tokio::test]
    #[ignore = "needs an sshd to talk to; see the comment"]
    async fn megabytes_a_second_through_a_real_ssh() {
        let line = std::env::var("CHIMAERA_SSH_STDIN_RIG").expect("the ssh command line");
        let mut words = line.split(' ');
        let mut cmd = tokio::process::Command::new(words.next().unwrap());
        cmd.args(words)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::inherit());
        let (child, stdin) = super::spawn(cmd).await.unwrap();
        let mut stdin = stdin.unwrap();
        let chunk = vec![0x61u8; 16 * 1024];
        let total = 80 * 1024 * 1024;
        let started = std::time::Instant::now();
        for _ in 0..total / chunk.len() {
            stdin.write_all(&chunk).await.unwrap();
        }
        stdin.flush().await.unwrap();
        drop(stdin);
        let out = child.wait_with_output().await.unwrap();
        let secs = started.elapsed().as_secs_f64();
        let said = String::from_utf8_lossy(&out.stdout);
        println!(
            "80 MB in {secs:.2}s = {:.2} MB/s; far end: {}",
            80.0 / secs,
            said.trim()
        );
        assert!(said.contains(&format!("got {total}")), "{said}");
    }
}
