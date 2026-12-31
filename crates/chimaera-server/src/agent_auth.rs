//! Sign in to an agent CLI from the app. Two halves, one flow for every
//! runtime: a bounded **status probe** (each CLI's own status command, cached
//! on the agent catalog), and a bounded, cancellable **sign-in operation**
//! that runs the CLI's own headless login under the daemon (the URL and
//! device code it prints are captured for the UI, a pasted code is fed back
//! on stdin; a CLI that would open a browser itself is told not to, or gets a
//! no-op `open` on its PATH). Chimaera never touches credentials: the CLI owns the login and its
//! store, and success is only ever what the CLI's status command reports.
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    extract::{Path as AxPath, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::{
    agents::AgentKind,
    lock,
    operation::{self, strip_controls, CancelRefused, Exit, Phase, Progress as _, Run, Stdin},
    AppState,
};

/// A browser login that nobody finishes is abandoned, like the connector
/// sign-ins.
const DEADLINE: Duration = Duration::from_secs(10 * 60);
/// A status command that takes longer than this is unknown, not a verdict
/// (node-backed CLIs boot in ~1 s; `agy models` asks the network).
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a probed verdict is served from the cache. A login can expire or
/// be revoked outside chimaera, so the launcher's next open re-asks after
/// this; a sign-in, a chat startup failure or `?check=true` re-ask at once.
const STATUS_TTL: Duration = Duration::from_secs(10 * 60);
const URL_LIMIT: usize = 8192;
/// Written on stdout AND stderr by the wrapper right before it execs the
/// CLI's login. Everything the login shell prints first (a host's welcome
/// banner, a profile script, the prelude) can carry links of its own — a
/// cluster's portal, say — so each pipe is read from its own marker on.
const CLI_START: &str = "[chimaera:sign-in-cli-start]";
/// How much of the CLI's own output the card can show (characters, newest).
const PRINTED_LIMIT: usize = 4000;

/// How this agent signs in.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Debug)]
#[serde(rename_all = "snake_case")]
pub(crate) enum How {
    /// The CLI's headless login under the daemon: it prints a URL (and for
    /// device-code flows a code) and waits; the UI opens the URL.
    Browser,
}

/// The per-runtime truth table (docs/features/agents.md, "Sign in").
pub(crate) struct Recipe {
    pub(crate) how: How,
    /// What the login runs, in the user's words (shown in Settings).
    pub(crate) command: &'static str,
    /// The page shows a code the user pastes back (Claude; Antigravity when
    /// its hosted callback doesn't reach the CLI).
    pub(crate) accepts_code: bool,
    /// The CLI prints a one-time code to enter on its page (device flows).
    /// Only these flows have one read out of their output.
    pub(crate) device_code: bool,
    /// Signing in while signed in means something (a switch of account):
    /// true for a CLI whose login replaces the stored one. False for
    /// Antigravity: an older agy's print mode just finds the existing login,
    /// and what `agy login` does over one has not been checked.
    pub(crate) relogin: bool,
}

pub(crate) fn recipe(kind: AgentKind) -> Option<Recipe> {
    Some(match kind {
        AgentKind::Claude => Recipe {
            how: How::Browser,
            command: "claude auth login",
            accepts_code: true,
            device_code: false,
            relogin: true,
        },
        AgentKind::Codex => Recipe {
            how: How::Browser,
            command: "codex login --device-auth",
            accepts_code: false,
            device_code: true,
            relogin: true,
        },
        AgentKind::Grok => Recipe {
            how: How::Browser,
            command: "grok login --device-auth",
            accepts_code: false,
            device_code: true,
            relogin: true,
        },
        AgentKind::Cursor => Recipe {
            how: How::Browser,
            command: "cursor-agent login",
            accepts_code: false,
            device_code: false,
            relogin: true,
        },
        // Prints the OAuth URL and reads the authorization code its page
        // shows. An agy without the command signs in through print mode
        // (`login_launch`).
        AgentKind::Antigravity => Recipe {
            how: How::Browser,
            command: "agy login",
            accepts_code: true,
            device_code: false,
            relogin: false,
        },
        AgentKind::Gemini => return None,
    })
}

/// The headless login's argv tail and environment. Browser opening is the
/// app's job (its Open button works on a remote host too), so every CLI that
/// would open one itself is told not to: claude honors `BROWSER`, Cursor
/// `NO_OPEN_BROWSER`, and the device-code flows never open one.
struct Headless {
    args: &'static [&'static str],
    env: &'static [(&'static str, &'static str)],
    /// The CLI opens a browser itself and has no switch not to (Antigravity's
    /// print mode ignores `BROWSER` and `NO_BROWSER`): a no-op `open` /
    /// `xdg-open` goes first on its PATH, so only the app opens the page.
    no_browser: bool,
    /// A pasted code goes in through a pseudo-terminal, not a pipe.
    terminal: bool,
}

/// The first agy with `agy login` (its changelog; probed on 1.5.30, 1.6.1 and
/// 1.6.6).
const AGY_LOGIN_MIN: &str = "1.5.28";

/// Whether this agy is known to have no `agy login`; an unknown version is
/// taken to have it.
fn agy_lacks_login(version: Option<&str>) -> bool {
    crate::agent_updates::update_available(version, AGY_LOGIN_MIN)
}

/// What the login of the copy last detected runs, in the user's words.
fn login_command(state: &AppState, kind: AgentKind, recipe: &Recipe) -> &'static str {
    let version = lock(&state.agent_bins)
        .get(&kind)
        .and_then(|found| found.version.clone());
    if kind == AgentKind::Antigravity && agy_lacks_login(version.as_deref()) {
        return "agy -p /skills";
    }
    recipe.command
}

/// `version`: the CLI's `--version` line, when detection read one.
fn login_launch(kind: AgentKind, version: Option<&str>) -> Option<Headless> {
    Some(match kind {
        AgentKind::Claude => Headless {
            args: &["auth", "login"],
            env: &[("BROWSER", "true")],
            no_browser: false,
            terminal: false,
        },
        AgentKind::Codex | AgentKind::Grok => Headless {
            args: &["login", "--device-auth"],
            env: &[],
            no_browser: false,
            terminal: false,
        },
        AgentKind::Cursor => Headless {
            args: &["login"],
            env: &[("NO_OPEN_BROWSER", "1")],
            no_browser: false,
            terminal: false,
        },
        // An older agy has no login command, but its print mode signs in: a
        // native zero-turn command (`/skills`) prints the OAuth URL and waits
        // 60 s for a pasted code (probed 1.5.12), through a terminal only: a
        // piped stdin makes it abandon the login at once. A newer agy's print
        // mode refuses instead ("Run 'agy login'", 1.6.6), so only a version
        // known to be older takes this path.
        AgentKind::Antigravity if agy_lacks_login(version) => Headless {
            args: &[
                "-p",
                "/skills",
                "--output-format",
                "json",
                "--print-timeout",
                "15s",
            ],
            env: &[],
            no_browser: true,
            terminal: true,
        },
        // It reads the code from a pipe as well; the terminal keeps the
        // transport the older login needs, so agy has one.
        AgentKind::Antigravity => Headless {
            args: &["login", "--no-browser"],
            env: &[],
            no_browser: false,
            terminal: true,
        },
        AgentKind::Gemini => return None,
    })
}

// ---------------------------------------------------------------- status --

#[derive(Clone)]
struct Status {
    signed_in: Option<bool>,
    checked_at: Instant,
    /// The executable the verdict is about: a changed install re-probes.
    bin: PathBuf,
}

#[derive(Default)]
pub(crate) struct AuthState {
    status: Mutex<HashMap<AgentKind, Status>>,
    /// One probe per agent at a time; later callers wait and read the cache.
    probing: Mutex<HashMap<AgentKind, Arc<tokio::sync::Mutex<()>>>>,
    /// Each agent's sign-in in progress and its last result.
    operations: operation::Operations<Progress>,
}

fn probe_lock(state: &AppState, kind: AgentKind) -> Arc<tokio::sync::Mutex<()>> {
    lock(&state.agent_auth.probing)
        .entry(kind)
        .or_default()
        .clone()
}

/// The status command's verdict from its exit and output, per CLI.
fn parse_probe(kind: AgentKind, success: bool, stdout: &str, stderr: &str) -> Option<bool> {
    let text = strip_controls(&format!("{stdout}\n{stderr}"));
    let lower = text.to_ascii_lowercase();
    match kind {
        // `claude auth status --json` → {"loggedIn": bool, …}
        AgentKind::Claude => serde_json::from_str::<serde_json::Value>(stdout.trim())
            .ok()
            .and_then(|v| v.get("loggedIn")?.as_bool()),
        // `codex login status` → "Logged in using ChatGPT" (0) / "Not logged in" (1)
        AgentKind::Codex => {
            if lower.contains("not logged in") {
                Some(false)
            } else if success && lower.contains("logged in") {
                Some(true)
            } else {
                None
            }
        }
        // `cursor-agent status --format json` → {"isAuthenticated": bool, …}
        AgentKind::Cursor => serde_json::from_str::<serde_json::Value>(stdout.trim())
            .ok()
            .and_then(|v| v.get("isAuthenticated")?.as_bool()),
        // `grok models` → "You are logged in with grok.com." / "You are not authenticated."
        AgentKind::Grok => {
            if lower.contains("not authenticated") {
                Some(false)
            } else if lower.contains("logged in") {
                Some(true)
            } else {
                None
            }
        }
        // `agy models` lists the account's models; without a login it can't.
        // A failure that says nothing about signing in (offline) is unknown,
        // never "signed out".
        AgentKind::Antigravity => {
            if success && text.lines().any(|l| l.contains('\t')) {
                Some(true)
            } else if !success
                && (lower.contains("please sign in") || lower.contains("not logged in"))
            {
                // Its own signed-out words only: an offline or quota failure
                // is unknown, never "signed out".
                Some(false)
            } else {
                None
            }
        }
        AgentKind::Gemini => None,
    }
}

