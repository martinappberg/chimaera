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

use std::ffi::OsString;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(crate) mod pin;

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
    /// print the user's own status line, if any (`--passthrough-file`, or
    /// the inline `--passthrough` earlier versions wrote).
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

/// The most of an answer read back. A SessionStart answer is a few
/// kilobytes of context; one past this is not printed at all, since a cut
/// one would be broken JSON.
const MAX_ANSWER: usize = 1024 * 1024;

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
/// agent may use parses it the same (see [`shell_word`]); the caller then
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
    (cfg!(unix) || !cmd_would_expand(&line)).then_some(line)
}

/// Whether `cmd.exe` could read part of a written Windows line as a
/// variable: it expands `%NAME%` even inside double quotes, but only a NAME
/// that is set, and a lone `%` stays as it is. So the line is refused when
/// two `%` enclose a stretch with no `/` in it (`C:/Users/50%off%/…`): an
/// environment variable is never named with a slash, while each written
/// path starts with a drive or `//` and so puts one between its own `%` and
/// any other word's.
#[cfg_attr(not(windows), allow(dead_code))]
fn cmd_would_expand(line: &str) -> bool {
    // The stretches between consecutive `%`: not the text before the first
    // one nor after the last, which nothing encloses.
    let mut enclosed: Vec<&str> = line.split('%').skip(1).collect();
    enclosed.pop();
    enclosed.iter().any(|stretch| !stretch.contains('/'))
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

/// One word of the settings `command`, quoted for the shell the agent runs
/// it through. Unix: single-quoted for `sh` (the one escape single quotes
/// need is closing, backslash-quoting, reopening).
#[cfg(unix)]
fn shell_word(s: &str) -> Option<String> {
    Some(format!("'{}'", s.replace('\'', "'\\''")))
}

/// Windows: the agent may run the command through Git Bash, `cmd.exe`
/// (Node's `shell: true`) or PowerShell, and one string must mean the same
/// in all three (each case below checked live, in all three, with a console
/// and a GUI-subsystem executable). Backslashes become forward slashes (bash
/// would eat them; Windows takes either), and every run of characters other
/// than ASCII letters, digits and `/ : . _ - ~` is double-quoted where it
/// stands — never the whole word, since PowerShell reads a line that starts
/// with a quote as a string expression, not a command.
///
/// - A UNC path is written `//server/share/…`: Git Bash's argument
///   conversion leaves a leading `//` alone when a `/` follows the server.
///   A verbatim path (`\\?\C:\…`, `\\?\UNC\server\share\…`) is written as
///   the plain path it names; a device or volume path (`\\.\…`,
///   `\\?\Volume{…}\…`) can't be written.
/// - `!` is literal in all three: bash runs the command non-interactively,
///   without history expansion, and `cmd.exe` expands `!NAME!` only with
///   delayed expansion, which is off unless the registry turns it on.
/// - `$` is written only as the last character of its quoted run (followed
///   by a bare character or ending the word): bash and PowerShell expand
///   `$` inside double quotes, except before the closing quote. A `$` that
///   another quoted character follows (`$(`, `${`, `$ `) can't be.
/// - `%` is literal to bash and PowerShell; `cmd.exe` is judged on the whole
///   line ([`cmd_would_expand`]).
/// - A backtick (PowerShell's escape, even inside double quotes), a double
///   quote (`"`, or U+201C–U+201E, which PowerShell reads as one) and
///   control characters can't be written.
///
/// What can't be written is `None`: the caller leaves that settings entry
/// out, logged.
#[cfg(windows)]
fn shell_word(s: &str) -> Option<String> {
    windows_word(s)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn windows_word(s: &str) -> Option<String> {
    let s = plain_windows_path(s)?;
    if s.is_empty()
        || s.chars().any(|c| {
            matches!(c, '"' | '`' | '\u{201C}' | '\u{201D}' | '\u{201E}') || c.is_control()
        })
    {
        return None;
    }
    let chars: Vec<char> = s.chars().map(|c| if c == '\\' { '/' } else { c }).collect();
    let bare = |i: usize| {
        let c = chars[i];
        c.is_ascii_alphanumeric() || matches!(c, '/' | ':' | '.' | '_' | '-') || (c == '~' && i > 0)
    };
    let mut out = String::with_capacity(chars.len() + 8);
    let mut quoted = false;
    for i in 0..chars.len() {
        if chars[i] == '$' && i + 1 < chars.len() && !bare(i + 1) {
            return None;
        }
        if bare(i) == quoted {
            out.push('"');
            quoted = !quoted;
        }
        out.push(chars[i]);
    }
    if quoted {
        out.push('"');
    }
    Some(out)
}

/// `s` without a verbatim prefix, as the plain path it names, and checked
/// to be one of the two forms [`windows_word`] can write: a drive path
/// (or a relative one), or a UNC path with a server and a share.
#[cfg_attr(not(windows), allow(dead_code))]
fn plain_windows_path(s: &str) -> Option<std::borrow::Cow<'_, str>> {
    use std::borrow::Cow;
    let is_sep = |c: char| c == '\\' || c == '/';
    let s = match s.strip_prefix(r"\\?\") {
        None => Cow::Borrowed(s),
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => Cow::Borrowed(rest),
        Some(rest) => match rest.get(..4) {
            Some(unc) if unc.eq_ignore_ascii_case(r"UNC\") => {
                Cow::Owned(format!(r"\\{}", &rest[4..]))
            }
            _ => return None,
        },
    };
    let mut chars = s.chars();
    if chars.next().is_some_and(is_sep) && chars.next().is_some_and(is_sep) {
        // `\\server\share\…`: never `\\.\` (a device), never without a share.
        let mut parts = s[2..].split(is_sep);
        let server = parts.next().unwrap_or_default();
        let share = parts.next().unwrap_or_default();
        if server.is_empty() || server == "." || server == "?" || share.is_empty() {
            return None;
        }
    }
    Some(s)
}

/// One parsed command line.
#[derive(Debug, PartialEq, Eq)]
struct Call {
    mode: Mode,
    port: u16,
    session_id: String,
    header: PathBuf,
    /// The user's own status line command, inline: what earlier versions
    /// wrote (Unix only), still taken from a settings file they left.
    passthrough: Option<String>,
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
    let (mut passthrough, mut passthrough_file) = (None, None);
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
            "--passthrough" => {
                passthrough = Some(
                    value
                        .into_string()
                        .map_err(|_| "--passthrough needs UTF-8")?,
                )
            }
            "--passthrough-file" => passthrough_file = Some(PathBuf::from(value)),
            other => return Err(format!("unknown flag {other:?}")),
        }
    }
    if (passthrough.is_some() || passthrough_file.is_some()) && mode != Mode::StatusLine {
        return Err("--passthrough is for the status line".into());
    }
    if passthrough.is_some() && passthrough_file.is_some() {
        return Err("--passthrough and --passthrough-file exclude each other".into());
    }
    Ok(Call {
        mode,
        port: port.ok_or("missing --port")?,
        session_id: session_id.ok_or("missing --session")?,
        header: header.ok_or("missing --header")?,
        passthrough,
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
    #[cfg_attr(not(test), allow(dead_code))]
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
    if let Some((200..=299, answer)) = post(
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
    if let Some(body) = input.whole() {
        if let Ok(payload) = serde_json::from_slice::<serde_json::Value>(body) {
            let conversation = payload
                .get("conversation_id")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            if throttle_passes(&call.header, conversation, unix_now()) {
                match posting {
                    Posting::Detached => post_detached(call, body),
                    Posting::Inline => post_statusline(call, body),
                }
            }
        }
    }
    let file_line = call.passthrough_file.as_deref().and_then(read_user_command);
    match call.passthrough.as_deref().or(file_line.as_deref()) {
        Some(cmd) => user_line(cmd, input, rest, out),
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
        post(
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
/// this process's handles' pipes (below), so the agent reading this
/// process's output sees it end when this process does. One that can't
/// start costs one post; the next repaint past the throttle posts again.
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
    #[cfg(windows)]
    keep_std_handles_from_children();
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
/// only the ones it was given: the copy would hold the agent's pipe to this
/// process's stdout open, and the agent would wait for the copy. This
/// process ends right after, so its own standard handles stop being
/// inheritable here; the copy gets the null and pipe handles `Command` makes
/// for it.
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

/// One `POST` to the daemon on loopback, `Connection: close`, the whole
/// exchange inside `budget` (the connect inside `connect_within` too): the
/// answer's status and body, or `None` on any failure. Plain HTTP/1.1 over a
/// socket: loopback needs no client library, and no proxy setting can
/// reroute it.
fn post(
    port: u16,
    path: &str,
    authorization: &str,
    body: &[u8],
    connect_within: Duration,
    budget: Duration,
) -> Option<(u16, Vec<u8>)> {
    let deadline = Instant::now() + budget;
    let left = || {
        deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
    };
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = connect(address, connect_within.min(left()?)).ok()?;
    stream.set_nodelay(true).ok();
    let head = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: {authorization}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.set_write_timeout(Some(left()?)).ok()?;
    stream.write_all(head.as_bytes()).ok()?;
    stream.write_all(body).ok()?;
    let mut answer = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        stream.set_read_timeout(Some(left()?)).ok()?;
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                answer.extend_from_slice(&chunk[..n]);
                if answer.len() > MAX_ANSWER + 16 * 1024 {
                    return None;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    parse_answer(&answer)
}

/// Connect to the daemon's loopback port. Unix: a refused connection fails
/// at once.
#[cfg(not(windows))]
fn connect(address: SocketAddr, within: Duration) -> std::io::Result<TcpStream> {
    TcpStream::connect_timeout(&address, within)
}

/// Windows answers a connection to a port nobody listens on by retrying the
/// SYN for about 2 s, so a stopped daemon would cost every repaint the whole
/// budget: the socket is told to make no SYN retransmissions first
/// (`SIO_TCP_INITIAL_RTO`, Windows 10 1703 and later; on an older one the
/// call fails and the connect keeps the slow refusal, still bounded).
#[cfg(windows)]
fn connect(address: SocketAddr, within: Duration) -> std::io::Result<TcpStream> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{
        WSAIoctl, SIO_TCP_INITIAL_RTO, TCP_INITIAL_RTO_NO_SYN_RETRANSMISSIONS,
        TCP_INITIAL_RTO_PARAMETERS,
    };

    let socket = socket2::Socket::new(
        socket2::Domain::IPV4,
        socket2::Type::STREAM,
        Some(socket2::Protocol::TCP),
    )?;
    let params = TCP_INITIAL_RTO_PARAMETERS {
        // TCP_INITIAL_RTO_UNSPECIFIED_RTT: keep the system's.
        Rtt: u16::MAX,
        // The header's `(UCHAR)-2`; windows-sys widens the constant to u16.
        MaxSynRetransmissions: TCP_INITIAL_RTO_NO_SYN_RETRANSMISSIONS as u8,
    };
    let mut returned = 0u32;
    // SAFETY: a live socket handle, an input buffer of exactly the struct the
    // control code takes, no output buffer, and a synchronous call (no
    // OVERLAPPED, no completion routine).
    unsafe {
        WSAIoctl(
            socket.as_raw_socket() as usize,
            SIO_TCP_INITIAL_RTO,
            (&params as *const TCP_INITIAL_RTO_PARAMETERS).cast(),
            std::mem::size_of::<TCP_INITIAL_RTO_PARAMETERS>() as u32,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
            None,
        );
    }
    socket.connect_timeout(&address.into(), within)?;
    Ok(socket.into())
}

/// An HTTP/1.1 answer's status and body (`Content-Length`, chunked, or to
/// the connection's end).
fn parse_answer(answer: &[u8]) -> Option<(u16, Vec<u8>)> {
    let end = answer.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&answer[..end]).ok()?;
    let rest = &answer[end + 4..];
    let mut lines = head.split("\r\n");
    let status = lines
        .next()?
        .strip_prefix("HTTP/1.")?
        .split(' ')
        .nth(1)?
        .parse::<u16>()
        .ok()?;
    let (mut length, mut chunked) = (None, false);
    for line in lines {
        let (name, value) = line.split_once(':')?;
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-length") {
            length = Some(value.parse::<usize>().ok()?);
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            chunked = value.eq_ignore_ascii_case("chunked");
        }
    }
    let body = if chunked {
        dechunk(rest)?
    } else if let Some(length) = length {
        rest.get(..length)?.to_vec()
    } else {
        rest.to_vec()
    };
    (body.len() <= MAX_ANSWER).then_some((status, body))
}

/// A chunked body's bytes; `None` when it is cut short.
fn dechunk(mut rest: &[u8]) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        let line_end = rest.windows(2).position(|w| w == b"\r\n")?;
        let size_text = std::str::from_utf8(&rest[..line_end]).ok()?;
        let size = usize::from_str_radix(size_text.split(';').next()?.trim(), 16).ok()?;
        rest = &rest[line_end + 2..];
        if size == 0 {
            return Some(body);
        }
        body.extend_from_slice(rest.get(..size)?);
        rest = rest.get(size + 2..)?;
    }
}

/// The most of a passthrough file read: a status line command is one line
/// or a short script, never more.
const MAX_USER_COMMAND: u64 = 64 * 1024;

/// How long the user's own status line may run before it is stopped: a
/// command that hangs (a network call, a lock) must not keep processes
/// behind it for ever. Generous on purpose. A stopped line shows nothing
/// for that repaint, and Claude Code itself waits up to 10 minutes. A cold
/// Windows PowerShell 5.1 on a fresh CI VM ran past 10 s (the first launch
/// there took about 30 s across both shells), and a slow PC right after
/// boot or an update can be that cold too. Claude Code ends a run that a
/// newer repaint replaces on its own (`taskkill /T` on Windows), so a long
/// limit doesn't pile up superseded runs.
const USER_LINE_LIMIT: Duration = Duration::from_secs(30);

/// The exit code of a user's line stopped at [`USER_LINE_LIMIT`], as
/// coreutils' `timeout` reports it.
const TIMED_OUT: i32 = 124;

/// The user's own status line command from its passthrough file, written by
/// the daemon at spawn (`agents::write_user_line_file`). A file that is gone
/// (scrubbed), unreadable, too large or blank means no line of theirs.
fn read_user_command(path: &Path) -> Option<String> {
    let mut text = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_USER_COMMAND + 1)
        .read_to_string(&mut text)
        .ok()?;
    let text = text.trim();
    (!text.is_empty() && text.len() as u64 <= MAX_USER_COMMAND).then(|| text.to_string())
}

