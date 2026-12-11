//! What every program this crate starts on a pseudo-terminal gets, a
//! session's ([`crate::session`]) and a bare program's ([`crate::process`])
//! alike: on Windows, Ctrl+C taken back before the spawn and the child's tree
//! in a Job Object right after it; and the cursor queries the daemon answers
//! itself. One place, so a change to how a console child is contained is
//! made once.

use bytes::Bytes;
use tokio::sync::mpsc;

/// A cursor position report request (DSR 6). ConPTY sends one before
/// anything else and draws nothing until it is answered.
pub(crate) const CURSOR_QUERY: &[u8] = b"\x1b[6n";
/// The answer where no screen gives one: a fresh console starts at the top
/// left.
pub(crate) const CURSOR_REPLY: &[u8] = b"\x1b[1;1R";

/// Answer the cursor queries in `chunk` through `replies` (only the first
/// when `first_only`, else every one) and return the chunk without the
/// answered ones; `None` when it holds none, to use the chunk as read. A
/// query split across two reads goes unanswered; ConPTY's own arrives whole,
/// as its first output.
pub(crate) fn answer_cursor_queries(
    chunk: &[u8],
    replies: &mpsc::Sender<Bytes>,
    first_only: bool,
) -> Option<Vec<u8>> {
    let find = |bytes: &[u8]| {
        bytes
            .windows(CURSOR_QUERY.len())
            .position(|w| w == CURSOR_QUERY)
    };
    let mut at = find(chunk)?;
    let mut out = Vec::with_capacity(chunk.len());
    let mut rest = chunk;
    loop {
        out.extend_from_slice(&rest[..at]);
        // A full input queue means the program reads nothing; a lost reply
        // then costs nothing more.
        let _ = replies.try_send(Bytes::from_static(CURSOR_REPLY));
        rest = &rest[at + CURSOR_QUERY.len()..];
        match find(rest) {
            Some(next) if !first_only => at = next,
            _ => break,
        }
    }
    out.extend_from_slice(rest);
    Some(out)
}

/// A pty command for `program` whose environment is the daemon's own, as
/// every other spawn of the daemon gets it; the caller adds the session's
/// changes on top.
///
/// On Windows portable-pty's `CommandBuilder::new` also lays every value of
/// `HKLM\…\Session Manager\Environment` and `HKCU\Environment` over the
/// process environment, read again at each spawn. That would bypass the
/// daemon's registry watcher (`chimaera-server` `registry.rs`), which is
/// the one path from the registry into sessions: it keeps a value the
/// launcher set unless the user changes that name, leaves out a value no
/// environment can hold, and expands `%NAME%` against the same change. So
/// the builder's environment is replaced with the daemon's. Names stay
/// case-insensitive (the builder's `env` keys them so). On Unix the builder
/// starts from the process environment already (plus `SHELL` from the
/// password database when unset, which its spawn sets anyway), so it is
/// left as is.
pub(crate) fn pty_command(program: impl AsRef<std::ffi::OsStr>) -> portable_pty::CommandBuilder {
    #[cfg(windows)]
    {
        with_env(program, std::env::vars_os())
    }
    #[cfg(not(windows))]
    {
        portable_pty::CommandBuilder::new(program)
    }
}

/// A pty command for `program` whose environment is exactly `env`.
#[cfg(windows)]
fn with_env(
    program: impl AsRef<std::ffi::OsStr>,
    env: impl IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
) -> portable_pty::CommandBuilder {
    let mut cmd = portable_pty::CommandBuilder::new(program);
    cmd.env_clear();
    for (name, value) in env {
        cmd.env(name, value);
    }
    cmd
}

/// The daemon may have been started ignoring Ctrl+C (a new process group
/// is), and a console child would inherit that. Cheap and idempotent, so
/// every spawn makes sure, right before it. `owner` names the spawn in the
/// log.
#[cfg(windows)]
pub(crate) fn take_ctrl_c(owner: &str) {
    if let Err(e) = chimaera_core::proc::take_ctrl_c() {
        tracing::warn!(owner = %owner, error = %e, "Ctrl+C may not reach the terminal's programs");
    }
}

/// The just-spawned console child's tree as a Job Object, adopted at once (a
/// grandchild started before this is outside the job: portable-pty makes
/// the `CreateProcessW` call, so the child can't be started suspended as
/// `chimaera_core::proc::TreePolicy::contain` does). Kill-on-close for as
/// long as the returned tree is held, so a daemon that dies without closing
/// the console (a crash, a forced kill) leaves nothing of it behind, which a
/// Unix pty's hangup would see to. An explicit breakaway (`chimaera serve
/// --daemonize` typed in a terminal) may leave, as `setsid` would on Unix.
/// `None` when adoption failed. `owner` names the spawn in the log.
#[cfg(windows)]
pub(crate) fn adopt_tree(
    pid: Option<u32>,
    owner: &str,
) -> Option<chimaera_core::proc::ProcessTree> {
    let tree = chimaera_core::proc::ProcessTree::adopt(pid?)
        .map_err(|e| tracing::warn!(owner = %owner, error = %e, "no job object for the terminal's process tree"))
        .ok()?;
    if let Err(e) = tree.set_end_with_owner(true) {
        tracing::warn!(owner = %owner, error = %e, "the terminal's processes may outlive the daemon");
    }
    if let Err(e) = tree.allow_breakaway() {
        tracing::warn!(owner = %owner, error = %e, "a daemon started in the terminal will die with it");
    }
    Some(tree)
}