/// The CLI's part of one of its pipes, read whole: what follows
/// [`CLI_START`]. No marker means the CLI never ran (the login shell failed
/// first), which answers nothing.
fn cli_part(text: &str) -> &str {
    if cfg!(windows) {
        return text;
    }
    text.find(CLI_START)
        .map_or("", |at| &text[at + CLI_START.len()..])
}

fn probe_argv(kind: AgentKind) -> Option<&'static [&'static str]> {
    Some(match kind {
        AgentKind::Claude => &["auth", "status", "--json"],
        AgentKind::Codex => &["login", "status"],
        AgentKind::Cursor => &["status", "--format", "json"],
        AgentKind::Grok | AgentKind::Antigravity => &["models"],
        AgentKind::Gemini => return None,
    })
}

/// Ask the CLI itself whether it is signed in, the way a chat would run
/// it: through the user's login shell with the host prelude (`CODEX_HOME`,
/// `CLAUDE_CONFIG_DIR`, a proxy, an nvm node or a module load all come from
/// there), in its own process group, output capped. `None` = unknown (no
/// status command, no answer in time, or an unreadable one).
async fn run_probe(state: &Arc<AppState>, kind: AgentKind, bin: &Path) -> Option<bool> {
    let argv = probe_argv(kind)?;
    let prelude = crate::agent_probe::ProbePrelude::write(state, None).await;
    // Behind the same marker as the login: a banner's words ("logged in",
    // a stray `{`) must never be the verdict.
    let mut command = vec![bin.to_string_lossy().into_owned()];
    command.extend(argv.iter().map(|a| a.to_string()));
    let argv = crate::launcher::wrap_login_shell(&crate::launcher::login_shell(), marked(command));
    let mut cmd = crate::agent_probe::base_command(&argv, None, Some(&prelude));
    crate::agent_probe::own_tree(&mut cmd);
    let mut child = cmd.spawn().ok()?;
    // Dropping it never kills: only the deadline below does, while the
    // leader is unreaped.
    let tree = chimaera_core::proc::TreePolicy::default()
        .take(child.id()?)
        .ok()?;
    let stdout = child.stdout.take()?;
    let stderr = child.stderr.take()?;
    let work = async {
        let (out, err) = tokio::join!(read_capped(stdout), read_capped(stderr));
        let status = child.wait().await.ok()?;
        Some((status.success(), out, err))
    };
    match tokio::time::timeout(PROBE_TIMEOUT, work).await {
        Ok(Some((success, out, err))) => parse_probe(kind, success, cli_part(&out), cli_part(&err)),
        Ok(None) => None,
        Err(_) => {
            // The leader is unreaped: the group id is still its own.
            tree.kill();
            let _ = child.wait().await;
            None
        }
    }
}

/// Read a pipe to its end, keeping the first `OUTPUT_LIMIT` bytes and
/// draining the rest so the child never blocks on a full pipe.
async fn read_capped(mut pipe: impl AsyncRead + Unpin) -> String {
    let mut kept = Vec::new();
    let mut buf = [0; 4096];
    while let Ok(n) = pipe.read(&mut buf).await {
        if n == 0 {
            break;
        }
        if kept.len() < operation::OUTPUT_LIMIT {
            let room = operation::OUTPUT_LIMIT - kept.len();
            kept.extend_from_slice(&buf[..n.min(room)]);
        }
    }
    String::from_utf8_lossy(&kept).into_owned()
}

fn cached(state: &AppState, kind: AgentKind, bin: &Path) -> Option<Option<bool>> {
    lock(&state.agent_auth.status)
        .get(&kind)
        .filter(|s| s.bin == bin && s.checked_at.elapsed() < STATUS_TTL)
        .map(|s| s.signed_in)
}

/// The verdict for `bin`, answered at once: the cached one while it lives;
/// without one, `None` now and a probe in the background (the catalog
/// refetches on the change bus), so a launcher paint never waits on five
/// CLIs. Only an explicit ask (`fresh`: Settings' Check, `?check=true`, a
/// sign-in's end, a chat's startup failure) probes inline. One probe per
/// agent at a time either way.
pub(crate) async fn status(
    state: &Arc<AppState>,
    kind: AgentKind,
    bin: &Path,
    fresh: bool,
) -> Option<bool> {
    recipe(kind)?;
    if !fresh {
        if let Some(verdict) = cached(state, kind, bin) {
            return verdict;
        }
        let probing = probe_lock(state, kind);
        if let Ok(guard) = probing.clone().try_lock_owned() {
            let state = state.clone();
            let bin = bin.to_path_buf();
            tokio::spawn(async move {
                let _guard = guard;
                probe_and_store(&state, kind, &bin).await;
                state.changes.notify_waiters();
            });
        }
        return None;
    }
    let probing = probe_lock(state, kind);
    let _guard = probing.lock().await;
    // A waiter behind a fresh probe reads what it found.
    if lock(&state.agent_auth.status)
        .get(&kind)
        .is_some_and(|s| s.bin == bin && s.checked_at.elapsed() < Duration::from_secs(2))
    {
        if let Some(verdict) = cached(state, kind, bin) {
            return verdict;
        }
    }
    probe_and_store(state, kind, bin).await
}

async fn probe_and_store(state: &Arc<AppState>, kind: AgentKind, bin: &Path) -> Option<bool> {
    let signed_in = run_probe(state, kind, bin).await;
    lock(&state.agent_auth.status).insert(
        kind,
        Status {
            signed_in,
            checked_at: Instant::now(),
            bin: bin.to_path_buf(),
        },
    );
    signed_in
}

/// A verdict as if just probed — tests plant what a CLI would have said.
#[cfg(test)]
pub(crate) fn preset_verdict(
    state: &AppState,
    kind: AgentKind,
    bin: &Path,
    signed_in: Option<bool>,
) {
    lock(&state.agent_auth.status).insert(
        kind,
        Status {
            signed_in,
            checked_at: Instant::now(),
            bin: bin.to_path_buf(),
        },
    );
}

/// The cached verdict, never a probe (a spawn must not wait on one).
pub(crate) fn cached_verdict(state: &AppState, kind: AgentKind) -> Option<bool> {
    lock(&state.agent_auth.status)
        .get(&kind)
        .filter(|s| s.checked_at.elapsed() < STATUS_TTL)
        .and_then(|s| s.signed_in)
}

/// Whether a sign-in for `kind` is running (an install must not run beside it).
pub(crate) fn running(state: &AppState, kind: AgentKind) -> bool {
    snapshot(state, kind).is_some_and(|p| p.running())
}

/// Whether any sign-in is running: a person is mid-way through it in a
/// browser, and replacing the daemon would end it (the update probe).
pub(crate) fn blocks_update(state: &AppState) -> bool {
    state.agent_auth.operations.any_running()
}

/// A chat failed to start: re-ask this agent's status so the launcher row
/// and Settings card say "not signed in" when that is why. Bounded by the
/// probe timeout; the catalog refreshes on the change bus.
pub(crate) fn recheck(state: Arc<AppState>, kind: AgentKind) {
    tokio::spawn(async move {
        let detection = crate::launcher::detect(&state, kind, false).await;
        if let Ok(bin) = detection.path {
            status(&state, kind, &bin, true).await;
            state.changes.notify_waiters();
        }
    });
}

/// The catalog row's additive `sign_in` descriptor.
pub(crate) fn descriptor(state: &AppState, kind: AgentKind) -> Option<serde_json::Value> {
    let recipe = recipe(kind)?;
    Some(json!({
        "how": recipe.how,
        "command": login_command(state, kind, &recipe),
        "accepts_code": recipe.accepts_code,
        "relogin": recipe.relogin,
        "operation": summary(state, kind),
    }))
}

// ------------------------------------------------------------- operation --

/// The wire record of `GET /agents/{id}/sign-in` (`operation`) and every
/// POST/DELETE answer; the catalog row carries its `summary`.
#[derive(Clone, Serialize)]
pub(crate) struct Progress {
    id: String,
    how: How,
    phase: Phase,
    /// The workspace it was asked from; null when asked with none open.
    workspace_id: Option<String>,
    started_at: u64,
    /// The page to sign in on, once the CLI printed it.
    url: Option<String>,
    /// A device code to confirm on that page (Codex, Grok).
    code: Option<String>,
    /// The page will show a code to paste back (Claude).
    accepts_code: bool,
    message: String,
    /// What the CLI itself printed, both pipes in the order read, plain
    /// text, the newest [`PRINTED_LIMIT`] characters. The card shows it, so
    /// a CLI whose page this table doesn't recognize is never a dead end.
    /// Gone with the operation's end, like the page and the code.
    printed: String,
    /// Private: the login's stdout and stderr, each split at its marker.
    #[serde(skip)]
    pipes: [Pipe; 2],
    /// Private: the CLI's part of both pipes in the order read (`printed`
    /// is its plain tail).
    #[serde(skip)]
    cli: Vec<u8>,
    #[serde(skip)]
    kind: AgentKind,
}

