//! The relay's terminal, for a `pty` stream: the user's login shell on a pty
//! of its own, as `ssh -t host` gives it, or a command on one, as
//! `ssh -tt host <command>` runs it. The shell (or the command's shell) is a
//! session leader with the pty as its controlling terminal, so the kernel's
//! job control, `^C`, window-size changes and the hangup when the terminal
//! goes all behave as they do under sshd. That hangup needs nothing of the
//! relay: when the relay is killed outright, the kernel closes the master
//! and hangs the session up all the same.

/// Run a terminal for `stream` until the shell ends (the stream closes with
/// its exit status) or the stream does (the shell is hung up).
#[cfg(not(unix))]
pub(super) async fn serve(
    stream: super::mux::Stream,
    _size: super::frame::Resize,
    _term: String,
    _command: Option<String>,
    _trees: super::server::Trees,
    _key: u64,
) {
    // Not a supported remote (the connect scripts are POSIX sh); refused
    // plainly rather than half done on a console.
    stream
        .tx()
        .reset("a relay running on Windows has no terminals");
}

#[cfg(unix)]
pub(super) use unix::serve;

#[cfg(unix)]
mod unix {
    use std::io;
    use std::os::fd::{AsRawFd, OwnedFd};
    use std::path::Path;
    use std::process::Stdio;
    use std::sync::Arc;

    use chimaera_core::proc::ProcessTree;
    use nix::fcntl::{fcntl, FcntlArg, FdFlag, OFlag};
    use nix::libc;
    use nix::pty::{openpty, Winsize};
    use tokio::io::unix::AsyncFd;
    use tokio::process::{Child, Command};
    use tokio::sync::mpsc;

    use super::super::frame::{Kind, Resize};
    use super::super::mux::{Event, Stream, StreamTx};
    use super::super::server::{close_of, drain_after_exit, lock, Trees};
    use super::super::{Output, Pumps};

    /// `TERM` when the client names none, or names one that is not a plain
    /// terminfo name.
    const DEFAULT_TERM: &str = "xterm-256color";

    fn winsize(size: Resize) -> Winsize {
        Winsize {
            ws_row: size.rows.max(1),
            ws_col: size.cols.max(1),
            ws_xpixel: 0,
            ws_ypixel: 0,
        }
    }

    /// The client's `TERM`, if it is a name terminfo could have: it goes into
    /// the shell's environment, where a profile may expand it unquoted.
    fn term_name(term: &str) -> &str {
        let plain = !term.is_empty()
            && term.len() <= 64
            && term
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+'));
        if plain {
            term
        } else {
            DEFAULT_TERM
        }
    }

    /// The pty's master side, non-blocking, on the reactor.
    struct Master(AsyncFd<OwnedFd>);

    impl Master {
        async fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
            loop {
                let mut ready = self.0.readable().await?;
                let read = ready
                    .try_io(|fd| nix::unistd::read(fd.get_ref(), buf).map_err(io::Error::from));
                if let Ok(read) = read {
                    return read;
                }
            }
        }

        async fn write_all(&self, mut bytes: &[u8]) -> io::Result<()> {
            while !bytes.is_empty() {
                let mut ready = self.0.writable().await?;
                let wrote = ready
                    .try_io(|fd| nix::unistd::write(fd.get_ref(), bytes).map_err(io::Error::from));
                match wrote {
                    Ok(Ok(n)) => bytes = &bytes[n..],
                    Ok(Err(e)) if e.kind() == io::ErrorKind::Interrupted => {}
                    Ok(Err(e)) => return Err(e),
                    Err(_would_block) => {}
                }
            }
            Ok(())
        }

