//! `chimaera agent-hook`: the command an agent runs for its status line (on
//! every repaint) and Claude Code for its SessionStart hook. It reads the
//! JSON the agent hands it on stdin, posts it to the daemon's ingest route
//! (`/api/v1/agent-events/{id}`, [`crate::agents::ingest`]) with the session
//! key from the session's 0600 header file, and prints what the hook should
//! print. The same binary that runs the daemon is the command
//! ([`hook_exe`]), so there is one implementation on every platform: no
//! per-session script, no shell or PowerShell start-up, no `curl`.
//!
//! The command line written into a session's settings ([`command`]) is a
//! load-bearing interface, like `chimaera serve`: a running agent keeps the
//! line it was started with while the binary at that path may be replaced by
//! a newer build (an app update, a remote deploy), so a newer binary must go
//! on accepting every argument shape an older daemon wrote. Add arguments
//! as optional flags; never rename or drop one.
//!
//! The key never appears in argv or the URL (`/proc/<pid>/cmdline` is
//! world-readable on shared login nodes): only the header file's path does.
//!
//! The run is cheap on purpose (a status line runs it several times a second
//! while an agent streams): no async runtime, no logging set-up, no settings
//! read; one blocking HTTP/1.1 request to loopback. The status line never
//! waits for it: a detached copy of this binary posts (`statusline-post`),
//! as the old script's `curl … &` did, so a stalled daemon never holds back
//! a repaint or the user's own line. Whatever goes wrong — the daemon away
//! or refusing, the header file gone, input that is not JSON — it ends
//! quickly, prints nothing of its own and exits 0, as the scripts it
//! replaces did.
//!
//! This file is that contract and its dispatch; the parts behind it are
//! replaceable: [`quote`] (how a path is written for every shell),
//! [`http`] (the loopback request), [`user_line`] (the user's own status
//! line) and [`pin`] (the build's own copy the command names).

use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

mod http;
pub(crate) mod pin;
mod quote;
mod user_line;

use quote::shell_word;

/// The subcommand both binaries that can run the daemon (`chimaera` and the
/// app's own executable) dispatch to [`run`].
pub const SUBCOMMAND: &str = "agent-hook";

/// `agent-hook build-id`: print this binary's build id and exit 0. The daemon
/// runs it on its pinned copy (`pin`) before any command names that copy;
/// never written into a session's settings.
pub(crate) const BUILD_ID_MODE: &str = "build-id";

/// What the agent runs the command for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// The status line: post usage and the conversation id, throttled, and
    /// print the user's own status line, if any (`--passthrough-file`).
    StatusLine,
    /// Claude Code's SessionStart command hook: post the hook input and print
    /// the daemon's answer, which Claude reads as the hook's output.
    SessionStart,
    /// The status line's post, run by the status line itself as a detached
    /// copy of this binary ([`post_detached`]), so a repaint never waits on
    /// the daemon. Never written into a session's settings, but a binary
    /// replaced between a status line's start and this copy's must still
    /// take it, as it takes the other two.
    StatusLinePost,
}

impl Mode {
    fn arg(self) -> &'static str {
        match self {
            Mode::StatusLine => "statusline",
            Mode::SessionStart => "session-start",
            Mode::StatusLinePost => "statusline-post",
        }
    }
}

/// The most input read from stdin and posted: the daemon's JSON body limit
/// (axum's 2 MB default) refuses more anyway. Anything past it is read and
/// dropped, so the agent's write never fails on a closed pipe.
const MAX_INPUT: usize = 2 * 1024 * 1024;

/// A status line posts at most once per this many seconds unless the
/// conversation id changed: an agent repaints continuously while it
/// streams, and the daemon quantizes usage to whole percent and cents, so
/// nothing is lost.
const STATUSLINE_THROTTLE_SECS: u64 = 2;

/// The status line's whole request, connect to answer, in its detached copy
/// (no repaint waits for it). Bounded tightly all the same, so a stalled
/// daemon never collects more than a copy or two: the daemon is on
/// loopback, so a refused connection costs nothing and only a daemon that
/// accepts but stalls costs this much.
const STATUSLINE_BUDGET: Duration = Duration::from_secs(2);

/// The SessionStart request: connect within 2 s, answer within 8 s, the
/// script's `curl --connect-timeout 2 -m 8`. The daemon answers within
/// `agents::SESSION_START_BUDGET` (4 s) and Claude gives the hook 10 s.
const SESSION_START_CONNECT: Duration = Duration::from_secs(2);
const SESSION_START_BUDGET: Duration = Duration::from_secs(8);

/// The throttle's two stamp files beside a session's header file: the last
/// post's epoch second, and the conversation id it carried. Named as the
/// statusline script's own were (`<id>-statusline.stamp` / `.conv`), so
/// `agents::session_file_paths` and the Windows startup sweep know them.
pub(crate) fn stamp_paths(header: &Path) -> (PathBuf, PathBuf) {
    (
        header.with_extension("stamp"),
        header.with_extension("conv"),
    )
}