/// One of the login's pipes. A pipe is ordered, so it splits cleanly at its
/// own [`CLI_START`]; across the two pipes nothing is ordered, which is why
/// each is split on its own.
#[derive(Clone)]
struct Pipe {
    /// Before the marker: the login shell's words — never searched for a
    /// page; kept to explain a failure before the CLI ran.
    shell: Vec<u8>,
    /// After the marker: the CLI's words, the only text a page or code is
    /// read from. `None` until the marker arrives.
    cli: Option<Vec<u8>>,
}
impl Default for Pipe {
    /// Windows runs the CLI with no shell in front of it ([`marked`]), so its
    /// pipes are the CLI's from the first byte.
    fn default() -> Self {
        Pipe {
            shell: Vec::new(),
            cli: cfg!(windows).then(Vec::new),
        }
    }
}
impl operation::Progress for Progress {
    fn id(&self) -> &str {
        &self.id
    }
    fn phase(&self) -> Phase {
        self.phase
    }
    fn set_phase(&mut self, phase: Phase) {
        self.phase = phase;
    }
    fn set_message(&mut self, message: &str) {
        self.message = message.into();
    }
    fn on_output(&mut self, stream: operation::Stream, bytes: &[u8]) {
        let pipe = &mut self.pipes[stream as usize];
        let fresh = match &mut pipe.cli {
            Some(cli) => {
                operation::append_bytes_capped(cli, bytes);
                bytes.to_vec()
            }
            None => {
                operation::append_bytes_capped(&mut pipe.shell, bytes);
                let Some(at) = find_bytes(&pipe.shell, CLI_START.as_bytes()) else {
                    return;
                };
                let after = pipe.shell.split_off(at + CLI_START.len());
                // The CLI ran: the shell's words explain nothing now.
                pipe.shell = Vec::new();
                pipe.cli = Some(after.clone());
                after
            }
        };
        operation::append_bytes_capped(&mut self.cli, &fresh);
        // Only the tail reaches the card: strip a window of it, from a line
        // start (a cut mid-character or mid-escape would show as noise).
        let from = self.cli.len().saturating_sub(PRINTED_LIMIT * 4);
        let window = &self.cli[from..];
        let window = match window.iter().position(|&b| b == b'\n') {
            Some(at) if from > 0 => &window[at + 1..],
            _ => window,
        };
        let plain = strip_controls(&String::from_utf8_lossy(window));
        let skip = plain.chars().count().saturating_sub(PRINTED_LIMIT);
        self.printed = plain
            .chars()
            .skip(skip)
            .collect::<String>()
            .trim()
            .to_string();
        self.harvest(stream);
    }
}
impl Progress {
    /// Read the page and code out of what the CLI printed on `stream`. Only
    /// text up to the last whitespace counts: a URL split across pipe reads
    /// must never reach the UI incomplete. The first match is final.
    fn harvest(&mut self, stream: operation::Stream) {
        let wants_code = recipe(self.kind).is_some_and(|r| r.device_code) && self.code.is_none();
        if self.url.is_some() && !wants_code {
            return;
        }
        let Some(cli) = &self.pipes[stream as usize].cli else {
            return;
        };
        let text = strip_controls(&String::from_utf8_lossy(cli));
        let complete = text
            .rfind(char::is_whitespace)
            .map_or("", |end| &text[..end]);
        if self.url.is_none() {
            if let Some(url) = login_url(complete, self.kind) {
                self.url = Some(url);
                self.message = "Finish signing in in your browser.".into();
            }
        }
        if wants_code {
            self.code = device_code(complete);
        }
    }

