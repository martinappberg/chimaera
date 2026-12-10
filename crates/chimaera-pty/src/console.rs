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
}