/// The user's own status line command, run with the agent's input as the
/// agent itself would run it: the whole input (streamed past
/// [`MAX_INPUT`], never held) with its trailing newlines cut and one put
/// back (a line-oriented `read -r line` needs it), its output passed to the
/// agent, stderr left as it was, its exit code the run's. Stopped at
/// [`USER_LINE_LIMIT`]: what it printed so far is kept, and the code is
/// [`TIMED_OUT`].
///
/// The shell is the agent's ([`user_line_command`]): `sh -c` on Unix, where
/// Claude Code and Antigravity both run a status line through `/bin/sh`; on
/// Windows the shell that ran this command, so a line written for Git Bash
/// or PowerShell runs in the one it was written for.
fn user_line(cmd: &str, input: &Input, rest: &mut (impl Read + Send), out: &mut impl Write) -> i32 {
    run_user_line(user_line_command(cmd), input, rest, out, USER_LINE_LIMIT)
}

fn run_user_line(
    mut command: std::process::Command,
    input: &Input,
    rest: &mut (impl Read + Send),
    out: &mut impl Write,
    limit: Duration,
) -> i32 {
    command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped());
    // The limit ends the line's whole tree, grandchildren too (a pipeline, a
    // `sleep`, a PowerShell's native commands): ending only the shell would
    // leave them running. Unix keeps the line in this process's group, the
    // one the agent ran the hook in, as the agent itself would run it: a
    // group of its own is a background job on the agent's terminal, and a
    // line that reads `/dev/tty` or sets it with `stty` would stop there
    // (SIGTTIN, SIGTTOU). So the tree is found by parent ids at the limit
    // instead ([`kill_line_tree`]). Windows puts it in a job that ends with
    // this process while the run waits on it: an agent ends a run that a
    // newer repaint replaced with `taskkill /T`, which misses a grandchild
    // whose parent already exited, and the job takes that one along.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(chimaera_core::proc::TREE_CREATION_FLAGS);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            eprintln!("chimaera {SUBCOMMAND}: your status line did not start: {error}");
            if !input.whole {
                drain(rest);
            }
            // What sh reports for a command it can't run.
            return 127;
        }
    };
    #[cfg(windows)]
    let tree = chimaera_core::proc::ProcessTree::adopt(child.id()).ok();
    #[cfg(windows)]
    if let Some(tree) = &tree {
        tree.end_with_owner().ok();
    }
    let deadline = Instant::now() + limit;
    let stdin = child.stdin.take();
    // The output is read on a thread of its own that nobody joins: past the
    // limit a process that left the tree (a `setsid`, a job breakaway) may
    // hold the pipe open, and the run must still end.
    let (chunks, output) = std::sync::mpsc::channel::<Vec<u8>>();
    if let Some(mut stdout) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut buf = [0u8; 16 * 1024];
            loop {
                match stdout.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if chunks.send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
        });
    } else {
        drop(chunks);
    }
    let mut timed_out = false;
    // Fed from a thread while its output is read here: neither side's pipe
    // buffer may fill and stall the other, and a command that never reads
    // its input must not stall us. Ending the line at the limit closes its
    // end of the input, which ends the feed.
    std::thread::scope(|scope| {
        if let Some(stdin) = stdin {
            scope.spawn(move || feed_line(stdin, input, rest));
        }
        loop {
            match output.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(chunk) => {
                    out.write_all(&chunk).ok();
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    timed_out = true;
                    break;
                }
            }
        }
        // The output ended; the shell exits with it, normally at once.
        timed_out = timed_out || !exits_by(&mut child, deadline);
        if timed_out {
            #[cfg(windows)]
            if let Some(tree) = &tree {
                tree.kill();
            }
            #[cfg(unix)]
            kill_line_tree(child.id());
            child.kill().ok();
        }
    });
    if timed_out {
        eprintln!(
            "chimaera {SUBCOMMAND}: your status line ran past {} s and was stopped",
            limit.as_secs()
        );
        child.wait().ok();
        return TIMED_OUT;
    }
    // Run to its end: what it left running on purpose (a background
    // refresh of a cache the next repaint reads) outlives this run, as it
    // would under the agent.
    #[cfg(windows)]
    if let Some(tree) = &tree {
        tree.outlive_owner().ok();
    }
    match child.wait() {
        Ok(status) => exit_code(status),
        Err(_) => 1,
    }
}