    /// What a failure is explained with: the CLI's own words once it ran,
    /// else the login shell's (a prelude that failed, a missing command).
    fn failure_text(&self) -> String {
        if self.pipes.iter().any(|p| p.cli.is_some()) {
            return String::from_utf8_lossy(&self.cli).into_owned();
        }
        self.pipes
            .iter()
            .map(|p| String::from_utf8_lossy(&p.shell).into_owned())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

type Operation = operation::Operation<Progress>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    /// Absent or null: asked from Home with no workspace open. The login is
    /// per host (the daemon serving this route); a workspace only lends its
    /// folder and prelude, which then become the home folder and the host
    /// prelude, as for a status probe. One that is named must still exist.
    #[serde(default)]
    workspace_id: Option<String>,
    request_id: String,
    /// The chat this sign-in was asked from (`/login`): relaunched in place
    /// when the login lands, like a chat that waited on it.
    #[serde(default)]
    session_id: Option<String>,
    /// Accepted for compatibility; the headless flows have no theme.
    #[serde(default)]
    #[allow(dead_code)]
    theme: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct StatusQuery {
    #[serde(default)]
    check: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Code {
    code: String,
}

fn no_store(mut response: Response) -> Response {
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}
fn snapshot(state: &AppState, kind: AgentKind) -> Option<Progress> {
    state.agent_auth.operations.snapshot(kind)
}
pub(crate) fn summary(state: &AppState, kind: AgentKind) -> Option<serde_json::Value> {
    state.agent_auth.operations.summary(kind)
}

/// GET /api/v1/agents/{id}/sign-in[?check=true] — the status and the
/// current operation. `check` asks the CLI again.
pub(crate) async fn get(
    State(state): State<Arc<AppState>>,
    AxPath(id): AxPath<String>,
    Query(query): Query<StatusQuery>,
) -> Response {
    let Some(kind) = operation::kind(&id) else {
        return operation::error(StatusCode::NOT_FOUND, "Unknown agent.");
    };
    let Some(recipe) = recipe(kind) else {
        return operation::error(StatusCode::NOT_FOUND, "This agent has no sign-in.");
    };
    let detection = crate::launcher::detect(&state, kind, false).await;
    let signed_in = match &detection.path {
        Ok(bin) => status(&state, kind, bin, query.check).await,
        Err(_) => None,
    };
    no_store(
        Json(json!({
            "installed": detection.path.is_ok(),
            "signed_in": signed_in,
            "how": recipe.how,
            "command": login_command(&state, kind, &recipe),
            "accepts_code": recipe.accepts_code,
            "relogin": recipe.relogin,
            "operation": snapshot(&state, kind),
        }))
        .into_response(),
    )
}

/// POST /api/v1/agents/{id}/sign-in — start (or join) this agent's sign-in.
pub(crate) async fn start(
    State(state): State<Arc<AppState>>,
    AxPath(id): AxPath<String>,
    Json(body): Json<Request>,
) -> Response {
    let Some(kind) = operation::kind(&id) else {
        return operation::error(StatusCode::NOT_FOUND, "Unknown agent.");
    };
    let Some(recipe) = recipe(kind) else {
        return operation::error(StatusCode::NOT_FOUND, "This agent has no sign-in.");
    };
    if !operation::valid_request_id(&body.request_id) {
        return operation::error(StatusCode::BAD_REQUEST, "Invalid sign-in request ID.");
    }
    // A repeated POST after a lost response observes the same operation; a
    // second window joins the running one instead of starting a competitor.
    if let Some(p) = state.agent_auth.operations.joinable(kind, &body.request_id) {
        // A chat that joins a login still under way waits on it like the
        // chat that started it. A finished one has nothing left to wait on.
        if p.running() {
            mark_waiting(&state, kind, body.session_id.as_deref());
        }
        return no_store(Json(p).into_response());
    }
    let cwd = match &body.workspace_id {
        Some(id) => match lock(&state.workspaces).get(id) {
            Some(workspace) => workspace.root.clone(),
            None => {
                return operation::error(
                    StatusCode::NOT_FOUND,
                    "That workspace is no longer open on this host.",
                )
            }
        },
        None => match chimaera_core::paths::home_dir() {
            Some(home) => home,
            None => return operation::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Couldn't find your home folder on this host. Sign in from a workspace instead.",
            ),
        },
    };
    // Never beside a person's install or update of the same agent: the
    // executable may be swapped under the login. A background update stops
    // for the sign-in instead, once it is registered (`start_operation`).
    if crate::agent_setup::blocks_sign_in(&state, kind) {
        return operation::error(
            StatusCode::CONFLICT,
            "Finish installing or updating this agent first.",
        );
    }
    mark_waiting(&state, kind, body.session_id.as_deref());
    let detection = crate::launcher::detect(&state, kind, false).await;
    let bin = match detection.path {
        Ok(bin) => bin,
        Err(_) => {
            return operation::error(
                StatusCode::CONFLICT,
                &format!("{} is not installed on this host.", kind.product_name()),
            )
        }
    };
    let launch = {
        let headless = login_launch(kind, detection.version.as_deref())
            .expect("a browser recipe has a launch");
        let mut argv = vec![bin.to_string_lossy().into_owned()];
        argv.extend(headless.args.iter().map(|a| a.to_string()));
        Launch::Browser {
            argv,
            env: headless
                .env
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .chain(crate::runtimes::managed_agent_env(kind, detection.managed))
                .collect(),
            stdin: recipe.accepts_code,
            terminal: headless.terminal,
            cwd,
            no_browser: headless.no_browser,
        }
    };
    no_store(start_operation(state, kind, body, launch).await)
}

/// The chat a sign-in was asked from (`/login`) waits on it: the login that
/// lands relaunches it in place (`chat::relaunch_after_sign_in`).
fn mark_waiting(state: &AppState, kind: AgentKind, session: Option<&str>) {
    let Some(session) = session else { return };
    if let Some(record) = lock(&state.agents).get_mut(session) {
        if record.kind == kind {
            record.signed_out_at_start = true;
        }
    }
}

/// What a sign-in runs (one shape today; tests script it).
pub(crate) enum Launch {
    Browser {
        argv: Vec<String>,
        env: Vec<(String, String)>,
        /// Keep stdin open for a pasted code.
        stdin: bool,
        /// ...as a pseudo-terminal rather than a pipe.
        terminal: bool,
        cwd: PathBuf,
        /// Put a no-op `open` / `xdg-open` first on the login's PATH.
        no_browser: bool,
    },
}

async fn start_operation(
    state: Arc<AppState>,
    kind: AgentKind,
    body: Request,
    launch: Launch,
) -> Response {
    let recipe = recipe(kind).expect("checked by the caller");
    let progress = Progress {
        id: body.request_id,
        how: recipe.how,
        phase: Phase::Running,
        workspace_id: body.workspace_id,
        started_at: crate::timeline::now_ms(),
        url: None,
        code: None,
        accepts_code: recipe.accepts_code,
        message: "Starting the sign-in…".into(),
        printed: String::new(),
        pipes: Default::default(),
        cli: Vec::new(),
        kind,
    };
    // Decided under the lock: two first clicks must not both start.
    let operation = match state.agent_auth.operations.start(kind, progress.clone()) {
        Ok(operation) => operation,
        Err(existing) => return Json(existing).into_response(),
    };
    crate::agent_setup::yield_to_sign_in(&state, kind);
    tokio::spawn(async move {
        let (phase, message) = run_login(&state, &operation, kind, launch).await;
        finish(&operation, phase, &message);
        // The verdict the flow ended on is the one the catalog serves.
        state.changes.notify_waiters();
        // The chats that waited on this login start again, in place.
        if phase == Phase::Succeeded {
            crate::chat::relaunch_after_sign_in(state.clone(), kind).await;
        }
    });
    Json(progress).into_response()
}

/// DELETE /api/v1/agents/{id}/sign-in/{operation} — stop this sign-in.
pub(crate) async fn cancel(
    State(state): State<Arc<AppState>>,
    AxPath((id, operation)): AxPath<(String, String)>,
) -> Response {
    let Some(kind) = operation::kind(&id) else {
        return operation::error(StatusCode::NOT_FOUND, "Unknown agent.");
    };
    match state
        .agent_auth
        .operations
        .cancel(kind, &operation, "Stopping the sign-in…")
    {
        Ok(p) => no_store(Json(p).into_response()),
        Err(CancelRefused::Gone) => operation::error(
            StatusCode::NOT_FOUND,
            "This sign-in is no longer available.",
        ),
        // An old card must never cancel a newer attempt.
        Err(CancelRefused::Newer) => operation::error(
            StatusCode::CONFLICT,
            "A newer sign-in has started. Refresh its status.",
        ),
    }
}

/// POST /api/v1/agents/{id}/sign-in/{operation}/code — the code the sign-in
/// page showed, for a login that reads one (Claude).
pub(crate) async fn code(
    State(state): State<Arc<AppState>>,
    AxPath((id, operation)): AxPath<(String, String)>,
    Json(body): Json<Code>,
) -> Response {
    let Some(kind) = operation::kind(&id) else {
        return operation::error(StatusCode::NOT_FOUND, "Unknown agent.");
    };
    let Some(op) = state.agent_auth.operations.get(kind) else {
        return operation::error(
            StatusCode::NOT_FOUND,
            "This sign-in is no longer available.",
        );
    };
    let code = body.code.trim();
    if code.is_empty()
        || code.len() > 512
        || code.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return operation::error(
            StatusCode::BAD_REQUEST,
            "Paste the code exactly as the page shows it.",
        );
    }
    {
        let p = op.snapshot();
        if p.id != operation {
            return operation::error(
                StatusCode::CONFLICT,
                "A newer sign-in has started. Refresh its status.",
            );
        }
        if !p.accepts_code || !p.running() {
            return operation::error(
                StatusCode::CONFLICT,
                "This sign-in isn't waiting for a code.",
            );
        }
    }
    if op.send_line(code.to_string()).is_err() {
        return operation::error(StatusCode::CONFLICT, "A code is already being checked.");
    }
    op.set_message("Checking the code…");
    no_store(Json(op.snapshot()).into_response())
}

// --------------------------------------------------------------- running --

async fn run_login(
    state: &Arc<AppState>,
    op: &Arc<Operation>,
    kind: AgentKind,
    launch: Launch,
) -> (Phase, String) {
    let Launch::Browser {
        argv,
        env: extra_env,
        stdin,
        terminal,
        cwd,
        no_browser,
    } = launch;
    // The way a chat runs the CLI: the user's login shell, the host and
    // workspace prelude, the session env — so the login writes to the store
    // the chats read. No workspace: the host prelude alone.
    let (id, workspace) = op.read(|p| (p.id.clone(), p.workspace_id.clone()));
    let prelude = crate::agent_probe::ProbePrelude::write(state, workspace.as_deref()).await;
    let mut env = crate::api::session_env(state, &id, "dark", prelude.path());
    if no_browser {
        match no_browser_env(env, state.runtime_dir()).await {
            Ok(quiet) => env = quiet,
            Err(err) => {
                return (
                    Phase::Failed,
                    format!("Couldn't prepare the sign-in: {err}"),
                )
            }
        }
    }
    crate::shell_env::overlay(&mut env).await;
    prelude.overlay(&mut env);
    let remove = crate::api::spawn_env_remove(&env);
    let argv = crate::launcher::wrap_login_shell(&crate::launcher::login_shell(), marked(argv));
    let mut command = operation::command(&argv, &cwd, env, remove);
    command.envs(extra_env);
    op.set_message("Waiting for the sign-in page…");
    let exit = op
        .run(Run {
            command,
            stdin: if stdin && terminal {
                Stdin::Terminal {
                    closed: "The sign-in stopped accepting input.",
                }
            } else if stdin {
                // Claude's prompt reads a line.
                Stdin::Lines {
                    closed: "The sign-in stopped accepting input.",
                }
            } else {
                Stdin::Closed
            },
            deadline: DEADLINE,
            // The verdict is the exit status plus the status command, never
            // pipe EOF — a helper the login left behind holding stdout must
            // not turn a success into a ten-minute timeout. Whatever the
            // pipes still hold lands in the output for the failure tail.
            output_grace: Duration::from_millis(300),
        })
        .await;
    match exit {
        Exit::NotStarted | Exit::Cancelled(_) => (Phase::Cancelled, "Sign-in cancelled.".into()),
        Exit::SpawnFailed(err) => (Phase::Failed, format!("Couldn't start the sign-in: {err}")),
        Exit::Exited(Some(0)) => verify(state, op, kind).await,
        Exit::Exited(_) => {
            let tail = failure_tail(&op.snapshot().failure_text());
            (
                Phase::Failed,
                if tail.is_empty() {
                    "The sign-in didn't complete. Try again.".to_string()
                } else {
                    format!("The sign-in didn't complete. {tail}")
                },
            )
        }
        Exit::TimedOut(_) => (
            Phase::Failed,
            "The sign-in wasn't finished within ten minutes. Try again.".into(),
        ),
    }
}

/// `argv` behind a `/bin/sh` that writes [`CLI_START`] on stdout and on
/// stderr, then execs it: each pipe splits into the login shell's part and
/// the CLI's. The marker is printed in two halves so it never appears whole
/// in an argv a tracing shell (`set -x`) echoes ahead of the real one.
#[cfg(unix)]
fn marked(argv: Vec<String>) -> Vec<String> {
    let (head, tail) = CLI_START.split_at(CLI_START.len() / 2);
    let mut cmd = vec![
        "/bin/sh".to_string(),
        "-c".to_string(),
        format!(
            "printf '\\n%s%s\\n' '{head}' '{tail}'; printf '\\n%s%s\\n' '{head}' '{tail}' >&2; exec \"$@\""
        ),
        "sh".to_string(),
    ];
    cmd.extend(argv);
    cmd
}

/// Windows runs the CLI without a login shell around it, so everything on
/// its pipes is the CLI's own: no marker to print or to look for.
#[cfg(windows)]
fn marked(argv: Vec<String>) -> Vec<String> {
    argv
}

/// `env` for a login that would open a browser itself (the app opens the
/// page). Unix: a folder whose `open` and `xdg-open` do nothing goes first
/// on PATH. Windows opens a browser through the shell, not a program on
/// PATH, so the most that can be done is `BROWSER` naming a no-op script:
/// a CLI that honors it stays quiet, one that doesn't opens the system
/// browser as well.
async fn no_browser_env(
    env: Vec<(String, String)>,
    runtime: PathBuf,
) -> std::io::Result<Vec<(String, String)>> {
    let dir = no_browser_dir(runtime).await?;
    #[cfg(unix)]
    {
        Ok(with_path_prefix(env, &dir))
    }
    #[cfg(windows)]
    {
        let mut env = env;
        env.retain(|(k, _)| !k.eq_ignore_ascii_case("BROWSER"));
        env.push((
            "BROWSER".into(),
            dir.join("no-browser.cmd").display().to_string(),
        ));
        Ok(env)
    }
}

/// The folder of [`no_browser_env`]'s do-nothing programs. Under the runtime
/// dir; rewritten when missing.
async fn no_browser_dir(runtime: PathBuf) -> std::io::Result<PathBuf> {
    let dir = runtime.join("no-browser");
    tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        for name in ["open", "xdg-open"] {
            use std::os::unix::fs::PermissionsExt;
            let path = dir.join(name);
            if !path.exists() {
                std::fs::write(&path, "#!/bin/sh\nexit 0\n")?;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
            }
        }
        #[cfg(windows)]
        {
            let path = dir.join("no-browser.cmd");
            if !path.exists() {
                std::fs::write(&path, "@exit /b 0\r\n")?;
            }
        }
        Ok(dir)
    })
    .await
    .map_err(|_| std::io::Error::other("the no-browser folder could not be prepared"))?
}