/// The file beside a status line's passthrough file that names the shell
/// the user's settings entry gives their line (`"bash"` or `"powershell"`):
/// `<id>-statusline.shell` beside `<id>-statusline.user`. Windows only; the
/// daemon writes it (`agents::write_user_line_file`) when the entry names
/// one, and [`user_line`] runs the line there whatever shell ran this
/// command. A file, not a flag, so the command line keeps the shape older
/// builds write and read: an older binary never looks for it, and a session
/// an older daemon started has none, which means "the parent's shell", that
/// build's behaviour.
pub(crate) fn user_shell_path(passthrough: &Path) -> PathBuf {
    passthrough.with_extension("shell")
}

/// The executable a session's settings name as the command: this build's
/// own copy under the builds folder once the daemon placed it at start
/// ([`pin`]), so a running agent's command keeps running this build when the
/// file at the daemon's path is replaced by another (a shared remote binary
/// a connect from an older app replaces); else the daemon's own path
/// ([`live_exe`]). `None` when the platform can't say (the settings then
/// carry no status line or SessionStart hook; logged).
pub(crate) fn hook_exe() -> Option<&'static Path> {
    pin::pinned().or_else(live_exe)
}

/// This process's own executable path, resolved once. The daemon resolves
/// it at start (`lifecycle::run`), before an update could replace the file:
/// Linux then reports a replaced binary as `<path> (deleted)`, which is cut
/// back to the path, where the new build sits.
pub(crate) fn live_exe() -> Option<&'static Path> {
    static EXE: OnceLock<Option<PathBuf>> = OnceLock::new();
    EXE.get_or_init(|| match std::env::current_exe() {
        Ok(path) => Some(live_exe_path(path)),
        Err(error) => {
            tracing::warn!(%error, "own executable unknown: no status line or SessionStart hook");
            None
        }
    })
    .as_deref()
}

/// `path` without the ` (deleted)` Linux appends to `/proc/self/exe` once
/// the file was replaced or removed.
fn live_exe_path(path: PathBuf) -> PathBuf {
    if cfg!(target_os = "linux") && !path.exists() {
        if let Some(live) = path.to_str().and_then(|p| p.strip_suffix(" (deleted)")) {
            return PathBuf::from(live);
        }
    }
    path
}

/// The settings `command` that runs this binary as `mode` for a session:
/// `<exe> agent-hook <mode> --port <port> --session <id> --header <file>`
/// (+ `--passthrough-file <file>` for a status line that keeps the user's
/// own: the file holds their command, so no shell's quoting rules ever
/// touch it). `None` when a path can't be written so that every shell an
/// agent may use parses it the same (see `quote::shell_word`); the caller then
/// leaves that entry out, logged.
pub(crate) fn command(
    mode: Mode,
    port: u16,
    session_id: &str,
    header: &Path,
    passthrough: Option<&Path>,
) -> Option<String> {
    let exe = hook_exe()?;
    command_for(exe, mode, port, session_id, header, passthrough)
}

pub(crate) fn command_for(
    exe: &Path,
    mode: Mode,
    port: u16,
    session_id: &str,
    header: &Path,
    passthrough: Option<&Path>,
) -> Option<String> {
    if !safe_session_id(session_id) || mode == Mode::StatusLinePost {
        return None;
    }
    // `to_str`, never a lossy conversion: a path that isn't Unicode would be
    // written as some other path.
    let mut line = format!(
        "{} {SUBCOMMAND} {} --port {port} --session {session_id} --header {}",
        shell_word(exe.to_str()?)?,
        mode.arg(),
        shell_word(header.to_str()?)?,
    );
    if let Some(file) = passthrough {
        line.push_str(" --passthrough-file ");
        line.push_str(&shell_word(file.to_str()?)?);
    }
    (cfg!(unix) || !quote::cmd_would_expand(&line)).then_some(line)
}

/// A session id as the daemon makes them (`s-` and token characters): the
/// only kind that goes into a URL path and a command line unquoted.
fn safe_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// One parsed command line.
#[derive(Debug, PartialEq, Eq)]
struct Call {
    mode: Mode,
    port: u16,
    session_id: String,
    header: PathBuf,
    /// The file holding the user's own status line command.
    passthrough_file: Option<PathBuf>,
}