        /// The kernel sends the foreground job `SIGWINCH`.
        fn resize(&self, size: Resize) {
            let ws = winsize(size);
            // SAFETY: TIOCSWINSZ reads one `winsize` from the pointer, which
            // outlives the call; the fd is ours and open.
            unsafe {
                libc::ioctl(self.0.get_ref().as_raw_fd(), libc::TIOCSWINSZ as _, &ws);
            }
        }
    }

    /// Where a stream's work starts: the login shell sshd would run for
    /// this account.
    fn login_shell() -> std::ffi::OsString {
        // The tests type `sh`; the account running them may log in to
        // anything.
        if cfg!(test) {
            return "/bin/sh".into();
        }
        std::env::var_os("SHELL")
            .filter(|s| Path::new(s).is_absolute())
            .unwrap_or_else(|| "/bin/sh".into())
    }

    fn cloexec(fd: &OwnedFd) -> io::Result<()> {
        fcntl(fd, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC))?;
        Ok(())
    }

    /// Open a pty of `size` and start the login shell on it as a session
    /// leader, the pty its controlling terminal; with `command`, the shell
    /// runs that command line (`-c`) instead of reading the profile.
    fn spawn(size: Resize, term: &str, command: Option<&str>) -> io::Result<(Master, Child)> {
        let pty = openpty(&winsize(size), None)?;
        // Neither end may leak into another child the relay starts.
        cloexec(&pty.master)?;
        cloexec(&pty.slave)?;
        let flags = OFlag::from_bits_truncate(fcntl(&pty.master, FcntlArg::F_GETFL)?);
        fcntl(&pty.master, FcntlArg::F_SETFL(flags | OFlag::O_NONBLOCK))?;

        let shell = login_shell();
        let name = Path::new(&shell)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "sh".to_string());
        let mut cmd = Command::from(chimaera_core::proc::command(&shell));
        match command {
            // As sshd runs `ssh -tt host <command>`: the account's shell
            // with `-c`, no login.
            Some(command) => {
                cmd.arg("-c").arg(command);
            }
            // A leading dash is how sshd starts a login shell: it reads the
            // account's profile, as `ssh -t host` does.
            None => {
                cmd.arg0(format!("-{name}"));
            }
        }
        cmd.env("TERM", term_name(term));
        if let Ok(tty) = nix::unistd::ttyname(&pty.slave) {
            cmd.env("SSH_TTY", tty);
        }
        if let Some(home) = chimaera_core::paths::home_dir() {
            cmd.current_dir(home);
        }
        cmd.stdin(Stdio::from(pty.slave.try_clone()?))
            .stdout(Stdio::from(pty.slave.try_clone()?))
            .stderr(Stdio::from(pty.slave));
        // SAFETY: between fork and exec only async-signal-safe calls:
        // setsid and ioctl.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(io::Error::last_os_error());
                }
                if libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = cmd.spawn()?;
        // `cmd` goes here and with it the parent's copies of the slave: the
        // master reads end-of-file (EIO) once the shell and whatever it
        // started have let go of the terminal.
        drop(cmd);
        // SAFETY: the `OwnedFd` is open and moves into the `AsyncFd`, which
        // owns it (and its number) until the `Master` is dropped.
        let master = unsafe { AsyncFd::register(pty.master) }?;
        Ok((Master(master), child))
    }

    pub(crate) async fn serve(
        mut stream: Stream,
        size: Resize,
        term: String,
        command: Option<String>,
        trees: Trees,
        key: u64,
    ) {
        let tx = stream.tx();
        let (master, mut child) = match spawn(size, &term, command.as_deref()) {
            Ok(spawned) => spawned,
            Err(e) => {
                tx.reset(&format!("could not start a terminal: {e}"));
                return;
            }
        };
        let master = Arc::new(master);
        // The shell leads its own session, so its group is its pid.
        let tree = child
            .id()
            .and_then(|pid| ProcessTree::adopt(pid).ok())
            .map(Arc::new);
        if let Some(tree) = &tree {
            lock(&trees).insert(key, Arc::clone(tree));
        }
        tx.opened();

        let output = Output::default();
        let mut pumps = Pumps::default();
        pumps.push(tokio::spawn({
            let (master, tx, output) = (Arc::clone(&master), tx.clone(), output.clone());
            async move { pump_out(master, tx, &output).await }
        }));
        let (queue, queued) = mpsc::unbounded_channel::<Vec<u8>>();
        let feed = tokio::spawn(feed(queued, Arc::clone(&master), tx.clone()));
        let mut queue = Some(queue);
        let status = loop {
            tokio::select! {
                status = child.wait() => break status,
                event = stream.recv() => match event {
                    Some(Event::Data(bytes)) => match &queue {
                        Some(queue) => { let _ = queue.send(bytes); }
                        None => tx.grant(bytes.len()),
                    },
                    Some(Event::Resize(size)) => master.resize(size),
                    // Nothing more will be typed; the shell runs on until it
                    // ends or the stream does.
                    Some(Event::Eof) => queue = None,
                    // The terminal went away: hang the shell up, as a closed
                    // ssh session's pty does. The master closing once these
                    // tasks are gone is the kernel's own hangup.
                    Some(Event::Reset(_) | Event::Close(_)) | None => {
                        if let Some(tree) = &tree {
                            tree.hangup();
                        }
                        lock(&trees).remove(&key);
                        pumps.stop();
                        feed.abort();
                        tokio::spawn(async move {
                            let _ = child.wait().await;
                        });
                        return;
                    }
                    Some(_) => {}
                },
            }
        };
        lock(&trees).remove(&key);
        feed.abort();
        // What the shell printed last is still in the pty. A job it left
        // running may hold the terminal open: bounded as an exec's pipes
        // are, by how long nothing comes out, never while output is still
        // on its way.
        if !drain_after_exit(&mut stream, &output, &mut pumps).await {
            return;
        }
        tx.close(&close_of(status)).await;
    }

    /// The pty's output into the stream until no process holds the
    /// terminal (Linux reads EIO then, macOS end-of-file).
    async fn pump_out(master: Arc<Master>, tx: StreamTx, output: &Output) {
        let mut buf = vec![0u8; tx.chunk()];
        loop {
            match master.read(&mut buf).await {
                Ok(0) => break,
                Ok(n) => {
                    let _sending = output.sending();
                    if tx.data(Kind::Data, &buf[..n]).await.is_err() {
                        break;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
    }

    /// Typed bytes into the pty, credit back once each chunk is written: a
    /// shell that stops reading stops the client's sender.
    async fn feed(mut queued: mpsc::UnboundedReceiver<Vec<u8>>, master: Arc<Master>, tx: StreamTx) {
        let mut open = true;
        while let Some(chunk) = queued.recv().await {
            if open && master.write_all(&chunk).await.is_err() {
                open = false;
            }
            tx.grant(chunk.len());
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn only_a_plain_terminfo_name_reaches_the_shell() {
            assert_eq!(term_name("xterm-256color"), "xterm-256color");
            assert_eq!(term_name("screen.xterm+x"), "screen.xterm+x");
            for bad in ["", "x; rm -rf ~", "$(id)", "a b", &"x".repeat(65)] {
                assert_eq!(term_name(bad), DEFAULT_TERM, "{bad}");
            }
        }
    }
}
