//! Detach `serve` into its own session so the daemon outlives the shell — or
//! the one-shot SSH channel — that launched it. The portable replacement for a
//! Linux-only `setsid nohup` shell prefix.
//!
//! `connect` starts a remote daemon over a single SSH command. For the daemon
//! to survive that command returning it must (a) stop holding the SSH channel's
//! stdio, so sshd closes the session, (b) ignore SIGHUP, which sshd sends the
//! instant the command returns, and (c) escape the session sshd tears down on
//! exit. The old start line delegated (b)+(c) to util-linux `setsid` + `nohup`,
//! absent on macOS/BSD and on minimal Linux containers — so a daemon could only
//! be started on GNU/Linux. Doing it in-process with POSIX primitives lets
//! `connect` bring a daemon up on ANY POSIX remote with no host binaries. (a)
//! is the child's job too: it re-points every stdio fd that is NOT a regular
//! file at `/dev/null`, keeping a caller's log redirect (`connect`'s start
//! line does `>> log 2>&1 < /dev/null`) while dropping a terminal or an ssh
//! channel's pipes. Trusting the caller to redirect proved unsafe: a
//! hand-started `serve --daemonize` over plain ssh keeps the channel's pipes
//! as stdio, and once that channel dies every tracing write returns
//! EPIPE/EIO — which poisoned request handlers that log (routes that log gave
//! empty replies while silent routes answered; found live on a cluster). A
//! foreground `chimaera serve` (no `--daemonize`) keeps the terminal on
//! purpose.
//!
//! The child **re-exec**s a fresh `chimaera serve` rather than continuing in the
//! forked image. `fork(2)` clones only the calling thread, so any lock another
//! thread held at fork time — the global mimalloc allocator's background purge
//! thread is the concrete one — is frozen in the child, and its next allocation
//! could deadlock on it. `execve` discards that inherited image for a clean,
//! single-threaded one with a fresh allocator; the ignored SIGHUP, the
//! redirected stdio, the new session, the environment, and the pid all survive
//! it, so the re-exec'd daemon lands fully detached and connect can still stop
//! it by the pid in its manifest.
//!
//! Windows has no fork, SIGHUP or sessions: `detach` there starts a fresh
//! `chimaera serve` as a detached process (no console, its own process group,
//! so the launching console's Ctrl-C and close never reach it) and exits. The
//! stdio policy is the same: a redirect to a file is kept, anything else
//! becomes `NUL`. Nothing launches a Windows daemon this way today (`connect`
//! targets POSIX hosts, the app spawns its own); it is for a user starting one
//! by hand.

#[cfg(unix)]
use std::ffi::CString;
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::io::{AsFd, AsRawFd};

use anyhow::Context;
#[cfg(unix)]
use nix::fcntl::OFlag;
#[cfg(unix)]
use nix::sys::signal::{signal, SigHandler, Signal};
#[cfg(unix)]
use nix::sys::stat::{fstat, Mode, SFlag};
#[cfg(unix)]
use nix::unistd::{close, dup2_stderr, dup2_stdin, dup2_stdout, execv, fork, setsid, ForkResult};

#[cfg(unix)]
fn is_regular_file(fd: impl AsFd) -> bool {
    matches!(fstat(fd), Ok(st) if SFlag::from_bits_truncate(st.st_mode) & SFlag::S_IFMT == SFlag::S_IFREG)
}

