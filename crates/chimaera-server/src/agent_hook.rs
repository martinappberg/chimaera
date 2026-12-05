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
//! read; one blocking HTTP/1.1 request to loopback. Whatever goes wrong — the
//! daemon away or refusing, the header file gone, input that is not JSON —
//! it ends quickly, prints nothing of its own and exits 0, as the scripts it
//! replaces did.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The subcommand both binaries that can run the daemon (`chimaera` and the
/// app's own executable) dispatch to [`run`].
pub const SUBCOMMAND: &str = "agent-hook";

/// What the agent runs the command for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// The status line: post usage and the conversation id, throttled, and
    /// print the user's own status line, if any (`--passthrough`).
    StatusLine,
    /// Claude Code's SessionStart command hook: post the hook input and print
    /// the daemon's answer, which Claude reads as the hook's output.
    SessionStart,
}

impl Mode {
    fn arg(self) -> &'static str {
        match self {
            Mode::StatusLine => "statusline",
            Mode::SessionStart => "session-start",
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

/// The status line's whole request, connect to answer. It runs in the
/// foreground of a repaint, so it is bounded tightly; the daemon is on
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

/// The executable a session's settings name as the command: this process's
/// own, resolved once. The daemon pins it at start (`lifecycle::run`), before
/// an update could replace the file: Linux then reports a replaced binary as
/// `<path> (deleted)`, which is cut back to the path, where the new build
/// sits. `None` when the platform can't say (the settings then carry no
/// status line or SessionStart hook; logged).
pub(crate) fn hook_exe() -> Option<&'static Path> {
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
/// (+ `--passthrough <user command>` for a status line that keeps the
/// user's own). `None` when a path can't be written so that every shell an
/// agent may use parses it the same (see [`shell_word`]); the caller then
/// leaves that entry out, logged.
pub(crate) fn command(
    mode: Mode,
    port: u16,
    session_id: &str,
    header: &Path,
    passthrough: Option<&str>,
) -> Option<String> {
    let exe = hook_exe()?;
    command_for(exe, mode, port, session_id, header, passthrough)
}

fn command_for(
    exe: &Path,
    mode: Mode,
    port: u16,
    session_id: &str,
    header: &Path,
    passthrough: Option<&str>,
) -> Option<String> {
    if !safe_session_id(session_id) {
        return None;
    }
    let mut line = format!(
        "{} {SUBCOMMAND} {} --port {port} --session {session_id} --header {}",
        shell_word(&exe.to_string_lossy())?,
        mode.arg(),
        shell_word(&header.to_string_lossy())?,
    );
    if let Some(cmd) = passthrough {
        line.push_str(" --passthrough ");
        line.push_str(&shell_word(cmd)?);
    }
    Some(line)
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
/// in all three (checked live). Backslashes become forward slashes (bash
/// would eat them; Windows takes either), and every run of characters other
/// than ASCII letters, digits and `/ : . _ - ~` is double-quoted where it
/// stands — never the whole word, since PowerShell reads a line that starts
/// with a quote as a string expression, not a command. Characters that
/// some of the three would still expand inside double quotes (`$` and `` ` ``
/// in PowerShell and bash, `%` and `!` in `cmd.exe`), a double quote itself
/// and control characters can't be written: `None`.
#[cfg(windows)]
fn shell_word(s: &str) -> Option<String> {
    windows_word(s)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn windows_word(s: &str) -> Option<String> {
    // `\\?\C:\…`, a verbatim path, is the same file as `C:\…`.
    let s = s
        .strip_prefix(r"\\?\")
        .filter(|rest| rest.as_bytes().get(1) == Some(&b':'))
        .unwrap_or(s);
    if s.is_empty()
        || s.chars()
            .any(|c| matches!(c, '"' | '$' | '`' | '%' | '!') || c.is_control())
    {
        return None;
    }
    let bare = |(i, c): (usize, char)| {
        c.is_ascii_alphanumeric() || matches!(c, '/' | ':' | '.' | '_' | '-') || (c == '~' && i > 0)
    };
    let mut out = String::with_capacity(s.len() + 8);
    let mut quoted = false;
    for (i, c) in s.chars().enumerate() {
        let c = if c == '\\' { '/' } else { c };
        let is_bare = bare((i, c));
        if is_bare == quoted {
            out.push('"');
            quoted = !quoted;
        }
        out.push(c);
    }
    if quoted {
        out.push('"');
    }
    Some(out)
}

/// One parsed command line.
#[derive(Debug, PartialEq, Eq)]
struct Call {
    mode: Mode,
    port: u16,
    session_id: String,
    header: PathBuf,
    passthrough: Option<String>,
}

/// Parse the arguments after `agent-hook`. Unknown flags are refused, so a
/// mistake in a writer shows up in its tests rather than as a silent no-op.
fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Call, String> {
    let mut args = args.into_iter();
    let mode = match args.next().as_deref().and_then(|m| m.to_str()) {
        Some("statusline") => Mode::StatusLine,
        Some("session-start") => Mode::SessionStart,
        Some(other) => return Err(format!("unknown mode {other:?}")),
        None => return Err("missing mode (statusline | session-start)".into()),
    };
    let (mut port, mut session_id, mut header, mut passthrough) = (None, None, None, None);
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
            other => return Err(format!("unknown flag {other:?}")),
        }
    }
    if passthrough.is_some() && mode != Mode::StatusLine {
        return Err("--passthrough is for the status line".into());
    }
    Ok(Call {
        mode,
        port: port.ok_or("missing --port")?,
        session_id: session_id.ok_or("missing --session")?,
        header: header.ok_or("missing --header")?,
        passthrough,
    })
}

/// The `agent-hook` entry point: the arguments after the subcommand in,
/// the process's exit code out. Exit 2 only for arguments it can't parse
/// (a writer's bug, said on stderr); 0 otherwise, or the user's own status
/// line's code when it ran one.
pub fn run(args: impl IntoIterator<Item = OsString>) -> i32 {
    let call = match parse(args) {
        Ok(call) => call,
        Err(message) => {
            eprintln!("chimaera {SUBCOMMAND}: {message}");
            return 2;
        }
    };
    let input = read_input(&mut std::io::stdin().lock());
    let mut stdout = std::io::stdout().lock();
    let code = execute(&call, input.as_deref(), &mut stdout);
    stdout.flush().ok();
    code
}

/// Everything on `reader` up to [`MAX_INPUT`]; `None` past it (still read
/// to the end, so the writer never sees a broken pipe).
fn read_input(reader: &mut impl Read) -> Option<Vec<u8>> {
    let mut input = Vec::new();
    let read = reader
        .take(MAX_INPUT as u64 + 1)
        .read_to_end(&mut input)
        .is_ok();
    if input.len() > MAX_INPUT {
        std::io::copy(reader, &mut std::io::sink()).ok();
        return None;
    }
    read.then_some(input)
}

fn execute(call: &Call, input: Option<&[u8]>, out: &mut impl Write) -> i32 {
    match call.mode {
        Mode::StatusLine => statusline(call, input, out),
        Mode::SessionStart => {
            session_start(call, input, out);
            0
        }
    }
}

/// The input as a JSON value, when it is one: anything else is never
/// posted, since the ingest route refuses it.
fn json_input(input: Option<&[u8]>) -> Option<serde_json::Value> {
    serde_json::from_slice(input?).ok()
}

/// SessionStart: post the hook input and print a 2xx answer's bytes
/// unchanged; print nothing when the daemon is away or refuses (`curl -f`).
fn session_start(call: &Call, input: Option<&[u8]>, out: &mut impl Write) {
    let (Some(body), Some(_)) = (input, json_input(input)) else {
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

/// The status line: run the user's own line, if any, with the same input;
/// post the input when the throttle lets it through; print the user's
/// line's output and exit with its code (or print nothing and exit 0).
fn statusline(call: &Call, input: Option<&[u8]>, out: &mut impl Write) -> i32 {
    // Started first, so the user's line renders while the post is in flight.
    let user_line = call
        .passthrough
        .as_deref()
        .and_then(|cmd| UserLine::start(cmd, input.unwrap_or_default()));
    if let (Some(body), Some(payload)) = (input, json_input(input)) {
        let conversation = payload
            .get("conversation_id")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        if throttle_passes(&call.header, conversation, unix_now()) {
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
    }
    match user_line {
        Some(line) => line.finish(out),
        None => 0,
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

/// The user's own status line command, run with the agent's input as the
/// script ran it: through `sh -c`, the input with its trailing newlines cut
/// and one put back (a line-oriented `read -r line` needs it), stdout
/// collected for the agent, stderr left as it was.
struct UserLine {
    child: std::process::Child,
    feeder: Option<std::thread::JoinHandle<()>>,
}

impl UserLine {
    /// Unix: `sh -c <cmd>`. Windows never gets a passthrough (which shell an
    /// agent there runs the user's command through can't be known, so the
    /// writer leaves their line in charge instead); one given anyway is
    /// refused aloud here, never run through a guessed shell.
    fn start(cmd: &str, input: &[u8]) -> Option<UserLine> {
        #[cfg(unix)]
        let spawned = std::process::Command::new("sh")
            .arg("-c")
            .arg(cmd)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn();
        #[cfg(windows)]
        let spawned: std::io::Result<std::process::Child> = {
            let _ = cmd;
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "a status line passthrough is not supported on Windows",
            ))
        };
        let mut child = match spawned {
            Ok(child) => child,
            Err(error) => {
                eprintln!("chimaera {SUBCOMMAND}: your status line did not start: {error}");
                return None;
            }
        };
        let mut line = input.to_vec();
        while line.last() == Some(&b'\n') {
            line.pop();
        }
        line.push(b'\n');
        // Fed from a thread: input larger than the pipe's buffer must not
        // block the post, and a command that never reads must not block us.
        let feeder = child.stdin.take().map(|mut stdin| {
            std::thread::spawn(move || {
                stdin.write_all(&line).ok();
            })
        });
        Some(UserLine { child, feeder })
    }

    fn finish(mut self, out: &mut impl Write) -> i32 {
        let mut printed = Vec::new();
        if let Some(mut stdout) = self.child.stdout.take() {
            stdout.read_to_end(&mut printed).ok();
        }
        out.write_all(&printed).ok();
        if let Some(feeder) = self.feeder.take() {
            feeder.join().ok();
        }
        match self.child.wait() {
            Ok(status) => exit_code(status),
            Err(_) => 1,
        }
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
        }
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
        for refused in [
            r"C:\a$b\c.exe",
            r"C:\100%\c.exe",
            r"C:\a`b\c.exe",
            r"C:\wow!\c.exe",
            "C:\\a\nb",
            "",
        ] {
            assert_eq!(windows_word(refused), None, "{refused:?}");
        }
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
        let code = execute(
            &call(Mode::SessionStart, port, &header),
            Some(input),
            &mut out,
        );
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

    /// A refusal, a daemon that is gone, a missing header file and input
    /// that is not JSON all print nothing, quickly, and exit 0.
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
            execute(
                &call(Mode::SessionStart, port, &header),
                Some(input),
                &mut out
            ),
            0
        );
        assert!(out.is_empty());
        server.join().unwrap();

        // Nobody listens on that port any more.
        let started = Instant::now();
        assert_eq!(
            execute(
                &call(Mode::SessionStart, port, &header),
                Some(input),
                &mut out
            ),
            0
        );
        assert!(out.is_empty());
        let missing = dir.join("s-gone-statusline.hdr");
        assert_eq!(
            execute(
                &call(Mode::SessionStart, port, &missing),
                Some(input),
                &mut out
            ),
            0
        );
        assert_eq!(
            execute(
                &call(Mode::SessionStart, port, &header),
                Some(b"not json"),
                &mut out
            ),
            0
        );
        assert_eq!(
            execute(&call(Mode::SessionStart, port, &header), None, &mut out),
            0
        );
        assert!(out.is_empty());
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
    }

    /// A daemon that accepts but never answers costs the status line its
    /// budget, no more.
    #[test]
    fn a_stalled_daemon_costs_at_most_the_budget() {
        let dir = chimaera_core::test_support::temp_path("chimaera-agent-hook-stall");
        let header = session(&dir, "K");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let started = Instant::now();
        let mut out = Vec::new();
        let code = execute(
            &call(Mode::StatusLine, port, &header),
            Some(br#"{"model":{}}"#),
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
            execute(
                &call(Mode::StatusLine, port, &header),
                Some(input),
                &mut out
            ),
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

    #[test]
    fn oversized_input_is_drained_and_never_posted() {
        let big = vec![b' '; MAX_INPUT + 10];
        let mut reader: &[u8] = &big;
        assert_eq!(read_input(&mut reader), None);
        assert!(reader.is_empty(), "read to its end");
        let mut small: &[u8] = b"{}";
        assert_eq!(read_input(&mut small).as_deref(), Some(&b"{}"[..]));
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
        let mut c = call(Mode::StatusLine, 9, &header);
        c.passthrough = Some("read -r line && printf 'got:%s' \"$line\"; exit 3".into());
        let mut out = Vec::new();
        let code = execute(&c, Some(b"{\"model\":{}}\n\n"), &mut out);
        assert_eq!(String::from_utf8(out).unwrap(), "got:{\"model\":{}}");
        assert_eq!(code, 3);
    }
}