/// The most processes [`kill_line_tree`] follows: a status line is a
/// handful; a line that forks without end is stopped at this many.
#[cfg(unix)]
const MAX_LINE_TREE: usize = 256;

/// End the user's line at `root` (this process's child, so its pid can't be
/// reused before it is waited for) and every process below it. Each one is
/// stopped (SIGSTOP) before its children are looked up, so it can neither
/// fork more nor reap one whose pid is about to be signalled; then all are
/// killed. A process that left the tree on purpose (`setsid` and a double
/// fork) is not found, as no process group would have held it either.
#[cfg(unix)]
fn kill_line_tree(root: u32) {
    use nix::sys::signal::{kill, Signal};
    use nix::unistd::Pid;
    let signal = |pid: u32, signal: Signal| {
        if let Ok(pid) = i32::try_from(pid) {
            kill(Pid::from_raw(pid), signal).ok();
        }
    };
    let mut tree = vec![root];
    signal(root, Signal::SIGSTOP);
    let mut next = 0;
    while next < tree.len() && tree.len() < MAX_LINE_TREE {
        let parent = tree[next];
        next += 1;
        for child in children_of(parent) {
            if !tree.contains(&child) && tree.len() < MAX_LINE_TREE {
                signal(child, Signal::SIGSTOP);
                tree.push(child);
            }
        }
    }
    for pid in tree {
        signal(pid, Signal::SIGKILL);
    }
}