/// Parse the arguments after `agent-hook`. Unknown flags are refused, so a
/// mistake in a writer shows up in its tests rather than as a silent no-op.
fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Call, String> {
    let mut args = args.into_iter();
    let mode = match args.next().as_deref().and_then(|m| m.to_str()) {
        Some("statusline") => Mode::StatusLine,
        Some("session-start") => Mode::SessionStart,
        Some("statusline-post") => Mode::StatusLinePost,
        Some(other) => return Err(format!("unknown mode {other:?}")),
        None => return Err("missing mode (statusline | session-start)".into()),
    };
    let (mut port, mut session_id, mut header) = (None, None, None);
    let mut passthrough_file = None;
    while let Some(flag) = args.next() {
        let flag = flag.to_string_lossy().into_owned();
        let value = args.next().ok_or_else(|| format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--port" => {
                port = Some(
                    value
                        .to_str()
                        .and_then(|v| v.parse::<u16>().ok())
                        .filter(|p| *p != 0)
                        .ok_or("--port needs a port number")?,
                )
            }
            "--session" => {
                session_id = Some(
                    value
                        .to_str()
                        .filter(|id| safe_session_id(id))
                        .ok_or("--session needs a session id")?
                        .to_string(),
                )
            }
            "--header" => header = Some(PathBuf::from(value)),
            "--passthrough-file" => passthrough_file = Some(PathBuf::from(value)),
            other => return Err(format!("unknown flag {other:?}")),
        }
    }
    if passthrough_file.is_some() && mode != Mode::StatusLine {
        return Err("--passthrough-file is for the status line".into());
    }
    Ok(Call {
        mode,
        port: port.ok_or("missing --port")?,
        session_id: session_id.ok_or("missing --session")?,
        header: header.ok_or("missing --header")?,
        passthrough_file,
    })
}

/// The `agent-hook` entry point: the arguments after the subcommand in,
/// the process's exit code out. Exit 2 only for arguments it can't parse
/// (a writer's bug, said on stderr); 0 otherwise, or the user's own status
/// line's code when it ran one.
pub fn run(args: impl IntoIterator<Item = OsString>) -> i32 {
    let mut args = args.into_iter().peekable();
    if args.peek().is_some_and(|mode| mode == BUILD_ID_MODE) {
        println!("{}", chimaera_core::BUILD_ID);
        return 0;
    }
    let call = match parse(args) {
        Ok(call) => call,
        Err(message) => {
            eprintln!("chimaera {SUBCOMMAND}: {message}");
            return 2;
        }
    };
    let mut stdout = std::io::stdout().lock();
    let code = execute(&call, &mut std::io::stdin(), &mut stdout, Posting::Detached);
    stdout.flush().ok();
    code
}

/// How the status line posts: from a detached copy of this binary (the
/// command as agents run it), or in this process (the tests, which can't
/// start the binary their harness is not).
#[derive(Clone, Copy)]
enum Posting {
    Detached,
    #[cfg(test)]
    Inline,
}

/// What was read of stdin: all of it, or the first [`MAX_INPUT`] + 1 bytes
/// of more, the rest still unread.
struct Input {
    bytes: Vec<u8>,
    whole: bool,
}

impl Input {
    /// The bytes to post: never part of an input.
    fn whole(&self) -> Option<&[u8]> {
        self.whole.then_some(&self.bytes[..])
    }
}

/// Stdin up to [`MAX_INPUT`]; past it, what was read so far, the reader
/// left where it stopped. A read error counts as empty input.
fn read_input(reader: &mut impl Read) -> Input {
    let mut bytes = Vec::new();
    if reader
        .take(MAX_INPUT as u64 + 1)
        .read_to_end(&mut bytes)
        .is_err()
    {
        bytes.clear();
    }
    let whole = bytes.len() <= MAX_INPUT;
    Input { bytes, whole }
}

/// Read the rest of an input nobody takes, so the agent's write never fails
/// on a closed pipe.
fn drain(reader: &mut impl Read) {
    std::io::copy(reader, &mut std::io::sink()).ok();
}

fn execute(
    call: &Call,
    reader: &mut (impl Read + Send),
    out: &mut impl Write,
    posting: Posting,
) -> i32 {
    let input = read_input(reader);
    match call.mode {
        Mode::StatusLine => return statusline(call, &input, reader, out, posting),
        Mode::SessionStart => session_start(call, input.whole(), out),
        Mode::StatusLinePost => {
            if let Some(body) = input.whole().filter(|body| is_json(body)) {
                post_statusline(call, body);
            }
        }
    }
    if !input.whole {
        drain(reader);
    }
    0
}

/// Whether the input is JSON: anything else is never posted, since the
/// ingest route refuses it.
fn is_json(input: &[u8]) -> bool {
    serde_json::from_slice::<serde::de::IgnoredAny>(input).is_ok()
}

/// SessionStart: post the hook input and print a 2xx answer's bytes
/// unchanged; print nothing when the daemon is away or refuses (`curl -f`).
fn session_start(call: &Call, input: Option<&[u8]>, out: &mut impl Write) {
    let Some(body) = input.filter(|body| is_json(body)) else {
        return;
    };
    let Some(auth) = read_authorization(&call.header) else {
        return;
    };
    let path = format!("/api/v1/agent-events/{}", call.session_id);
    if let Some((200..=299, answer)) = http::post(
        call.port,
        &path,
        &auth,
        body,
        SESSION_START_CONNECT,
        SESSION_START_BUDGET,
    ) {
        out.write_all(&answer).ok();
    }
}