/// Detach the current process and re-exec a fresh `chimaera serve` (without
/// `--daemonize`) as the daemon, in its own session with SIGHUP ignored.
///
/// MUST run while the process is still single-threaded — before the tokio
/// runtime spawns its workers — so the `fork` clones a quiescent process and the
/// child touches nothing an async-signal-unsafe path (allocation included) would
/// need.
#[cfg(unix)]
pub fn detach() -> anyhow::Result<()> {
    // Prepare EVERYTHING the child needs here, in the parent, before the fork:
    // the child may not allocate (an inherited allocator lock could deadlock it),
    // so the re-exec target and argv are built now.
    //
    // The exec target is our resolved own path (argv[0] may be a bare name, and
    // `execv` does not search `$PATH`). The argv is the real args with only
    // `--daemonize` dropped, so every other serve flag — `--port`, anything
    // added later — is forwarded verbatim, and the re-exec'd `serve` does NOT
    // re-enter this detach.
    let exe = std::env::current_exe().context("locate own executable to re-exec")?;
    let exe_c = CString::new(exe.as_os_str().as_bytes()).context("executable path has a NUL")?;
    let argv = std::env::args_os()
        .filter(|arg| arg.as_bytes() != b"--daemonize")
        .map(|arg| CString::new(arg.as_bytes()))
        .collect::<Result<Vec<_>, _>>()
        .context("a command-line argument has a NUL")?;

    // Ignore SIGHUP BEFORE forking so the daemon is immune from the instant it
    // exists. sshd sends SIGHUP the moment the launch command returns, and it
    // can land after the parent exits but before the child re-execs — where the
    // default disposition would kill the daemon on startup and `connect` would
    // time out on a manifest that never appears. This is the `nohup` half of the
    // old `setsid nohup`, in-process; an ignored disposition survives both `fork`
    // and `execve`, so the child is covered throughout. Installed before the
    // stdio prep below to keep the default-disposition window minimal.
    //
    // SAFETY: single-threaded call site (see the doc comment); `SigIgn` installs
    // no Rust handler and is async-signal-safe.
    unsafe { signal(Signal::SIGHUP, SigHandler::SigIgn) }
        .context("ignore SIGHUP before detaching the daemon")?;

    // Stdio policy, also decided in the parent: the child re-points every
    // stdio fd that is NOT a regular file at /dev/null — drop anything that
    // can die with the launching session (the module doc has the failure
    // story), keep a caller's log-file redirect (connect's start line appends
    // to one; file writes stay valid whatever happens to the launcher). A
    // closed fd (fstat EBADF) is redirected too, so the daemon's next open()
    // can't land on fd 0/1/2 and receive stray tracing writes. /dev/null is
    // opened WITHOUT CLOEXEC: if a stdio fd was closed at launch, the new fd
    // may itself be 0/1/2, where the self-dup2 below is a no-op that would
    // NOT clear a close-on-exec flag — instead the child closes the fd after
    // the dup2s iff it landed above the stdio range.
    let devnull = nix::fcntl::open("/dev/null", OFlag::O_RDWR, Mode::empty())
        .context("open /dev/null for the daemon's stdio")?;
    let redirect = [
        !is_regular_file(std::io::stdin()),
        !is_regular_file(std::io::stdout()),
        !is_regular_file(std::io::stderr()),
    ];

    // Fork so the survivor is NOT a process-group leader (`setsid` EPERMs for a
    // leader — what an interactive shell makes of a foreground `chimaera serve`).
    //
    // SAFETY: single-threaded (see above); the child calls only async-signal-safe
    // `setsid` / `dup2` / `close` / `execv` on state prepared above — no
    // allocation (error contexts allocate only on the already-doomed error
    // path, as before), no locks.
    match unsafe { fork() }.context("fork to detach the daemon")? {
        ForkResult::Parent { .. } => {
            // The instant we exit, sshd sees `connect`'s launch command finish
            // and moves on to polling the manifest. The child owns the daemon
            // now; nothing of ours needs flushing, so exit straight away.
            std::process::exit(0);
        }
        ForkResult::Child => {
            // New session (no controlling terminal), then swap in a clean image.
            setsid().context("setsid to detach the daemon")?;
            // Drop the launcher's channel per the stdio policy above. `dup2`
            // clears close-on-exec on the copy, so the re-pointed fds survive
            // the `execv`.
            if redirect[0] {
                dup2_stdin(&devnull).context("point daemon stdin at /dev/null")?;
            }
            if redirect[1] {
                dup2_stdout(&devnull).context("point daemon stdout at /dev/null")?;
            }
            if redirect[2] {
                dup2_stderr(&devnull).context("point daemon stderr at /dev/null")?;
            }
            if devnull.as_raw_fd() > 2 {
                let _ = close(devnull);
            }
            // `execv` returns only on failure; on success the fresh `serve`
            // takes over this pid and never comes back here.
            let errno = execv(&exe_c, &argv).expect_err("execv returns only on failure");
            Err(anyhow::Error::new(errno).context("re-exec the detached daemon"))
        }
    }
}

/// Start a detached `chimaera serve` (without `--daemonize`) and exit. The
/// child inherits the environment and every other argument verbatim.
#[cfg(windows)]
pub fn detach() -> anyhow::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use std::process::Stdio;

    use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};

    let exe = std::env::current_exe().context("locate own executable to start")?;
    let args: Vec<_> = std::env::args_os()
        .skip(1)
        .filter(|arg| arg != "--daemonize")
        .collect();
    let (stdout, stderr) = (
        kept_if_file(std::io::stdout()),
        kept_if_file(std::io::stderr()),
    );
    // CreateProcess hands the child every inheritable handle this process
    // holds, not only the three it is given: a launcher's pipe would stay
    // open for the daemon's lifetime and its reader would never see EOF.
    // Ours are about to close with this process anyway.
    for handle in [
        std::io::stdin().as_raw_handle(),
        std::io::stdout().as_raw_handle(),
        std::io::stderr().as_raw_handle(),
    ] {
        // SAFETY: the process's own std handles; clearing the flag only
        // changes what a later CreateProcess inherits. A failure (a null
        // handle) leaves nothing to inherit.
        unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
    }
    let mut cmd = chimaera_core::proc::command(exe);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr);
    chimaera_core::proc::spawn_detached(&mut cmd).context("start the detached daemon")?;
    std::process::exit(0);
}

/// The handle itself when it is a disk file (a caller's log redirect), else
/// `NUL`: a console or a pipe dies with the launcher, and a daemon that keeps
/// writing its logs into one fails every write after that.
#[cfg(windows)]
fn kept_if_file(stdio: impl std::os::windows::io::AsHandle) -> std::process::Stdio {
    use windows_sys::Win32::Storage::FileSystem::{GetFileType, FILE_TYPE_DISK};

    let handle = stdio.as_handle();
    // SAFETY: a borrowed, open handle; GetFileType only queries it.
    let is_file = unsafe { GetFileType(std::os::windows::io::AsRawHandle::as_raw_handle(&handle)) }
        == FILE_TYPE_DISK;
    match is_file.then(|| handle.try_clone_to_owned()) {
        Some(Ok(owned)) => std::process::Stdio::from(owned),
        _ => std::process::Stdio::null(),
    }
}