/// `PATH`'s separator, for a prefix put before a whole PATH value as is.
#[cfg(any(unix, test))]
const PATH_SEPARATOR: char = if cfg!(windows) { ';' } else { ':' };

/// `dir` first on the environment's PATH (the session PATH, else the
/// daemon's).
#[cfg(any(unix, test))]
fn with_path_prefix(mut env: Vec<(String, String)>, dir: &Path) -> Vec<(String, String)> {
    let prefix = dir.display().to_string();
    if let Some(entry) = env.iter_mut().find(|(k, _)| k == "PATH") {
        entry.1 = format!("{prefix}{PATH_SEPARATOR}{}", entry.1);
    } else {
        let inherited = std::env::var("PATH").unwrap_or_default();
        env.push((
            "PATH".into(),
            format!("{prefix}{PATH_SEPARATOR}{inherited}"),
        ));
    }
    env
}

/// The login exited cleanly: only the CLI's own status command says whether
/// that was a sign-in.
async fn verify(state: &Arc<AppState>, op: &Operation, kind: AgentKind) -> (Phase, String) {
    op.set_message("Checking the sign-in…");
    let bin = match crate::launcher::detect(state, kind, false).await.path {
        Ok(bin) => bin,
        Err(why) => return (Phase::Failed, why),
    };
    match status(state, kind, &bin, true).await {
        Some(true) => (Phase::Succeeded, "Signed in.".into()),
        Some(false) => (
            Phase::Failed,
            format!(
                "{} still reports no sign-in. Try again.",
                kind.product_name()
            ),
        ),
        None => (
            Phase::Failed,
            format!(
                "{} didn't confirm the sign-in. Check it in a terminal, then start the chat again.",
                kind.product_name()
            ),
        ),
    }
}

fn finish(op: &Operation, phase: Phase, message: &str) {
    op.update(|p| {
        p.phase = phase;
        p.message = message.into();
        if !p.running() {
            // A finished page is stale; a code is single-use (and the CLI's
            // output carries both).
            p.url = None;
            p.code = None;
            p.printed = String::new();
        }
    });
}

// ------------------------------------------------------------------ text --

fn safe_url(url: &str) -> bool {
    if url.len() > URL_LIMIT || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let Ok(uri) = url.parse::<axum::http::Uri>() else {
        return false;
    };
    uri.scheme_str() == Some("https") && uri.authority().is_some_and(|a| !a.as_str().contains('@'))
}

/// Every https URL in `text`, in order.
fn urls(text: &str) -> Vec<String> {
    text.match_indices("https://")
        .filter_map(|(start, _)| {
            let rest = &text[start..];
            let end = rest
                .find(|c: char| {
                    c.is_whitespace() || c.is_control() || matches!(c, '"' | '\'' | '<' | '>')
                })
                .unwrap_or(rest.len());
            let url = rest[..end].trim_end_matches(['.', ',', ')', ']']);
            safe_url(url).then(|| url.to_string())
        })
        .collect()
}

/// The hosts each CLI's sign-in page lives on (probed 2026-10-14).
fn login_hosts(kind: AgentKind) -> &'static [&'static str] {
    match kind {
        AgentKind::Claude => &["claude.com", "claude.ai", "anthropic.com"],
        AgentKind::Codex => &["auth.openai.com", "openai.com"],
        AgentKind::Grok => &["accounts.x.ai", "x.ai", "grok.com"],
        AgentKind::Cursor => &["cursor.com", "cursor.sh"],
        AgentKind::Antigravity => &["accounts.google.com", "google.com"],
        AgentKind::Gemini => &[],
    }
}

/// Whether `url` is on one of `kind`'s login hosts (or a subdomain).
fn on_login_host(url: &str, kind: AgentKind) -> bool {
    url.parse::<axum::http::Uri>()
        .ok()
        .and_then(|u| u.host().map(str::to_ascii_lowercase))
        .is_some_and(|host| {
            login_hosts(kind)
                .iter()
                .any(|h| host == *h || host.ends_with(&format!(".{h}")))
        })
}

/// The sign-in page in `text`: the first URL on this agent's login hosts.
/// Never a guess — an update notice, a docs link or a moved login host is
/// not the page; the card shows the CLI's own output instead.
pub(crate) fn login_url(text: &str, kind: AgentKind) -> Option<String> {
    urls(text).into_iter().find(|url| on_login_host(url, kind))
}

/// The first https URL in `text` (tests of the URL grammar).
#[cfg(test)]
pub(crate) fn first_url(text: &str) -> Option<String> {
    text.match_indices("https://").find_map(|(start, _)| {
        let rest = &text[start..];
        let end = rest
            .find(|c: char| {
                c.is_whitespace() || c.is_control() || matches!(c, '"' | '\'' | '<' | '>')
            })
            .unwrap_or(rest.len());
        let url = rest[..end].trim_end_matches(['.', ',', ')', ']']);
        safe_url(url).then(|| url.to_string())
    })
}

/// A device code on a line of its own: `XLVC-SL7SV` (Codex), `58DZ-24CY`
/// (Grok). Groups of uppercase letters and digits joined by one dash.
pub(crate) fn device_code(text: &str) -> Option<String> {
    text.lines().map(str::trim).find_map(|line| {
        let (a, b) = line.split_once('-')?;
        let group = |s: &str| {
            (4..=8).contains(&s.len())
                && s.chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        };
        (group(a) && group(b)).then(|| line.to_string())
    })
}