/// The pids whose parent is `parent`. Linux: `/proc/<pid>/stat`'s fourth
/// field (after the parenthesized command name, which may hold spaces).
#[cfg(target_os = "linux")]
fn children_of(parent: u32) -> Vec<u32> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let pid = entry.file_name().to_str()?.parse::<u32>().ok()?;
            let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
            let ppid = stat[stat.rfind(')')? + 1..]
                .split_whitespace()
                .nth(1)?
                .parse::<u32>()
                .ok()?;
            (ppid == parent).then_some(pid)
        })
        .collect()
}

/// macOS: libproc's list of a parent's children.
#[cfg(target_os = "macos")]
fn children_of(parent: u32) -> Vec<u32> {
    libproc::processes::pids_by_type(libproc::processes::ProcFilter::ByParentProcess {
        ppid: parent,
    })
    .unwrap_or_default()
    .into_iter()
    .filter(|pid| *pid != 0)
    .collect()
}

/// Elsewhere only the line's shell is ended.
#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn children_of(_parent: u32) -> Vec<u32> {
    Vec::new()
}

/// Whether `child` exits before `deadline`.
fn exits_by(child: &mut std::process::Child, deadline: Instant) -> bool {
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            Ok(None) => return false,
            Err(_) => return true,
        }
    }
}

/// The command that runs the user's line. Unix: `sh -c`, as the agents do.
#[cfg(unix)]
fn user_line_command(cmd: &str) -> std::process::Command {
    let mut command = chimaera_core::proc::command("sh");
    command.arg("-c").arg(cmd);
    command
}

/// Windows: the user's command runs through the shell that ran this one
/// (its parent process), as that shell's agent runs a status line, so it
/// means what it meant there. Claude Code runs both through Git Bash when
/// it finds one, else PowerShell; an agent that starts it some other way
/// gets `cmd.exe /d /s /c`, Node's `shell: true`.
#[cfg(windows)]
fn user_line_command(cmd: &str) -> std::process::Command {
    let shell = parent_image()
        .and_then(|image| ShellKind::of(&image).map(|kind| (kind, image)))
        .unwrap_or_else(|| (ShellKind::Cmd, comspec()));
    shell_command(shell.0, &shell.1, cmd)
}