/// The status line: post the input when the throttle lets it through,
/// without waiting for the daemon (the old script's `curl … &`); then run
/// the user's own line, if any, with the whole input, and print its output
/// and exit with its code, or print nothing and exit 0.
fn statusline(
    call: &Call,
    input: &Input,
    rest: &mut (impl Read + Send),
    out: &mut impl Write,
    posting: Posting,
) -> i32 {
    // Before either child starts: the user's line, and whatever it leaves
    // running (`start /b`, `Start-Process`), would otherwise inherit this
    // process's stdout, the agent's pipe, and hold it open past this run.
    #[cfg(windows)]
    if matches!(posting, Posting::Detached) {
        keep_std_handles_from_children();
    }
    if let Some(body) = input.whole() {
        if let Ok(payload) = serde_json::from_slice::<serde_json::Value>(body) {
            let conversation = payload
                .get("conversation_id")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            if throttle_passes(&call.header, conversation, unix_now()) {
                match posting {
                    Posting::Detached => post_detached(call, body),
                    #[cfg(test)]
                    Posting::Inline => post_statusline(call, body),
                }
            }
        }
    }
    let user = call
        .passthrough_file
        .as_deref()
        .and_then(|file| Some((file, user_line::read_user_command(file)?)));
    match user {
        Some((file, cmd)) => user_line::user_line(&cmd, file, input, rest, out),
        None => {
            if !input.whole {
                drain(rest);
            }
            0
        }
    }
}

/// The status line's post itself, bounded by [`STATUSLINE_BUDGET`].
fn post_statusline(call: &Call, body: &[u8]) {
    if let Some(auth) = read_authorization(&call.header) {
        let path = format!("/api/v1/agent-events/{}?event=statusline", call.session_id);
        http::post(
            call.port,
            &path,
            &auth,
            body,
            STATUSLINE_BUDGET,
            STATUSLINE_BUDGET,
        );
    }
}

/// Hand the post to a copy of this binary (`agent-hook statusline-post`,
/// the input on its stdin) that nobody waits for: a daemon that accepts but
/// stalls then costs that copy its budget, never the repaint or the user's
/// line. Its stdout and stderr are null, and on Windows it inherits none of
/// this process's handles' pipes ([`statusline`] made them uninheritable
/// first), so the agent reading this process's output sees it end when this
/// process does. One that can't start costs one post; the next repaint past
/// the throttle posts again.
fn post_detached(call: &Call, body: &[u8]) {
    let Ok(exe) = std::env::current_exe().map(live_exe_path) else {
        return;
    };
    let mut command = chimaera_core::proc::command(exe);
    command
        .arg(SUBCOMMAND)
        .arg(Mode::StatusLinePost.arg())
        .arg("--port")
        .arg(call.port.to_string())
        .arg("--session")
        .arg(&call.session_id)
        .arg("--header")
        .arg(&call.header)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let Ok(mut child) = command.spawn() else {
        return;
    };
    if let Some(mut stdin) = child.stdin.take() {
        // Blocks only until the copy has started reading, for an input
        // larger than the pipe's buffer.
        stdin.write_all(body).ok();
    }
}