/// The last line or two of a failed login, plain, for the card's message.
fn failure_tail(output: &str) -> String {
    let text = strip_controls(output);
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let tail = lines
        .iter()
        .rev()
        .take(2)
        .rev()
        .copied()
        .collect::<Vec<_>>()
        .join(" ");
    let whole = tail.chars().count();
    let mut tail: String = tail.chars().take(300).collect();
    if whole > 300 {
        tail.push('…');
    }
    tail
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_is_the_first_link_on_the_agent_s_own_login_hosts_and_nothing_else() {
        let out = "A new version is available: https://github.com/vendor/cli/releases\nOpen this link: https://auth.openai.com/codex/device\nlater https://auth.openai.com/other\n";
        assert_eq!(
            login_url(out, AgentKind::Codex).as_deref(),
            Some("https://auth.openai.com/codex/device")
        );
        // A docs link, an unknown host, a lookalike: never the page.
        for out in [
            "see https://docs.example.test/help\nthen https://login.example.test/start\n",
            "https://cursor.com.evil.test/login https://evilcursor.com/login",
            "https://user@cursor.com/login http://cursor.com/login",
        ] {
            assert_eq!(login_url(out, AgentKind::Cursor), None, "{out}");
        }
        assert_eq!(
            login_url(
                "go https://www.cursor.com/loginDeepControl?x=1",
                AgentKind::Cursor
            )
            .as_deref(),
            Some("https://www.cursor.com/loginDeepControl?x=1"),
            "a subdomain of a login host is the host"
        );
        assert_eq!(login_url("nothing here", AgentKind::Grok), None);
    }

    fn progress(kind: AgentKind) -> Progress {
        Progress {
            id: "p".into(),
            how: How::Browser,
            phase: Phase::Running,
            workspace_id: Some("w".into()),
            started_at: 0,
            url: None,
            code: None,
            accepts_code: false,
            message: String::new(),
            printed: String::new(),
            pipes: Default::default(),
            cli: Vec::new(),
            kind,
        }
    }

    /// Windows runs the CLI with no shell in front of it: every byte on its
    /// pipes is the CLI's, so the page and code are read from the first line.
    #[cfg(windows)]
    #[test]
    fn windows_reads_the_cli_from_its_first_byte() {
        use operation::{Progress as _, Stream};
        let mut p = progress(AgentKind::Codex);
        p.on_output(
            Stream::Stderr,
            b"1. Open this link\r\n   https://auth.openai.com/codex/device\r\n\r\n2. Enter this code\r\n   WXYZ-12345\r\n",
        );
        assert_eq!(
            p.url.as_deref(),
            Some("https://auth.openai.com/codex/device")
        );
        assert_eq!(p.code.as_deref(), Some("WXYZ-12345"));
        assert_eq!(cli_part("{\"loggedIn\": true}"), "{\"loggedIn\": true}");
    }

    // The login shell's marker exists on Unix only (Windows runs the CLI bare).
    #[cfg(unix)]
    #[test]
    fn each_pipe_is_read_from_its_own_marker_so_the_login_shell_never_supplies_the_page() {
        use operation::{Progress as _, Stream};
        // A remote host's profile prints its portal on both pipes. Stdout's
        // marker (split across reads) and the CLI's page arrive while the
        // shell's stderr line is still in flight: that line, read later,
        // is still the shell's.
        let mut p = progress(AgentKind::Codex);
        p.on_output(
            Stream::Stdout,
            b"Welcome! Docs at https://auth.openai.com.portal.example.test/x \n[chimaera:sign-in-",
        );
        assert_eq!(p.url, None, "nothing before the CLI is a page");
        p.on_output(Stream::Stdout, b"cli-start]\n");
        p.on_output(
            Stream::Stderr,
            b"Your quota: https://portal.example.test/q ABCD-EFGH\n",
        );
        p.on_output(Stream::Stderr, format!("\n{CLI_START}\n").as_bytes());
        p.on_output(
            Stream::Stderr,
            b"1. Open this link\n   https://auth.openai.com/codex/device\n\n2. Enter this code\n   WXYZ-12345\n",
        );
        assert_eq!(
            p.url.as_deref(),
            Some("https://auth.openai.com/codex/device")
        );
        assert_eq!(p.code.as_deref(), Some("WXYZ-12345"));
        assert!(p.printed.starts_with("1. Open this link"), "{}", p.printed);
        assert!(!p.printed.contains("portal"), "{}", p.printed);

        // A shell that failed before the CLI ran: its words explain it.
        let mut p = progress(AgentKind::Claude);
        p.on_output(
            Stream::Stderr,
            b"bash: /bad/prelude: No such file or directory\n",
        );
        assert_eq!(p.url, None);
        assert!(p.printed.is_empty());
        assert!(failure_tail(&p.failure_text()).contains("No such file"));
    }

    // The login shell's marker exists on Unix only (Windows runs the CLI bare).
    #[cfg(unix)]
    #[test]
    fn a_page_the_table_doesn_t_know_is_shown_as_the_cli_s_output_never_guessed() {
        use operation::{Progress as _, Stream};
        let mut p = progress(AgentKind::Cursor);
        p.on_output(
            Stream::Stdout,
            format!(
                "{CLI_START}\nOpen: \x1b[1mhttps://login.cursor-next.example.test/start\x1b[0m\n"
            )
            .as_bytes(),
        );
        assert_eq!(p.url, None);
        assert_eq!(
            p.printed,
            "Open: https://login.cursor-next.example.test/start"
        );
        // A one-time code is read only from a device flow's output.
        let mut p = progress(AgentKind::Claude);
        p.on_output(
            Stream::Stdout,
            format!("{CLI_START}\nBUILD-2026\nvisit https://claude.com/cai/oauth/authorize?code=true \n").as_bytes(),
        );
        assert_eq!(p.code, None);
        assert!(p.url.is_some());
    }

    // The login shell's marker exists on Unix only (Windows runs the CLI bare).
    #[cfg(unix)]
    #[test]
    fn a_status_answer_is_read_from_the_cli_s_part_only() {
        let banner = "Welcome. You are logged in to the cluster.\n{\"motd\": 1}\n";
        let out = format!("{banner}\n{CLI_START}\n{{\"loggedIn\": false}}\n");
        assert_eq!(
            parse_probe(AgentKind::Claude, true, cli_part(&out), ""),
            Some(false)
        );
        // Grok offline: the banner's "logged in" is not its answer.
        let out = format!("{banner}\n{CLI_START}\nError: network unreachable\n");
        assert_eq!(
            parse_probe(AgentKind::Grok, false, cli_part(&out), ""),
            None
        );
        // The CLI never ran: no verdict.
        assert_eq!(cli_part(banner), "");
        // The wrapper never carries the marker whole in its argv.
        let argv = marked(vec!["codex".into()]);
        assert!(argv.iter().all(|a| !a.contains(CLI_START)), "{argv:?}");
    }

    #[test]
    fn antigravity_s_print_mode_login_shows_its_page_and_asks_for_the_code() {
        let out = "Authentication required. Please visit the URL to log in:\n  https://accounts.google.com/o/oauth2/auth?access_type=offline&client_id=x&state=y\n\nWaiting for authentication (timeout 60s)...\nOr, paste the authorization code here and press Enter:\n";
        assert_eq!(
            first_url(out).as_deref(),
            Some(
                "https://accounts.google.com/o/oauth2/auth?access_type=offline&client_id=x&state=y"
            )
        );
        assert_eq!(device_code(out), None);
    }

    /// `agy login --no-browser` on 1.6.6, its identifiers shortened.
    #[test]
    fn antigravity_s_login_command_shows_its_page() {
        let page = "https://accounts.google.com/o/oauth2/auth?access_type=offline&client_id=x.apps.googleusercontent.com&code_challenge=y&code_challenge_method=S256&prompt=consent&redirect_uri=https%3A%2F%2Fantigravity.google%2Foauth-callback&response_type=code&scope=https%3A%2F%2Fwww.googleapis.com%2Fauth%2Fflexible-api&state=z";
        let prompt = "Paste the authorization code (or full callback URL) and press Enter:";
        for eol in ["\n", "\r\n"] {
            let out = format!("Open this URL in a browser to sign in with Google:{eol}{eol}  {page}{eol}{eol}{prompt}{eol}");
            assert_eq!(
                login_url(&out, AgentKind::Antigravity).as_deref(),
                Some(page)
            );
            assert_eq!(device_code(&out), None);
        }
    }

    #[test]
    fn urls_and_codes_come_out_of_each_login_s_output() {
        let cursor = "Starting login process...\nOpen a browser and navigate to this link: https://cursor.com/loginDeepControl?challenge=abc&uuid=1&mode=login&redirectTarget=cli\n";
        assert_eq!(
            first_url(cursor).as_deref(),
            Some("https://cursor.com/loginDeepControl?challenge=abc&uuid=1&mode=login&redirectTarget=cli")
        );
        assert_eq!(device_code(cursor), None);

        let codex = strip_controls("Welcome to Codex [v\x1b[90m0.162.1\x1b[0m]\n1. Open this link in your browser\n   \x1b[94mhttps://auth.openai.com/codex/device\x1b[0m\n\n2. Enter this one-time code \x1b[90m(expires in 15 minutes)\x1b[0m\n   \x1b[94mXLVC-SL7SV\x1b[0m\n");
        assert_eq!(
            first_url(&codex).as_deref(),
            Some("https://auth.openai.com/codex/device")
        );
        assert_eq!(device_code(&codex).as_deref(), Some("XLVC-SL7SV"));

        let grok = "To sign in, open this URL in your browser:\n\n  https://accounts.x.ai/oauth2/device?user_code=58DZ-24CY\n\nConfirm this code in your browser:\n\n  58DZ-24CY\n";
        assert_eq!(
            first_url(grok).as_deref(),
            Some("https://accounts.x.ai/oauth2/device?user_code=58DZ-24CY")
        );
        assert_eq!(device_code(grok).as_deref(), Some("58DZ-24CY"));

        let claude = "Opening browser to sign in…\nIf the browser didn't open, visit: https://claude.com/cai/oauth/authorize?code=true&client_id=x&state=y\nPaste code here if prompted > ";
        assert_eq!(
            first_url(claude).as_deref(),
            Some("https://claude.com/cai/oauth/authorize?code=true&client_id=x&state=y")
        );
        assert_eq!(device_code(claude), None);

        // Never an http page, a credentialed authority, or a hyperlink envelope.
        assert_eq!(first_url("go to http://example.test/login"), None);
        assert_eq!(first_url("https://user:pw@example.test/"), None);
        assert_eq!(
            first_url(&strip_controls(
                "\x1b]8;;https://a.test/x\x07https://a.test/x\x1b]8;;\x07 done"
            ))
            .as_deref(),
            Some("https://a.test/x")
        );
    }

    #[test]
    fn each_cli_s_status_answer_reads_as_a_verdict_or_unknown() {
        assert_eq!(
            parse_probe(
                AgentKind::Claude,
                true,
                r#"{"loggedIn": true, "email": "x"}"#,
                ""
            ),
            Some(true)
        );
        assert_eq!(
            parse_probe(AgentKind::Claude, false, r#"{"loggedIn": false}"#, ""),
            Some(false)
        );
        assert_eq!(parse_probe(AgentKind::Claude, false, "", "boom"), None);
        assert_eq!(
            parse_probe(AgentKind::Codex, true, "Logged in using ChatGPT\n", ""),
            Some(true)
        );
        assert_eq!(
            parse_probe(AgentKind::Codex, false, "Not logged in\n", ""),
            Some(false)
        );
        assert_eq!(parse_probe(AgentKind::Codex, false, "", "panicked"), None);
        assert_eq!(
            parse_probe(
                AgentKind::Cursor,
                true,
                r#"{"status":"unauthenticated","isAuthenticated":false}"#,
                ""
            ),
            Some(false)
        );
        assert_eq!(
            parse_probe(AgentKind::Cursor, true, r#"{"isAuthenticated":true}"#, ""),
            Some(true)
        );
        assert_eq!(
            parse_probe(
                AgentKind::Grok,
                true,
                "You are logged in with grok.com.\n\nDefault model: grok-4.7\n",
                ""
            ),
            Some(true)
        );
        assert_eq!(
            parse_probe(
                AgentKind::Grok,
                true,
                "You are not authenticated.\n\nDefault model: grok-4.6\n",
                ""
            ),
            Some(false)
        );
        assert_eq!(
            parse_probe(
                AgentKind::Antigravity,
                true,
                "Fetching available models...\ngemini-3.8-flash-high\tGemini 3.8 Flash (High)\n",
                ""
            ),
            Some(true)
        );
        assert_eq!(
            parse_probe(
                AgentKind::Antigravity,
                false,
                "",
                "Please sign in to continue"
            ),
            Some(false)
        );
        // 1.3.4 signed out: "Please sign in", exit 1.
        assert_eq!(
            parse_probe(
                AgentKind::Antigravity,
                false,
                "Fetching available models...\nError: Please sign in to view available models. Launch the CLI without arguments to sign in.\n",
                ""
            ),
            Some(false)
        );
        // Offline is unknown, never "signed out".
        assert_eq!(
            parse_probe(
                AgentKind::Antigravity,
                false,
                "",
                "dial tcp: network unreachable"
            ),
            None
        );
    }

    #[test]
    fn every_catalog_agent_has_a_recipe_and_the_table_is_what_the_docs_say() {
        for kind in AgentKind::ALL {
            let recipe = recipe(kind).expect("a sign-in recipe");
            assert_eq!(recipe.how, How::Browser);
            assert!(
                login_launch(kind, None).is_some(),
                "{kind:?} launches headless"
            );
        }
        assert_eq!(recipe(AgentKind::Antigravity).unwrap().how, How::Browser);
        assert!(recipe(AgentKind::Claude).unwrap().accepts_code);
        assert!(recipe(AgentKind::Antigravity).unwrap().accepts_code);
        assert!(!recipe(AgentKind::Codex).unwrap().accepts_code);
        for (kind, device) in [
            (AgentKind::Claude, false),
            (AgentKind::Codex, true),
            (AgentKind::Grok, true),
            (AgentKind::Cursor, false),
            (AgentKind::Antigravity, false),
        ] {
            assert_eq!(recipe(kind).unwrap().device_code, device, "{kind:?}");
        }
        assert!(!login_launch(AgentKind::Cursor, None).unwrap().no_browser);
        let env = with_path_prefix(
            vec![("PATH".into(), "/usr/bin".into())],
            Path::new("/x/no-browser"),
        );
        assert_eq!(env[0].1, format!("/x/no-browser{PATH_SEPARATOR}/usr/bin"));
        assert_eq!(with_path_prefix(vec![], Path::new("/x"))[0].0, "PATH");
    }

    /// 1.6.6's print mode refuses a signed-out run instead of offering the
    /// login, so only an agy known to lack `agy login` may still be asked.
    #[test]
    fn antigravity_signs_in_with_its_login_command_when_it_has_one() {
        for version in [None, Some("1.5.28"), Some("1.6.6"), Some("2.0.0-rc.1")] {
            let launch = login_launch(AgentKind::Antigravity, version).unwrap();
            assert_eq!(launch.args, ["login", "--no-browser"], "{version:?}");
            assert!(launch.terminal && !launch.no_browser, "{version:?}");
            assert!(!agy_lacks_login(version), "{version:?}");
        }
        for version in ["1.5.27", "1.5.12"] {
            let launch = login_launch(AgentKind::Antigravity, Some(version)).unwrap();
            assert_eq!(launch.args[..2], ["-p", "/skills"], "{version}");
            assert!(launch.terminal && launch.no_browser, "{version}");
        }
    }

    #[test]
    fn a_failure_tail_is_short_and_plain() {
        let tail =
            failure_tail("\x1b[31merror:\x1b[0m something went wrong\n\nSee https://x.test\n");
        assert_eq!(tail, "error: something went wrong See https://x.test");
        assert!(failure_tail(&"x".repeat(1000)).chars().count() <= 301);
    }

    // The login stand-ins are shell scripts on Unix, PowerShell on Windows.
    fn state() -> Arc<AppState> {
        let root = chimaera_core::test_support::temp_path(format!(
            "chimaera-auth-{}",
            chimaera_core::generate_token()
        ));
        Arc::new(AppState::new(
            "token".into(),
            "test".into(),
            1,
            0,
            root.join("data"),
            root.join("config"),
        ))
    }
    fn request(id: &str) -> Request {
        Request {
            workspace_id: Some("test".into()),
            request_id: id.into(),
            session_id: None,
            theme: None,
        }
    }
    #[cfg(unix)]
    fn script(body: &str, stdin: bool) -> Launch {
        Launch::Browser {
            argv: vec!["/bin/bash".into(), "-c".into(), body.into()],
            env: vec![],
            stdin,
            terminal: false,
            cwd: "/tmp".into(),
            no_browser: false,
        }
    }
    async fn wait_for(
        state: &AppState,
        kind: AgentKind,
        done: impl Fn(&Progress) -> bool,
    ) -> Progress {
        // Completion can include the status probe's full deadline. The test
        // must leave time for its timeout verdict to reach the operation.
        tokio::time::timeout(PROBE_TIMEOUT + Duration::from_secs(5), async {
            loop {
                if let Some(p) = snapshot(state, kind).filter(&done) {
                    return p;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            let p = snapshot(state, kind).unwrap();
            panic!(
                "the operation settles: {} output={:?}",
                serde_json::to_string(&p).unwrap(),
                p.failure_text()
            );
        })
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_browser_login_shows_its_page_and_code_takes_a_pasted_code_and_never_claims_success_itself(
    ) {
        let state = state();
        // The verdict after a clean exit is the CLI's status command, here a
        // stand-in that answers nothing readable (never the host's real codex).
        let stand_in = chimaera_core::test_support::temp_path(format!(
            "chimaera-auth-codex-{}",
            chimaera_core::generate_token()
        ));
        std::fs::write(&stand_in, "#!/bin/sh\nexit 0\n").unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&stand_in, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        lock(&state.agent_bins).insert(
            AgentKind::Codex,
            crate::launcher::AgentDetection {
                path: Ok(stand_in),
                version: None,
                managed: false,
                explicit: false,
                mtime: None,
                unchecked: None,
            },
        );
        // Prints a URL and a device code, then waits for the pasted code.
        start_operation(
            state.clone(),
            AgentKind::Codex,
            request("one"),
            script("echo 'open https://auth.openai.com/codex/device now'; echo '  ABCD-EFGH1  '; read code; echo \"got $code\"; exit 0", true),
        )
        .await;
        let p = wait_for(&state, AgentKind::Codex, |p| {
            p.url.is_some() && p.code.is_some()
        })
        .await;
        assert_eq!(
            p.url.as_deref(),
            Some("https://auth.openai.com/codex/device")
        );
        assert_eq!(p.code.as_deref(), Some("ABCD-EFGH1"));
        assert!(p.running());
        // A second click joins; a stale cancel is refused.
        start_operation(
            state.clone(),
            AgentKind::Codex,
            request("two"),
            script("echo WRONG", false),
        )
        .await;
        assert_eq!(snapshot(&state, AgentKind::Codex).unwrap().id, "one");
        let stale = cancel(State(state.clone()), AxPath(("codex".into(), "two".into()))).await;
        assert_eq!(stale.status(), StatusCode::CONFLICT);
        // The code reaches the login's stdin.
        let fed = code(
            State(state.clone()),
            AxPath(("codex".into(), "one".into())),
            Json(Code {
                code: " PASTED-1 ".into(),
            }),
        )
        .await;
        assert_eq!(
            fed.status(),
            StatusCode::CONFLICT,
            "codex never reads a code"
        );
        let op = state.agent_auth.operations.get(AgentKind::Codex).unwrap();
        op.update(|p| p.accepts_code = true);
        let fed = code(
            State(state.clone()),
            AxPath(("codex".into(), "one".into())),
            Json(Code {
                code: " PASTED-1 ".into(),
            }),
        )
        .await;
        assert_eq!(fed.status(), StatusCode::OK);
        let p = wait_for(&state, AgentKind::Codex, |p| !p.running()).await;
        // A clean exit is verified by the CLI's status command — absent here,
        // so the flow refuses to call it a sign-in.
        assert_eq!(p.phase, Phase::Failed);
        assert!(p.message.contains("didn't confirm"), "{}", p.message);
        assert!(
            p.url.is_none() && p.code.is_none(),
            "a finished page is stale"
        );
        assert!(String::from_utf8_lossy(&op.snapshot().cli).contains("got PASTED-1"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn antigravity_s_pasted_code_reaches_it_through_a_terminal() {
        let state = state();
        // The verdict's status command: a stand-in, never the host's agy.
        let stand_in = chimaera_core::test_support::temp_path(format!(
            "chimaera-auth-agy-{}",
            chimaera_core::generate_token()
        ));
        std::fs::write(&stand_in, "#!/bin/sh\nexit 0\n").unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&stand_in, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        lock(&state.agent_bins).insert(
            AgentKind::Antigravity,
            crate::launcher::AgentDetection {
                path: Ok(stand_in),
                version: None,
                managed: false,
                explicit: false,
                mtime: None,
                unchecked: None,
            },
        );
        // Like an older agy's print mode: a stdin that isn't a terminal ends
        // the login.
        let mut launch = script(
            "[ -t 0 ] || { echo 'stdin is not a terminal'; exit 4; }; echo 'visit https://accounts.google.com/o/oauth2/auth?x=1'; read code; echo \"got $code\"; exit 0",
            true,
        );
        let Launch::Browser { terminal, .. } = &mut launch;
        *terminal = true;
        start_operation(
            state.clone(),
            AgentKind::Antigravity,
            request("one"),
            launch,
        )
        .await;
        let p = wait_for(&state, AgentKind::Antigravity, |p| p.url.is_some()).await;
        assert!(p.accepts_code && p.running());
        let fed = code(
            State(state.clone()),
            AxPath(("agy".into(), "one".into())),
            Json(Code {
                code: "4/0Abc_def".into(),
            }),
        )
        .await;
        assert_eq!(fed.status(), StatusCode::OK);
        wait_for(&state, AgentKind::Antigravity, |p| !p.running()).await;
        let op = state
            .agent_auth
            .operations
            .get(AgentKind::Antigravity)
            .unwrap();
        let cli = String::from_utf8_lossy(&op.snapshot().cli).into_owned();
        assert!(cli.contains("got 4/0Abc_def"), "{cli}");
        assert!(!cli.contains("4/0Abc_def\ngot"), "echo is off: {cli}");
    }

    /// A PowerShell login stand-in on a terminal (`Stdin::Terminal`): like
    /// agy's print mode, a stdin that isn't a terminal ends it.
    #[cfg(windows)]
    fn console_script(body: &str) -> Launch {
        Launch::Browser {
            argv: vec![
                "powershell.exe".into(),
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-Command".into(),
                format!(
                    "if ([Console]::IsInputRedirected) {{ [Console]::Out.WriteLine('stdin is not a terminal'); exit 4 }}; {body}"
                ),
            ],
            env: vec![],
            stdin: true,
            terminal: true,
            cwd: std::env::temp_dir(),
            no_browser: false,
        }
    }

    /// The verdict's status command: a stand-in that answers nothing
    /// readable, never the host's real agy.
    #[cfg(windows)]
    fn agy_stand_in(state: &AppState) {
        let stand_in = chimaera_core::test_support::temp_path(format!(
            "chimaera-auth-agy-{}.cmd",
            chimaera_core::generate_token()
        ));
        std::fs::write(&stand_in, "@exit /b 0\r\n").unwrap();
        lock(&state.agent_bins).insert(
            AgentKind::Antigravity,
            crate::launcher::AgentDetection {
                path: Ok(stand_in),
                version: None,
                managed: false,
                explicit: false,
                mtime: None,
                unchecked: None,
            },
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn antigravity_s_pasted_code_reaches_it_through_a_console() {
        let state = state();
        agy_stand_in(&state);
        // A page longer than the console is wide, then a blank line (which
        // a ConPTY draws as a cursor move) and the prompt: the page must
        // still come out whole, and alone.
        let page = format!(
            "https://accounts.google.com/o/oauth2/auth?state={}",
            "a".repeat(600)
        );
        start_operation(
            state.clone(),
            AgentKind::Antigravity,
            request("one"),
            console_script(&format!(
                "[Console]::Out.WriteLine('visit {page}'); [Console]::Out.WriteLine(''); [Console]::Out.Write('Enter the code: '); $c = [Console]::In.ReadLine(); [Console]::Out.WriteLine('got the code: ' + ($c -eq '4/0Abc_def')); exit 0"
            )),
        )
        .await;
        let p = wait_for(&state, AgentKind::Antigravity, |p| p.url.is_some()).await;
        assert_eq!(p.url.as_deref(), Some(page.as_str()));
        assert!(p.accepts_code && p.running());
        let fed = code(
            State(state.clone()),
            AxPath(("agy".into(), "one".into())),
            Json(Code {
                code: "4/0Abc_def".into(),
            }),
        )
        .await;
        assert_eq!(fed.status(), StatusCode::OK);
        let p = wait_for(&state, AgentKind::Antigravity, |p| !p.running()).await;
        let op = state
            .agent_auth
            .operations
            .get(AgentKind::Antigravity)
            .unwrap();
        let raw = String::from_utf8_lossy(&op.snapshot().cli).into_owned();
        let cli = strip_controls(&raw);
        // The line printed just before the exit, past the console's close.
        assert!(cli.contains("got the code: True"), "{cli}");
        // The console echoed the pasted code; the kept output never has it.
        assert!(!raw.contains("4/0Abc_def"), "{raw}");
        // It exited 0, so the status command had the last word.
        assert_eq!(p.phase, Phase::Failed);
        assert!(p.message.contains("didn't confirm"), "{}", p.message);
        assert!(!p.message.contains("4/0Abc_def"), "{}", p.message);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_console_sign_in_s_last_words_reach_the_failure() {
        let state = state();
        agy_stand_in(&state);
        start_operation(
            state.clone(),
            AgentKind::Antigravity,
            request("one"),
            console_script(
                "[Console]::Out.WriteLine('working'); \
                 [Console]::Out.WriteLine('Error: the sign-in service said no'); exit 3",
            ),
        )
        .await;
        let p = wait_for(&state, AgentKind::Antigravity, |p| !p.running()).await;
        assert_eq!(p.phase, Phase::Failed);
        assert!(p.message.contains("said no"), "{}", p.message);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn cancelling_a_console_sign_in_leaves_no_process_behind() {
        let state = state();
        agy_stand_in(&state);
        start_operation(
            state.clone(),
            AgentKind::Antigravity,
            request("one"),
            console_script(
                "$p = Start-Process -PassThru -NoNewWindow ping -ArgumentList '-n','120','127.0.0.1'; \
                 [Console]::Out.WriteLine('pids ' + $PID + ' ' + $p.Id + ' https://accounts.google.com/o/x '); \
                 [Console]::In.ReadLine()",
            ),
        )
        .await;
        wait_for(&state, AgentKind::Antigravity, |p| p.url.is_some()).await;
        let op = state
            .agent_auth
            .operations
            .get(AgentKind::Antigravity)
            .unwrap();
        let cli = strip_controls(&String::from_utf8_lossy(&op.snapshot().cli));
        let pids: Vec<u32> = cli
            .split("pids ")
            .nth(1)
            .unwrap()
            .split_whitespace()
            .take(2)
            .map(|pid| pid.parse().unwrap())
            .collect();
        let cancelled = cancel(State(state.clone()), AxPath(("agy".into(), "one".into()))).await;
        assert_eq!(cancelled.status(), StatusCode::OK);
        let p = wait_for(&state, AgentKind::Antigravity, |p| !p.running()).await;
        assert_eq!(p.phase, Phase::Cancelled);
        // A job's termination lands a moment after it is asked for.
        let deadline = Instant::now() + Duration::from_secs(5);
        while let Some(pid) = pids
            .iter()
            .find(|pid| chimaera_core::proc::pid_alive(**pid))
        {
            assert!(Instant::now() < deadline, "{pid} outlived the cancel");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_login_carries_a_short_tail_and_cancel_stops_a_waiting_one() {
        let state = state();
        start_operation(
            state.clone(),
            AgentKind::Cursor,
            request("one"),
            script(
                "echo 'Error: could not reach the sign-in service' >&2; exit 3",
                false,
            ),
        )
        .await;
        let p = wait_for(&state, AgentKind::Cursor, |p| !p.running()).await;
        assert_eq!(p.phase, Phase::Failed);
        assert!(p.message.contains("could not reach"), "{}", p.message);

        start_operation(
            state.clone(),
            AgentKind::Cursor,
            request("two"),
            script("trap 'exit 0' TERM; echo waiting; sleep 120", false),
        )
        .await;
        wait_for(&state, AgentKind::Cursor, |p| p.running() && p.id == "two").await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        cancel(
            State(state.clone()),
            AxPath(("cursor".into(), "two".into())),
        )
        .await;
        let p = wait_for(&state, AgentKind::Cursor, |p| !p.running()).await;
        assert_eq!(p.phase, Phase::Cancelled);
        assert!(
            state.sessions.list().is_empty(),
            "a browser login is never a session"
        );
    }
}