/// How long the programs on a closed console get to take the close and go
/// before its host is ended: the time Windows gives a console program's
/// close handler.
#[cfg(windows)]
pub(crate) const CLOSE_SETTLE: std::time::Duration = std::time::Duration::from_secs(5);

/// The console host (`conhost.exe`) one pseudo console runs in, pinned by a
/// handle, so the pid can't name another process later.
///
/// Closing a pseudo console sends its programs the close and its host then
/// exits once none is attached. A program that is still starting as the
/// console closes (a shell a moment old, an agent its launcher is starting)
/// attaches without ever getting the close (probed on Windows Server 2025:
/// a close within the first milliseconds of a program's life leaves it
/// running, its host with it, for good). Ending the host ends that console
/// under it, and such a program exits at its next console read or write,
/// as a Unix program does once its terminal is hung up.
#[cfg(windows)]
pub(crate) struct ConsoleHost(std::os::windows::io::OwnedHandle);

#[cfg(windows)]
impl ConsoleHost {
    /// After the console was closed: wait up to `settle` for the host to
    /// exit, and end it when it is still there. True when it had to.
    pub(crate) fn end_if_stuck(&self, settle: std::time::Duration) -> bool {
        use std::os::windows::io::AsHandle;
        if chimaera_core::win::wait_exit(self.0.as_handle(), settle) {
            return false;
        }
        chimaera_core::win::terminate(self.0.as_handle());
        true
    }
}

/// Run `open`, which opens a pseudo console, and find the console host it
/// started: the one `conhost.exe` child of this process that was not there
/// before. Opens take turns, so two never take each other's host; `None`
/// when there is not exactly one new host (a console host started another
/// way at the same moment), and the console then goes without.
#[cfg(windows)]
pub(crate) fn open_with_host<T>(open: impl FnOnce() -> T) -> (T, Option<ConsoleHost>) {
    static OPENING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let hosts = || -> Vec<u32> {
        let me = std::process::id();
        chimaera_core::win::processes()
            .into_iter()
            .filter(|p| p.parent == me && p.exe.eq_ignore_ascii_case("conhost.exe"))
            .map(|p| p.pid)
            .collect()
    };
    let _turn = crate::lock_unpoisoned(&OPENING);
    let before = hosts();
    let opened = open();
    let new: Vec<u32> = hosts()
        .into_iter()
        .filter(|pid| !before.contains(pid))
        .collect();
    // The console is open, so its host is alive and the pid still its own.
    let host = match new.as_slice() {
        [pid] => chimaera_core::win::open_process_to_end(*pid).map(ConsoleHost),
        _ => None,
    };
    (opened, host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_queries_are_answered_and_kept_off_the_output() {
        let (tx, mut rx) = mpsc::channel(4);
        let out = answer_cursor_queries(b"\x1b[6nhello\x1b[6n world", &tx, false);
        assert_eq!(out.as_deref(), Some(&b"hello world"[..]));
        assert_eq!(rx.try_recv().unwrap(), CURSOR_REPLY);
        assert_eq!(rx.try_recv().unwrap(), CURSOR_REPLY);
        assert!(rx.try_recv().is_err());
        assert_eq!(answer_cursor_queries(b"plain", &tx, false), None);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn first_only_answers_one_query_and_keeps_the_rest() {
        let (tx, mut rx) = mpsc::channel(4);
        let out = answer_cursor_queries(b"a\x1b[6nb\x1b[6nc", &tx, true);
        assert_eq!(out.as_deref(), Some(&b"ab\x1b[6nc"[..]));
        assert_eq!(rx.try_recv().unwrap(), CURSOR_REPLY);
        assert!(rx.try_recv().is_err());
    }

    /// The registry's values (`ComSpec`, `Path`, `windir` are in
    /// `HKLM\…\Session Manager\Environment` on every Windows) are gone from
    /// the builder: only the given environment is left, still matched
    /// without regard to case.
    #[cfg(windows)]
    #[test]
    fn a_pty_command_holds_only_the_given_environment() {
        let cmd = with_env("cmd.exe", [("Chimaera_Pty_Only".into(), "given".into())]);
        for name in ["ComSpec", "Path", "windir"] {
            assert_eq!(cmd.get_env(name), None, "{name} came from the registry");
        }
        assert_eq!(
            cmd.get_env("CHIMAERA_PTY_ONLY"),
            Some(std::ffi::OsStr::new("given"))
        );
        assert_eq!(
            cmd.iter_full_env_as_str().collect::<Vec<_>>(),
            [("Chimaera_Pty_Only", "given")]
        );
    }

    /// Every variable of the daemon's reaches the builder with its value.
    #[cfg(windows)]
    #[test]
    fn a_pty_command_holds_the_daemons_environment() {
        let cmd = pty_command("cmd.exe");
        for (name, value) in std::env::vars_os() {
            assert_eq!(cmd.get_env(&name), Some(value.as_os_str()), "{name:?}");
        }
    }
}