/// A shell a status line command may have been run through, by how it
/// takes a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
enum ShellKind {
    /// `bash`, `sh` and kin: `-c <command>`.
    Posix,
    /// Windows PowerShell or PowerShell 7: `-Command <command>`.
    PowerShell,
    /// `cmd.exe`: `/d /s /c "<command>"`.
    Cmd,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl ShellKind {
    /// The kind of shell an executable is, by its file name; `None` for one
    /// that isn't a shell (an agent that started this command itself).
    fn of(image: &Path) -> Option<Self> {
        let stem = image.file_stem()?.to_str()?.to_ascii_lowercase();
        match stem.as_str() {
            "bash" | "sh" | "dash" | "zsh" | "ksh" => Some(Self::Posix),
            "pwsh" | "powershell" => Some(Self::PowerShell),
            "cmd" => Some(Self::Cmd),
            _ => None,
        }
    }
}

/// The arguments Claude Code (2.1.337) gives PowerShell for a command it
/// runs as a hook or status line, `cmd` its own: the profile and prompts
/// off, the execution policy bypassed unless
/// `CLAUDE_CODE_POWERSHELL_RESPECT_EXECUTION_POLICY` is set, `${VAR}` of
/// its three variables read from the environment, and its exit-code
/// epilogue, which keeps a failing last command from failing the run.
#[cfg_attr(not(windows), allow(dead_code))]
fn powershell_args(cmd: &str, respect_policy: bool) -> Vec<String> {
    let mut args = vec!["-NoProfile".to_string(), "-NonInteractive".to_string()];
    if !respect_policy {
        args.extend(["-ExecutionPolicy".to_string(), "Bypass".to_string()]);
    }
    let mut cmd = cmd.to_string();
    for var in [
        "CLAUDE_PROJECT_DIR",
        "CLAUDE_PLUGIN_ROOT",
        "CLAUDE_PLUGIN_DATA",
    ] {
        cmd = cmd.replace(&format!("${{{var}}}"), &format!("${{env:{var}}}"));
    }
    args.push("-Command".to_string());
    args.push(format!(
        "{cmd}\n; if (-not $?) {{ if ($LASTEXITCODE -eq 2) {{ exit 2 }} }}"
    ));
    args
}

/// A command for Git Bash as Claude Code (2.1.337) hands it over on
/// Windows: one whose first word names a `.sh` file runs through `bash`
/// (Windows can't start a script by itself). The first word is read as
/// bash reads it: quotes join, a backslash takes the next character.
#[cfg_attr(not(windows), allow(dead_code))]
fn bash_line(cmd: &str) -> String {
    let trimmed = cmd.trim();
    let mut first = String::new();
    let mut chars = trimmed.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' | '\'' => {
                for q in chars.by_ref() {
                    if q == c {
                        break;
                    }
                    first.push(q);
                }
            }
            '\\' if chars.peek().is_some() => first.extend(chars.next()),
            c if c.is_whitespace() => break,
            c => first.push(c),
        }
    }
    if first.ends_with(".sh") {
        format!("bash {cmd}")
    } else {
        cmd.to_string()
    }
}

/// The user's command for `shell` at `image`. `cmd.exe` takes its command
/// line as it is (`/s` strips the outer quotes), so it is passed raw.
#[cfg(windows)]
fn shell_command(kind: ShellKind, image: &Path, cmd: &str) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    let mut command = chimaera_core::proc::command(image);
    match kind {
        ShellKind::Posix => {
            command.arg("-c").arg(bash_line(cmd));
        }
        ShellKind::PowerShell => {
            let respect =
                std::env::var_os("CLAUDE_CODE_POWERSHELL_RESPECT_EXECUTION_POLICY").is_some();
            command.args(powershell_args(cmd, respect));
        }
        ShellKind::Cmd => {
            command.raw_arg(format!("/d /s /c \"{cmd}\""));
        }
    }
    command
}

/// `%ComSpec%`, else `cmd.exe` in the system folder.
#[cfg(windows)]
fn comspec() -> PathBuf {
    std::env::var_os("ComSpec")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| {
            let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
            PathBuf::from(root).join("System32").join("cmd.exe")
        })
}

/// The executable of this process's parent, while it runs: the shell an
/// agent ran this command through. `None` when it has exited or can't be
/// read, or when the parent id now names a process started after this one
/// (the id was reused).
#[cfg(windows)]
fn parent_image() -> Option<PathBuf> {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetProcessTimes, OpenProcess, QueryFullProcessImageNameW,
        PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let own = std::process::id();
    // SAFETY: a process snapshot; the handle is closed below.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut parent = None;
    // SAFETY: zeroed is a valid PROCESSENTRY32W; dwSize is set before use.
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    // SAFETY: the snapshot handle is open and `entry` is sized.
    let mut more = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
    while more {
        if entry.th32ProcessID == own {
            parent = Some(entry.th32ParentProcessID);
            break;
        }
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
    }
    // SAFETY: closing the snapshot handle this function opened.
    unsafe { CloseHandle(snapshot) };
    let parent = parent.filter(|pid| *pid != 0)?;

    let created = |process| {
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut creation, mut exit, mut kernel, mut user) = (zero, zero, zero, zero);
        // SAFETY: the handle is open with query rights; the four FILETIMEs
        // outlive the call.
        let ok =
            unsafe { GetProcessTimes(process, &mut creation, &mut exit, &mut kernel, &mut user) };
        (ok != 0)
            .then(|| (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime))
    };
    // SAFETY: opening a process for limited queries; closed below.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, parent) };
    if process.is_null() {
        return None;
    }
    // SAFETY: the pseudo handle needs no closing.
    let ours = created(unsafe { GetCurrentProcess() });
    let image = (|| {
        if created(process)? > ours? {
            return None;
        }
        let mut name = vec![0u16; 32 * 1024];
        let mut len = name.len() as u32;
        // SAFETY: the handle is open; `name` holds `len` UTF-16 units and
        // outlives the call, which writes back how many it used.
        let ok = unsafe {
            QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, name.as_mut_ptr(), &mut len)
        };
        (ok != 0).then(|| {
            use std::os::windows::ffi::OsStringExt;
            PathBuf::from(OsString::from_wide(&name[..len as usize]))
        })
    })();
    // SAFETY: closing the handle this function opened.
    unsafe { CloseHandle(process) };
    image
}

/// Write the input to the user's line: what was read, then the rest of
/// stdin, every trailing newline held back and one written at the end. A
/// command that stops reading ends the feed; the rest of stdin is still
/// read, for the agent's sake.
fn feed_line(mut to: impl Write, input: &Input, rest: &mut impl Read) {
    let mut trimmed = TrimNewlines {
        to: &mut to,
        held: 0,
    };
    let mut fed = trimmed.feed(&input.bytes);
    if !input.whole {
        let mut chunk = [0u8; 64 * 1024];
        loop {
            match rest.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) if fed.is_ok() => fed = trimmed.feed(&chunk[..n]),
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
    }
    if fed.is_ok() {
        to.write_all(b"\n").ok();
    }
}

/// A writer that holds back a trailing run of newlines until more text
/// follows them.
struct TrimNewlines<'a, W: Write> {
    to: &'a mut W,
    held: usize,
}

