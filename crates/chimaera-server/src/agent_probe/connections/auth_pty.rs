//! Claude's callback prompt requires terminal input AND output. This transport
//! has no session, grid or log, and owns the sign-in's process and its kill
//! tree. Unix: a raw pty whose slave end is the child's stdio; nonblocking
//! I/O makes cancellation drop it without leaving a blocking-pool read
//! behind. Windows: a ConPTY owns the child's creation, so the child runs on
//! one ([`crate::operation::console`]), its tree a kill-on-close Job Object.
#[cfg(unix)]
use std::{io, os::fd::OwnedFd, process::Stdio};
#[cfg(unix)]
use tokio::io::{unix::AsyncFd, Interest};

#[cfg(unix)]
pub(super) struct AuthPty {
    /// Dropped after the leader is reaped (`wait`), or with this on a cancel.
    /// First field, so the tree is killed before `fd` closes: a CLI that
    /// reads the end of its terminal first would carry on as if answered.
    _group: super::GroupKill,
    child: tokio::process::Child,
    fd: AsyncFd<OwnedFd>,
}

#[cfg(unix)]
impl AuthPty {
    /// Run `command` on a fresh pty, in its own process group. `Err` is the
    /// user-facing reason.
    pub(super) fn spawn(mut command: tokio::process::Command) -> Result<Self, &'static str> {
        let fd = Self::prepare(&mut command)
            .map_err(|_| "Couldn't prepare the agent's sign-in terminal.")?;
        super::own_tree(&mut command);
        let child = command
            .spawn()
            .map_err(|_| "Couldn't start the agent's sign-in flow.")?;
        // The command holds the slave ends: the output ends only once the
        // child alone has them.
        drop(command);
        let group = super::GroupKill::of(&child);
        Ok(Self {
            fd,
            child,
            _group: group,
        })
    }

    fn prepare(command: &mut tokio::process::Command) -> io::Result<AsyncFd<OwnedFd>> {
        use nix::{fcntl, sys::termios};
        let pty = nix::pty::openpty(None, None)?;
        for fd in [&pty.master, &pty.slave] {
            fcntl::fcntl(fd, fcntl::FcntlArg::F_SETFD(fcntl::FdFlag::FD_CLOEXEC))?;
        }
        fcntl::fcntl(
            &pty.master,
            fcntl::FcntlArg::F_SETFL(fcntl::OFlag::O_NONBLOCK),
        )?;
        // Disable kernel echo and the canonical line limit. The CLI can still
        // render its own input; all output remains private and bounded in auth.rs.
        let mut term = termios::tcgetattr(&pty.slave)?;
        termios::cfmakeraw(&mut term);
        termios::tcsetattr(&pty.slave, termios::SetArg::TCSANOW, &term)?;
        command.stdin(Stdio::from(pty.slave.try_clone()?));
        command.stdout(Stdio::from(pty.slave.try_clone()?));
        command.stderr(Stdio::from(pty.slave));
        // SAFETY: OwnedFd keeps this nonblocking PTY descriptor valid and
        // unchanged until AsyncFd deregisters it before dropping the owner.
        Ok(unsafe { AsyncFd::register(pty.master) }?)
    }

    pub(super) async fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.fd
            .async_io(Interest::READABLE, |fd| match nix::unistd::read(fd, buf) {
                // Linux reports EIO after the last slave closes; macOS returns 0.
                Err(nix::errno::Errno::EIO) => Ok(0),
                result => result.map_err(io::Error::from),
            })
            .await
    }

    pub(super) async fn write_all(&mut self, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            // macOS PTYs need not announce initial write readiness. Try the
            // nonblocking write first; wait only after actual backpressure.
            let n = match nix::unistd::write(self.fd.get_ref(), bytes) {
                Err(nix::errno::Errno::EAGAIN) => {
                    self.fd
                        .async_io(Interest::WRITABLE, |fd| {
                            nix::unistd::write(fd, bytes).map_err(io::Error::from)
                        })
                        .await?
                }
                result => result?,
            };
            if n == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            bytes = &bytes[n..];
        }
        Ok(())
    }

    /// Whether the sign-in exited successfully.
    pub(super) async fn wait(&mut self) -> io::Result<bool> {
        Ok(self.child.wait().await?.success())
    }
}

#[cfg(windows)]
pub(super) struct AuthPty {
    process: chimaera_pty::PtyProcess,
    output: chimaera_pty::PtyOutput,
    input: chimaera_pty::PtyInput,
}

#[cfg(windows)]
impl AuthPty {
    /// Run `command` (its program, arguments, directory and environment) on
    /// a ConPTY. `Err` is the user-facing reason.
    pub(super) fn spawn(command: tokio::process::Command) -> Result<Self, &'static str> {
        let mut process = crate::operation::console(command.as_std())
            .map_err(|_| "Couldn't start the agent's sign-in flow.")?;
        let output = process
            .take_output()
            .ok_or("Couldn't prepare the agent's sign-in terminal.")?;
        let input = process.input();
        Ok(Self {
            process,
            output,
            input,
        })
    }

    pub(super) async fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        use tokio::io::AsyncReadExt;
        self.output.read(buf).await
    }

    pub(super) async fn write_all(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.input.write_all(bytes).await
    }

    /// Whether the sign-in exited successfully.
    pub(super) async fn wait(&mut self) -> std::io::Result<bool> {
        Ok(self.process.wait().await == Some(0))
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Like `claude mcp login`: refuses unless stdin AND stdout are a
    /// terminal, prints its page, takes the callback URL typed with CR.
    #[tokio::test]
    async fn a_callback_prompt_gets_a_terminal_on_both_ends_and_the_typed_url() {
        let mut command = tokio::process::Command::new("powershell.exe");
        command.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "if ([Console]::IsInputRedirected -or [Console]::IsOutputRedirected) { exit 9 }; \
             [Console]::Out.WriteLine('Visit this URL to authorize: https://mcp.test/oauth '); \
             $u = [Console]::In.ReadLine(); \
             if ($u -eq 'http://localhost:1/cb?code=x') { exit 0 } else { exit 1 }",
        ]);
        let mut pty = AuthPty::spawn(command).unwrap_or_else(|e| panic!("{e}"));
        let mut seen = Vec::new();
        let mut buf = [0u8; 2048];
        tokio::time::timeout(Duration::from_secs(30), async {
            while !String::from_utf8_lossy(&seen).contains("authorize") {
                let n = pty.read(&mut buf).await.unwrap();
                assert!(n > 0, "{}", String::from_utf8_lossy(&seen));
                seen.extend_from_slice(&buf[..n]);
            }
        })
        .await
        .expect("the page is printed");
        pty.write_all(b"http://localhost:1/cb?code=x\r")
            .await
            .unwrap();
        // auth.rs reads to the end before it waits.
        tokio::time::timeout(Duration::from_secs(30), async {
            while pty.read(&mut buf).await.unwrap() > 0 {}
        })
        .await
        .expect("the output ends");
        assert!(
            pty.wait().await.unwrap(),
            "{}",
            String::from_utf8_lossy(&seen)
        );
    }
}