/// Windows hands a child every inheritable handle its parent holds, not
/// only the ones it was given: the post's copy, or a helper the user's line
/// leaves running, would hold the agent's pipe to this process's stdout
/// open, and the agent would wait for it. This process ends right after, so
/// its own standard handles stop being inheritable here; a child gets the
/// null and pipe handles `Command` makes for it, and an inherited stderr is
/// a duplicate `Command` makes inheritable for that child alone.
#[cfg(windows)]
fn keep_std_handles_from_children() {
    use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: GetStdHandle only reads the process's standard handle; a
        // null or invalid one makes SetHandleInformation fail, harmlessly.
        unsafe {
            let handle = GetStdHandle(which);
            if !handle.is_null() {
                SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Whether this repaint posts: [`STATUSLINE_THROTTLE_SECS`] since the last
/// post, or a conversation id other than the last post's (agy's
/// `conversation_id`: empty before the first prompt, then the id, a new one
/// after `/resume` or `/new`; it decides the view switch and the restart's
/// resume, and agy may not repaint again soon). Claude's input names no
/// conversation, so the throttle alone decides there. A pass records itself
/// first; a stamp that can't be read counts as none.
fn throttle_passes(header: &Path, conversation: &str, now: u64) -> bool {
    let (stamp, conv_stamp) = stamp_paths(header);
    let last = read_small(&stamp)
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let last_conversation = read_small(&conv_stamp).unwrap_or_default();
    if now.saturating_sub(last) < STATUSLINE_THROTTLE_SECS
        && conversation == last_conversation.trim()
    {
        return false;
    }
    std::fs::write(&stamp, now.to_string()).ok();
    std::fs::write(&conv_stamp, conversation).ok();
    true
}

/// A small file's text (a stamp, the header file): at most 4 KiB, never
/// more however large the file grew.
fn read_small(path: &Path) -> Option<String> {
    let mut text = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(4096)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

/// The `Authorization` value from the session's header file
/// (`Authorization: Bearer <key>`, written by `agents::write_header_file`).
/// `None` when the file is gone or holds anything else: a value that could
/// break the request's header block is never sent.
fn read_authorization(header: &Path) -> Option<String> {
    let text = read_small(header)?;
    let (name, value) = text.trim().split_once(':')?;
    let value = value.trim();
    (name.trim().eq_ignore_ascii_case("authorization")
        && !value.is_empty()
        && value.bytes().all(|b| b == b' ' || b.is_ascii_graphic()))
    .then(|| value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;
    use std::time::Instant;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    /// A one-shot loopback listener answering `answer`; returns the port and
    /// the request it read.
    fn listener(answer: &'static [u8]) -> (u16, std::thread::JoinHandle<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            conn.set_read_timeout(Some(Duration::from_secs(20)))
                .unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let n = conn.read(&mut chunk).unwrap();
                buf.extend_from_slice(&chunk[..n]);
                if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
                    let len = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .map(|v| v.trim().parse::<usize>().unwrap())
                        .unwrap_or(0);
                    if buf.len() >= end + 4 + len {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            conn.write_all(answer).unwrap();
            String::from_utf8_lossy(&buf).into_owned()
        });
        (port, server)
    }

    fn session(dir: &Path, key: &str) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let header = dir.join("s-test1-statusline.hdr");
        std::fs::write(&header, format!("Authorization: Bearer {key}\n")).unwrap();
        header
    }

    fn call(mode: Mode, port: u16, header: &Path) -> Call {
        Call {
            mode,
            port,
            session_id: "s-test1".into(),
            header: header.to_path_buf(),
            passthrough_file: None,
        }
    }

    /// One run with `input` on stdin, posting in this process.
    fn exec(call: &Call, input: &[u8], out: &mut Vec<u8>) -> i32 {
        execute(call, &mut &input[..], out, Posting::Inline)
    }

    /// A loopback port nothing listens on: bound to learn a free one, then
    /// closed. A port held bound but never listening won't do: macOS drops
    /// the SYN to one, and the call waits out its whole connect budget,
    /// while a closed port is refused at once there as on Linux (and on
    /// Windows, with `connect`'s no-retransmission setting). The system
    /// hands ports out in turn, so another test taking this one meanwhile is
    /// as unlikely as it would be for a daemon's port.
    fn refusing_port() -> u16 {
        std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    #[test]
    fn the_written_command_line_parses_back() {
        let exe = Path::new("/opt/chimaera/bin/chimaera");
        let header = Path::new("/run/u/agents/s-ab12-statusline.hdr");
        let line = command_for(exe, Mode::StatusLine, 4242, "s-ab12", header, None).unwrap();
        if cfg!(windows) {
            assert_eq!(
                line,
                "/opt/chimaera/bin/chimaera agent-hook statusline --port 4242 --session s-ab12 \
                 --header /run/u/agents/s-ab12-statusline.hdr"
            );
        } else {
            assert_eq!(
                line,
                "'/opt/chimaera/bin/chimaera' agent-hook statusline --port 4242 --session s-ab12 \
                 --header '/run/u/agents/s-ab12-statusline.hdr'"
            );
        }
        // What the shell hands the binary, after the subcommand.
        assert_eq!(
            parse(args(&[
                "statusline",
                "--port",
                "4242",
                "--session",
                "s-ab12",
                "--header",
                "/run/u/agents/s-ab12-statusline.hdr",
            ]))
            .unwrap(),
            Call {
                mode: Mode::StatusLine,
                port: 4242,
                session_id: "s-ab12".into(),
                header: header.to_path_buf(),
                passthrough_file: None,
            }
        );
        let parsed = parse(args(&[
            "statusline",
            "--port",
            "1",
            "--session",
            "s-1",
            "--header",
            "h",
            "--passthrough-file",
            "/run/u/agents/s-1-statusline.user",
        ]))
        .unwrap();
        assert_eq!(
            parsed.passthrough_file.as_deref(),
            Some(Path::new("/run/u/agents/s-1-statusline.user"))
        );
        let user = Path::new("/run/u/agents/s-ab12-statusline.user");
        let line = command_for(exe, Mode::StatusLine, 4242, "s-ab12", header, Some(user)).unwrap();
        if cfg!(windows) {
            assert!(line.ends_with(" --passthrough-file /run/u/agents/s-ab12-statusline.user"));
        } else {
            assert!(line.ends_with(" --passthrough-file '/run/u/agents/s-ab12-statusline.user'"));
        }
        assert_eq!(
            parse(args(&[
                "session-start",
                "--session",
                "s-1",
                "--header",
                "h",
                "--port",
                "9"
            ]))
            .unwrap()
            .mode,
            Mode::SessionStart
        );
        // The key never rides the command line: there is no flag for it. Nor
        // does the user's command: it rides its file, never an argument.
        for bad in [
            &[
                "statusline",
                "--port",
                "1",
                "--session",
                "s-1",
                "--header",
                "h",
                "--passthrough",
                "my-line --short",
            ][..],
            &["statusline", "--port", "1", "--session", "s-1"],
            &[
                "statusline",
                "--port",
                "0",
                "--session",
                "s-1",
                "--header",
                "h",
            ],
            &[
                "statusline",
                "--port",
                "1",
                "--session",
                "../x",
                "--header",
                "h",
            ],
            &["statusline", "--key", "k"],
            &[
                "session-start",
                "--port",
                "1",
                "--session",
                "s-1",
                "--header",
                "h",
                "--passthrough",
                "x",
            ],
            &[
                "session-start",
                "--port",
                "1",
                "--session",
                "s-1",
                "--header",
                "h",
                "--passthrough-file",
                "x",
            ],
            &[
                "statusline",
                "--port",
                "1",
                "--session",
                "s-1",
                "--header",
                "h",
                "--passthrough",
                "x",
                "--passthrough-file",
                "y",
            ],
            &["paint"],
            &[],
        ] {
            assert!(parse(args(bad)).is_err(), "{bad:?}");
        }
        // A session id that isn't the daemon's kind never reaches a line.
        assert!(command_for(exe, Mode::SessionStart, 1, "s 1;rm", header, None).is_none());
    }

    /// A path that isn't Unicode is never written as some other path.
    #[test]
    fn a_path_that_is_not_unicode_is_not_written() {
        #[cfg(unix)]
        let odd = {
            use std::os::unix::ffi::OsStrExt;
            PathBuf::from(std::ffi::OsStr::from_bytes(b"/opt/caf\xe9/chimaera"))
        };
        #[cfg(windows)]
        let odd = {
            use std::os::windows::ffi::OsStringExt;
            let mut wide: Vec<u16> = r"C:\caf".encode_utf16().collect();
            wide.push(0xD800);
            wide.extend(r"\chimaera.exe".encode_utf16());
            PathBuf::from(OsString::from_wide(&wide))
        };
        let header = Path::new("/run/u/agents/s-1-statusline.hdr");
        assert_eq!(
            command_for(&odd, Mode::StatusLine, 1, "s-1", header, None),
            None
        );
        assert_eq!(
            command_for(header, Mode::StatusLine, 1, "s-1", &odd, None),
            None
        );
        // The detached copy's mode is never written into settings.
        assert_eq!(
            command_for(header, Mode::StatusLinePost, 1, "s-1", header, None),
            None
        );
    }

    #[test]
    fn a_replaced_linux_binary_is_named_by_its_path() {
        let gone = PathBuf::from("/nonexistent/chimaera-hook-test/chimaera (deleted)");
        let expected = if cfg!(target_os = "linux") {
            PathBuf::from("/nonexistent/chimaera-hook-test/chimaera")
        } else {
            gone.clone()
        };
        assert_eq!(live_exe_path(gone), expected);
        let here = std::env::current_exe().unwrap();
        assert_eq!(live_exe_path(here.clone()), here);
    }

    /// SessionStart posts the input unchanged with the key from the header
    /// file (never the URL) and prints the answer's bytes unchanged.
    #[test]
    fn session_start_posts_with_the_header_key_and_prints_the_answer() {
        let dir = chimaera_core::test_support::temp_path("chimaera-agent-hook-start");
        let header = session(&dir, "KEY123");
        let (port, server) = listener(
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 48\r\n\
              Connection: close\r\n\r\n{\"hookSpecificOutput\":{\"additionalContext\":\"x\"}}",
        );
        let input = br#"{"hook_event_name":"SessionStart","source":"startup"}"#;
        let mut out = Vec::new();
        let code = exec(&call(Mode::SessionStart, port, &header), input, &mut out);
        assert_eq!(code, 0);
        assert_eq!(
            out,
            br#"{"hookSpecificOutput":{"additionalContext":"x"}}"#.to_vec()
        );
        let request = server.join().unwrap();
        assert!(
            request.starts_with("POST /api/v1/agent-events/s-test1 HTTP/1.1\r\n"),
            "{request}"
        );
        assert!(
            request.contains("\r\nAuthorization: Bearer KEY123\r\n"),
            "{request}"
        );
        assert!(
            request.contains("\r\nContent-Type: application/json\r\n"),
            "{request}"
        );
        assert!(request.ends_with(std::str::from_utf8(input).unwrap()));
        assert!(!request.contains("key="), "{request}");
    }

    /// A refusal, a daemon that is gone, a missing header file, input that
    /// is not JSON and input past the cap all print nothing, quickly, and
    /// exit 0.
    #[test]
    fn session_start_failures_are_quiet_and_fast() {
        let dir = chimaera_core::test_support::temp_path("chimaera-agent-hook-fail");
        let header = session(&dir, "K");
        let input: &[u8] = br#"{"hook_event_name":"SessionStart"}"#;

        let (port, server) = listener(
            b"HTTP/1.1 403 Forbidden\r\nContent-Length: 19\r\nConnection: close\r\n\r\n{\"error\":\"bad key\"}",
        );
        let mut out = Vec::new();
        assert_eq!(
            exec(&call(Mode::SessionStart, port, &header), input, &mut out),
            0
        );
        assert!(out.is_empty());
        server.join().unwrap();

        let port = refusing_port();
        let started = Instant::now();
        assert_eq!(
            exec(&call(Mode::SessionStart, port, &header), input, &mut out),
            0
        );
        let missing = dir.join("s-gone-statusline.hdr");
        assert_eq!(
            exec(&call(Mode::SessionStart, port, &missing), input, &mut out),
            0
        );
        assert_eq!(
            exec(
                &call(Mode::SessionStart, port, &header),
                b"not json",
                &mut out
            ),
            0
        );
        assert_eq!(
            exec(&call(Mode::SessionStart, port, &header), b"", &mut out),
            0
        );
        let mut big = br#"{"hook_event_name":"SessionStart","x":""#.to_vec();
        big.resize(MAX_INPUT + 100, b'x');
        big.extend_from_slice(b"\"}");
        assert_eq!(
            exec(&call(Mode::SessionStart, port, &header), &big, &mut out),
            0
        );
        assert!(out.is_empty());
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
    }

    /// A daemon that accepts but never answers costs the status line's post
    /// (the detached copy's job) its budget, no more.
    #[test]
    fn a_stalled_daemon_costs_the_post_at_most_its_budget() {
        let dir = chimaera_core::test_support::temp_path("chimaera-agent-hook-stall");
        let header = session(&dir, "K");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let started = Instant::now();
        let mut out = Vec::new();
        let code = exec(
            &call(Mode::StatusLinePost, port, &header),
            br#"{"model":{}}"#,
            &mut out,
        );
        let took = started.elapsed();
        assert_eq!(code, 0);
        assert!(out.is_empty());
        assert!(
            took >= Duration::from_millis(1500) && took < Duration::from_secs(4),
            "{took:?}"
        );
        drop(listener);
    }

    /// The status line posts the input unchanged to `?event=statusline`,
    /// prints nothing, and a second repaint inside 2 s posts nothing unless
    /// the conversation id changed (then at once).
    #[test]
    fn statusline_posts_throttled_unless_the_conversation_changed() {
        let dir = chimaera_core::test_support::temp_path("chimaera-agent-hook-line");
        let header = session(&dir, "LINEKEY");
        let (port, server) =
            listener(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
        let input = br#"{"model":{"id":"opus"},"cwd":"C:\\proj"}"#;
        let mut out = Vec::new();
        assert_eq!(
            exec(&call(Mode::StatusLine, port, &header), input, &mut out),
            0
        );
        assert!(out.is_empty());
        let request = server.join().unwrap();
        assert!(
            request.starts_with("POST /api/v1/agent-events/s-test1?event=statusline HTTP/1.1\r\n"),
            "{request}"
        );
        assert!(request.contains("\r\nAuthorization: Bearer LINEKEY\r\n"));
        assert!(request.ends_with(std::str::from_utf8(input).unwrap()));
        let (stamp, conv) = stamp_paths(&header);
        assert!(stamp.exists());

        // Inside the window, the same (empty) conversation: no post.
        let now = unix_now();
        std::fs::write(&stamp, now.to_string()).unwrap();
        assert!(!throttle_passes(&header, "", now + 1));
        // A new id passes at once and is recorded; the same id again waits.
        assert!(throttle_passes(&header, "1f0c2a9e-77b1", now + 1));
        assert_eq!(std::fs::read_to_string(&conv).unwrap(), "1f0c2a9e-77b1");
        assert!(!throttle_passes(&header, "1f0c2a9e-77b1", now + 2));
        // Past the window: passes. A corrupt stamp counts as none.
        assert!(throttle_passes(&header, "1f0c2a9e-77b1", now + 4));
        std::fs::write(&stamp, "garbage").unwrap();
        assert!(throttle_passes(&header, "1f0c2a9e-77b1", now + 4));
    }

    #[test]
    fn the_header_file_yields_only_a_clean_authorization_value() {
        let dir = chimaera_core::test_support::temp_path("chimaera-agent-hook-hdr");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("h.hdr");
        std::fs::write(&file, "Authorization: Bearer abc\n").unwrap();
        assert_eq!(read_authorization(&file).as_deref(), Some("Bearer abc"));
        for bad in ["", "Bearer abc", "X-Other: abc", "Authorization: a\r\nX: b"] {
            std::fs::write(&file, bad).unwrap();
            assert_eq!(read_authorization(&file), None, "{bad:?}");
        }
        assert_eq!(read_authorization(&dir.join("missing")), None);
    }

    /// Input past the cap is never posted and is read to its end; a status
    /// line with no line of the user's prints nothing.
    #[test]
    fn oversized_input_is_drained_and_never_posted() {
        let big = vec![b' '; MAX_INPUT + 10];
        let mut reader: &[u8] = &big;
        let input = read_input(&mut reader);
        assert!(!input.whole && input.whole().is_none());
        assert_eq!(input.bytes.len(), MAX_INPUT + 1);
        let small = read_input(&mut &b"{}"[..]);
        assert_eq!(small.whole(), Some(&b"{}"[..]));

        let dir = chimaera_core::test_support::temp_path("chimaera-agent-hook-big");
        let header = session(&dir, "K");
        let port = refusing_port();
        let mut json = br#"{"model":{"id":""#.to_vec();
        json.resize(MAX_INPUT + 100, b'x');
        json.extend_from_slice(b"\"}}");
        let mut reader: &[u8] = &json;
        let mut out = Vec::new();
        let code = execute(
            &call(Mode::StatusLine, port, &header),
            &mut reader,
            &mut out,
            Posting::Inline,
        );
        assert_eq!(code, 0);
        assert!(out.is_empty());
        assert!(reader.is_empty(), "read to its end");
        assert!(!stamp_paths(&header).0.exists(), "never posted");
    }

    /// Unix: the user's own status line gets the same input (one trailing
    /// newline) and its output and exit code are the command's.
    // Runs `sh`.
    #[cfg(unix)]
    #[test]
    fn the_users_own_status_line_renders_through_it() {
        let dir = chimaera_core::test_support::temp_path("chimaera-agent-hook-pass");
        // No daemon: the post fails quietly, the line still renders.
        let header = session(&dir, "K");
        let port = refusing_port();
        let user = dir.join("s-test1-statusline.user");
        let mut c = call(Mode::StatusLine, port, &header);
        c.passthrough_file = Some(user.clone());
        std::fs::write(&user, "read -r line && printf 'got:%s' \"$line\"; exit 3").unwrap();
        let mut out = Vec::new();
        let code = exec(&c, b"{\"model\":{}}\n\n", &mut out);
        assert_eq!(String::from_utf8(out).unwrap(), "got:{\"model\":{}}");
        assert_eq!(code, 3);

        // Past the cap: nothing posted, but the line still gets all of it.
        let mut big = br#"{"model":""#.to_vec();
        big.resize(MAX_INPUT + 100, b'x');
        big.extend_from_slice(b"\"}\n");
        std::fs::write(&user, "wc -c | tr -d ' '").unwrap();
        let mut out = Vec::new();
        assert_eq!(exec(&c, &big, &mut out), 0);
        assert_eq!(
            String::from_utf8(out).unwrap().trim(),
            big.len().to_string()
        );
    }

    /// Unix: a path holding a single quote reaches the binary unchanged
    /// through `sh -c`, as does the user's own command file's.
    // Runs `sh`.
    #[cfg(unix)]
    #[test]
    fn a_unix_path_with_a_single_quote_survives_sh() {
        use std::os::unix::fs::PermissionsExt;
        let dir =
            chimaera_core::test_support::temp_path("chimaera-agent-hook-quote").join("o'brien's");
        std::fs::create_dir_all(&dir).unwrap();
        // Stands in for the binary: prints each argument on a line.
        let exe = dir.join("chimaera");
        std::fs::write(&exe, "#!/bin/sh\nprintf '%s\\n' \"$@\"\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let header = dir.join("s-1-statusline.hdr");
        let user = dir.join("s-1-statusline.user");
        let line = command_for(&exe, Mode::StatusLine, 43999, "s-1", &header, Some(&user)).unwrap();
        let ran = std::process::Command::new("sh")
            .arg("-c")
            .arg(&line)
            .output()
            .unwrap();
        assert!(ran.status.success(), "{line}");
        let header = header.to_str().unwrap().to_string();
        let user = user.to_str().unwrap().to_string();
        assert_eq!(
            String::from_utf8(ran.stdout)
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            [
                "agent-hook",
                "statusline",
                "--port",
                "43999",
                "--session",
                "s-1",
                "--header",
                header.as_str(),
                "--passthrough-file",
                user.as_str(),
            ]
        );
    }

    /// The user's command rides a file: present, it renders with the
    /// agent's input; gone (scrubbed) or blank, the run prints nothing and
    /// exits 0, as with no line of theirs.
    #[test]
    fn a_passthrough_file_renders_the_users_line_or_nothing() {
        let dir = chimaera_core::test_support::temp_path("chimaera-agent-hook-file");
        let header = session(&dir, "K");
        let port = refusing_port();
        let user = dir.join("s-test1-statusline.user");
        let mut c = call(Mode::StatusLine, port, &header);
        c.passthrough_file = Some(user.clone());

        let line = if cfg!(windows) {
            "echo off& set /p L=& call echo got:%L%& exit /b 3"
        } else {
            "read -r line && printf 'got:%s' \"$line\"; exit 3"
        };
        // The daemon's file, with the blank lines a settings value may have.
        std::fs::write(&user, format!("\n  {line}\n")).unwrap();
        #[cfg(unix)]
        {
            let mut out = Vec::new();
            assert_eq!(exec(&c, b"{\"model\":{}}\n\n", &mut out), 3);
            assert_eq!(String::from_utf8(out).unwrap(), "got:{\"model\":{}}");
        }
        assert_eq!(user_line::read_user_command(&user).as_deref(), Some(line));

        for absent in [None, Some(""), Some("  \n\t\n")] {
            match absent {
                None => std::fs::remove_file(&user).unwrap(),
                Some(text) => std::fs::write(&user, text).unwrap(),
            }
            let mut out = Vec::new();
            assert_eq!(exec(&c, b"{\"model\":{}}", &mut out), 0);
            assert!(out.is_empty(), "{absent:?}");
        }
        // One past the cap is not a command.
        std::fs::write(&user, vec![b'x'; user_line::MAX_USER_COMMAND as usize + 1]).unwrap();
        assert_eq!(user_line::read_user_command(&user), None);
    }
}