impl<W: Write> TrimNewlines<'_, W> {
    fn feed(&mut self, chunk: &[u8]) -> std::io::Result<()> {
        match chunk.iter().rposition(|&b| b != b'\n') {
            Some(last) => {
                self.to.write_all(&b"\n".repeat(self.held))?;
                self.to.write_all(&chunk[..=last])?;
                self.held = chunk.len() - last - 1;
            }
            None => self.held += chunk.len(),
        }
        Ok(())
    }
}

/// The code `sh` would report for the user's line: its own, or 128 + the
/// signal that ended it.
fn exit_code(status: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    status.code().unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;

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
            passthrough: None,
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
                passthrough: None,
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
            "--passthrough",
            "my-line --short",
        ]))
        .unwrap();
        assert_eq!(parsed.passthrough.as_deref(), Some("my-line --short"));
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
        // The key never rides the command line: there is no flag for it.
        for bad in [
            &["statusline", "--port", "1", "--session", "s-1"][..],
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

    /// Windows: one string for Git Bash, `cmd.exe` and PowerShell. Only the
    /// characters that need it are quoted, in place; what some shell would
    /// still expand inside quotes is refused.
    #[test]
    fn windows_words_mean_the_same_in_every_shell() {
        assert_eq!(
            windows_word(r"C:\Program Files\chimaera\chimaera.exe").as_deref(),
            Some(r#"C:/Program" "Files/chimaera/chimaera.exe"#)
        );
        assert_eq!(
            windows_word(r"C:\Users\ADMINI~1\AppData\Local\chimaera\run\agents\s-1-statusline.hdr")
                .as_deref(),
            Some("C:/Users/ADMINI~1/AppData/Local/chimaera/run/agents/s-1-statusline.hdr")
        );
        assert_eq!(
            windows_word(r"C:\Users\o'brien (x)\a&b,c.exe").as_deref(),
            Some(r#"C:/Users/o"'"brien" ("x")"/a"&"b","c.exe"#)
        );
        assert_eq!(
            windows_word(r"\\?\C:\x y\c.exe").as_deref(),
            Some(r#"C:/x" "y/c.exe"#)
        );
        // Non-ASCII is quoted: PowerShell splits on Unicode spaces.
        assert_eq!(
            windows_word("C:\\Users\\José\\c.exe").as_deref(),
            Some("C:/Users/Jos\"é\"/c.exe")
        );
        // UNC, plain or verbatim: `//server/share/…`, which Git Bash leaves be.
        assert_eq!(
            windows_word(r"\\files\home\me\run\s-1.hdr").as_deref(),
            Some("//files/home/me/run/s-1.hdr")
        );
        assert_eq!(
            windows_word(r"\\?\UNC\files\home\a b\chimaera.exe").as_deref(),
            Some(r#"//files/home/a" "b/chimaera.exe"#)
        );
        // `!` and `%` are quoted like any other; `$` only as the last of its
        // quoted run.
        assert_eq!(
            windows_word(r"C:\Users\we!rd 50%\my$tuff\end$\c.exe").as_deref(),
            Some(r#"C:/Users/we"!"rd" "50"%"/my"$"tuff/end"$"/c.exe"#)
        );
        assert_eq!(windows_word(r"C:\a$").as_deref(), Some(r#"C:/a"$""#));
        // The pinned copy (`pin`): a build id's `.` and `-` stay bare.
        assert_eq!(
            windows_word(
                r"C:\Users\O'Brien Smith\.chimaera\builds\5f3c2a1-dirty.1783438290\chimaera.exe"
            )
            .as_deref(),
            Some(
                r#"C:/Users/O"'"Brien" "Smith/.chimaera/builds/5f3c2a1-dirty.1783438290/chimaera.exe"#
            )
        );
        for refused in [
            r"C:\a$(b)\c.exe",
            r"C:\a${b}\c.exe",
            r"C:\a$ b\c.exe",
            r"C:\a`b\c.exe",
            r#"C:\a"b\c.exe"#,
            "C:\\a\u{201C}b\\c.exe",
            "C:\\a\u{201D}b\\c.exe",
            "C:\\a\u{201E}b\\c.exe",
            "C:\\a\nb",
            r"\\.\pipe\chimaera",
            r"\\?\Volume{0b1c}\c.exe",
            r"\\?\GLOBALROOT\Device\x",
            r"\\server",
            r"\\server\",
            "",
        ] {
            assert_eq!(windows_word(refused), None, "{refused:?}");
        }
    }

    /// `cmd.exe` expands `%NAME%` even inside quotes: two `%` with no `/`
    /// between them refuse the whole Windows line; a lone `%`, or `%`s
    /// in different path components, are kept.
    #[test]
    fn a_percent_pair_cmd_would_expand_is_refused() {
        assert!(!cmd_would_expand(
            r#"C:/Users/50"%"/c.exe agent-hook statusline --header C:/Users/50"%"/s.hdr"#
        ));
        assert!(!cmd_would_expand("C:/a/c.exe --header C:/b/s.hdr"));
        assert!(cmd_would_expand(r#"C:/Users/50"%"off"%"/c.exe"#));
        assert!(cmd_would_expand(r#"C:/a/b"%%"/c.exe"#));
        let exe = Path::new(r"C:\Users\50%PATH%\chimaera.exe");
        let header = Path::new(r"C:\run\s-1-statusline.hdr");
        let line = command_for(exe, Mode::StatusLine, 1, "s-1", header, None);
        assert_eq!(line.is_none(), cfg!(windows), "{line:?}");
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

    #[test]
    fn answers_parse_by_length_chunks_or_close() {
        assert_eq!(
            parse_answer(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}extra"),
            Some((200, b"{}".to_vec()))
        );
        assert_eq!(
            parse_answer(b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n3\r\n{\"a\r\n4;x=y\r\n\":1}\r\n0\r\n\r\n"),
            Some((200, br#"{"a":1}"#.to_vec()))
        );
        assert_eq!(
            parse_answer(b"HTTP/1.1 204 No Content\r\n\r\n"),
            Some((204, Vec::new()))
        );
        // Cut short: no answer, rather than half of one.
        assert_eq!(
            parse_answer(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n{}"),
            None
        );
        assert_eq!(
            parse_answer(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nab"),
            None
        );
        assert_eq!(parse_answer(b"garbage"), None);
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

    /// The user's line gets the whole input, also past the cap (streamed),
    /// its trailing newlines cut to one, however they fall across reads.
    #[test]
    fn the_users_line_is_fed_the_whole_input_with_one_newline() {
        let mut fed = Vec::new();
        let whole = Input {
            bytes: b"{\"a\":1}\n\n\n".to_vec(),
            whole: true,
        };
        feed_line(&mut fed, &whole, &mut std::io::empty());
        assert_eq!(fed, b"{\"a\":1}\n");

        let mut big = vec![b'x'; MAX_INPUT + 50];
        big.extend_from_slice(b"\n\ny\n\n");
        let mut reader: &[u8] = &big;
        let first = read_input(&mut reader);
        let mut fed = Vec::new();
        feed_line(&mut fed, &first, &mut reader);
        let mut expected = vec![b'x'; MAX_INPUT + 50];
        expected.extend_from_slice(b"\n\ny\n");
        assert_eq!(fed.len(), expected.len());
        assert!(fed == expected);

        // Newlines that end one read and a text that starts the next.
        let mut out = Vec::new();
        let mut trimmed = TrimNewlines {
            to: &mut out,
            held: 0,
        };
        trimmed.feed(b"a\n").unwrap();
        trimmed.feed(b"\n").unwrap();
        trimmed.feed(b"b\n").unwrap();
        assert_eq!(out, b"a\n\nb");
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
        let mut c = call(Mode::StatusLine, port, &header);
        c.passthrough = Some("read -r line && printf 'got:%s' \"$line\"; exit 3".into());
        let mut out = Vec::new();
        let code = exec(&c, b"{\"model\":{}}\n\n", &mut out);
        assert_eq!(String::from_utf8(out).unwrap(), "got:{\"model\":{}}");
        assert_eq!(code, 3);

        // Past the cap: nothing posted, but the line still gets all of it.
        let mut big = br#"{"model":""#.to_vec();
        big.resize(MAX_INPUT + 100, b'x');
        big.extend_from_slice(b"\"}\n");
        c.passthrough = Some("wc -c | tr -d ' '".into());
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

    fn whole(bytes: &[u8]) -> Input {
        Input {
            bytes: bytes.to_vec(),
            whole: true,
        }
    }

    /// A shell command for the platform's own shell: `sh -c` on Unix,
    /// `cmd.exe /d /s /c` on Windows (the fallback when no shell ran us).
    fn platform_line(unix: &str, windows: &str) -> std::process::Command {
        if cfg!(windows) {
            user_line_command_for_test(windows)
        } else {
            user_line_command_for_test(unix)
        }
    }

    #[cfg(unix)]
    fn user_line_command_for_test(cmd: &str) -> std::process::Command {
        user_line_command(cmd)
    }

    #[cfg(windows)]
    fn user_line_command_for_test(cmd: &str) -> std::process::Command {
        shell_command(ShellKind::Cmd, &comspec(), cmd)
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
        assert_eq!(read_user_command(&user).as_deref(), Some(line));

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
        std::fs::write(&user, vec![b'x'; MAX_USER_COMMAND as usize + 1]).unwrap();
        assert_eq!(read_user_command(&user), None);
    }

    /// The user's line gets the input and its output and exit code are the
    /// run's, through the platform's shell; a failing one keeps its code.
    #[test]
    fn the_users_line_output_and_code_pass_through() {
        let mut out = Vec::new();
        let code = run_user_line(
            platform_line(
                "read -r l; printf 'ok:%s' \"$l\"",
                "echo off& set /p L=& call echo ok:%L%",
            ),
            &whole(b"{\"a\":\"b c\"}\n"),
            &mut std::io::empty(),
            &mut out,
            Duration::from_secs(20),
        );
        assert_eq!(code, 0);
        assert_eq!(
            String::from_utf8(out).unwrap().trim_end(),
            "ok:{\"a\":\"b c\"}"
        );

        let mut out = Vec::new();
        let code = run_user_line(
            platform_line("printf partial; exit 7", "echo partial& exit /b 7"),
            &whole(b"{}"),
            &mut std::io::empty(),
            &mut out,
            Duration::from_secs(20),
        );
        assert_eq!(code, 7);
        assert_eq!(String::from_utf8(out).unwrap().trim_end(), "partial");

        // A shell that can't start: sh's code for that, nothing printed.
        let mut out = Vec::new();
        let missing = chimaera_core::test_support::temp_path("chimaera-agent-hook-noshell")
            .join("no-such-shell");
        let code = run_user_line(
            chimaera_core::proc::command(missing),
            &whole(b"{}"),
            &mut std::io::empty(),
            &mut out,
            Duration::from_secs(20),
        );
        assert_eq!(code, 127);
        assert!(out.is_empty());
    }

    /// A line that runs past the limit is stopped, with what it printed so
    /// far kept, even when it left a grandchild holding its output (Windows:
    /// the job ends the whole tree) and never reads its input.
    #[test]
    fn a_slow_users_line_is_stopped_at_the_limit() {
        let mut out = Vec::new();
        let started = Instant::now();
        let code = run_user_line(
            platform_line(
                "printf partial; sleep 30; printf never",
                "echo partial& ping -n 30 127.0.0.1 >nul& echo never",
            ),
            // More than a pipe buffer, never read by the line.
            &whole(&vec![b'x'; 256 * 1024]),
            &mut std::io::empty(),
            &mut out,
            Duration::from_millis(1500),
        );
        let took = started.elapsed();
        assert_eq!(code, TIMED_OUT);
        assert_eq!(String::from_utf8(out).unwrap().trim_end(), "partial");
        assert!(took < Duration::from_secs(10), "{took:?}");
    }

    /// Unix: the user's line runs in the hook's own process group, as the
    /// agent would run it, so on the agent's terminal it is a foreground
    /// process: one that reads `/dev/tty` or runs `stty` doesn't stop on
    /// SIGTTIN or SIGTTOU.
    #[cfg(unix)]
    #[test]
    fn the_users_line_runs_in_the_hooks_process_group() {
        let line = if cfg!(target_os = "linux") {
            // `sh`'s command name has no space: the group is field 5.
            "cut -d' ' -f5 /proc/$$/stat"
        } else {
            "ps -o pgid= -p $$"
        };
        let mut out = Vec::new();
        let code = run_user_line(
            user_line_command(line),
            &whole(b"{}"),
            &mut std::io::empty(),
            &mut out,
            Duration::from_secs(20),
        );
        assert_eq!(code, 0);
        assert_eq!(
            String::from_utf8(out).unwrap().trim(),
            nix::unistd::getpgrp().to_string()
        );
    }

    /// Unix: past the limit the whole tree below the line's shell ends, a
    /// background grandchild too, without a process group of its own.
    #[cfg(unix)]
    #[test]
    fn a_stopped_line_takes_its_grandchildren_along() {
        let mut out = Vec::new();
        let code = run_user_line(
            user_line_command("sleep 60 & echo $!; sh -c 'sleep 60'"),
            &whole(b"{}"),
            &mut std::io::empty(),
            &mut out,
            Duration::from_millis(1500),
        );
        assert_eq!(code, TIMED_OUT);
        let pid: i32 = String::from_utf8(out).unwrap().trim().parse().unwrap();
        // Killed, then reaped by whoever adopted it.
        let deadline = Instant::now() + Duration::from_secs(10);
        while nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok() {
            assert!(Instant::now() < deadline, "the grandchild {pid} still runs");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn shells_are_known_by_their_file_names() {
        for (image, kind) in [
            (
                r"C:\Program Files\Git\usr\bin\bash.exe",
                Some(ShellKind::Posix),
            ),
            (r"C:\Program Files\Git\bin\BASH.EXE", Some(ShellKind::Posix)),
            (r"C:\msys64\usr\bin\sh.exe", Some(ShellKind::Posix)),
            ("/bin/sh", Some(ShellKind::Posix)),
            (
                r"C:\Program Files\PowerShell\7\pwsh.exe",
                Some(ShellKind::PowerShell),
            ),
            (
                r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
                Some(ShellKind::PowerShell),
            ),
            (r"C:\Windows\System32\cmd.exe", Some(ShellKind::Cmd)),
            (r"C:\Users\u\.local\bin\claude.exe", None),
            (r"C:\tools\agy.exe", None),
        ] {
            let image = image.replace('\\', std::path::MAIN_SEPARATOR_STR);
            assert_eq!(ShellKind::of(Path::new(&image)), kind, "{image}");
        }
    }

    /// PowerShell gets Claude Code's own arguments for a status line.
    #[test]
    fn powershell_runs_the_line_as_claude_code_does() {
        assert_eq!(
            powershell_args("& \"C:\\x y\\line.ps1\" ${CLAUDE_PROJECT_DIR}", false),
            [
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                "& \"C:\\x y\\line.ps1\" ${env:CLAUDE_PROJECT_DIR}\n; \
                 if (-not $?) { if ($LASTEXITCODE -eq 2) { exit 2 } }",
            ]
        );
        assert_eq!(
            powershell_args("x", true)[..3],
            ["-NoProfile", "-NonInteractive", "-Command"]
        );
    }

    /// Git Bash gets a `.sh` first word through `bash`, as Claude Code
    /// hands it over on Windows; anything else as it is.
    #[test]
    fn a_shell_script_first_word_runs_through_bash() {
        for (cmd, line) in [
            ("~/.claude/line.sh", "bash ~/.claude/line.sh"),
            (
                "'C:/My Tools/line.sh' --x",
                "bash 'C:/My Tools/line.sh' --x",
            ),
            (r"C:/My\ Tools/line.sh", r"bash C:/My\ Tools/line.sh"),
            ("node line.js", "node line.js"),
            ("line.shx", "line.shx"),
            ("echo a.sh", "echo a.sh"),
        ] {
            assert_eq!(bash_line(cmd), line, "{cmd}");
        }
    }

    /// Windows: each shell an agent may run the line through takes it with
    /// its own syntax, quotes and all, and gets the agent's input.
    #[cfg(windows)]
    #[test]
    fn windows_shells_run_the_line_in_their_own_syntax() {
        let input = whole("{\"model\":{\"id\":\"opus\"},\"cwd\":\"C:\\\\a b\"}\n".as_bytes());
        let run = |kind, image: &Path, cmd: &str| {
            let mut out = Vec::new();
            let code = run_user_line(
                shell_command(kind, image, cmd),
                &input,
                &mut std::io::empty(),
                &mut out,
                Duration::from_secs(30),
            );
            (code, String::from_utf8_lossy(&out).trim_end().to_string())
        };
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        let powershell = system.join(r"WindowsPowerShell\v1.0\powershell.exe");
        assert_eq!(
            run(
                ShellKind::PowerShell,
                &powershell,
                "$j = [Console]::In.ReadToEnd() | ConvertFrom-Json; \"ps: $($j.model.id) in $($j.cwd)\"",
            ),
            (0, "ps: opus in C:\\a b".to_string())
        );
        assert_eq!(
            run(
                ShellKind::Cmd,
                &comspec(),
                "echo \"quoted & kept\"& findstr opus >nul && echo found"
            ),
            (0, "\"quoted & kept\"\r\nfound".to_string())
        );
        // Git Bash, where installed (it is on CI's Windows runners).
        let bash = Path::new(r"C:\Program Files\Git\bin\bash.exe");
        if bash.exists() {
            assert_eq!(
                run(
                    ShellKind::Posix,
                    bash,
                    "printf 'sh:%s' \"$(cat | tr -d '\\r')\" | head -c 30"
                ),
                (0, "sh:{\"model\":{\"id\":\"opus\"},\"cwd".to_string())
            );
        }
    }
}
