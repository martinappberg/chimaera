//! Each agent's command sandbox on this host, for Settings → Agents and the
//! chat's mode picker, and Codex's own sandbox setup started from the app
//! (PROTOCOL.md Pass 82).
//!
//! Only Windows has anything to report. macOS and Linux sandboxes are built
//! into the agents and need no step, so off Windows the answer lists no
//! agents and the UI shows nothing.
//!
//! On Windows:
//! - codex answers for itself. A short-lived `codex app-server` answers
//!   `windowsSandbox/readiness` (`ready` | `notConfigured` | `updateRequired`)
//!   and `config/read` names the configured backend (`windows.sandbox`:
//!   `elevated` | `unelevated` | `mxc`). `windowsSandbox/setupStart {mode:
//!   "elevated"}` runs Codex's administrator setup and
//!   `windowsSandbox/setupCompleted` reports its end.
//! - agy has no readiness read. Its sandbox needs Windows process isolation:
//!   Windows 11 24H2 or 25H2 with the August 2026 update or later, never a
//!   Server edition. The registry says which Windows this is.
//! - Claude Code and Cursor have no sandbox on native Windows (their docs:
//!   macOS, Linux or WSL2 only).

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};

use super::{bin_of, read_rpc_line, CodexRpc, ProbePrelude};
use crate::agents::AgentKind;
use crate::AppState;

/// How long one Codex readiness answer is reused: it changes only when the
/// user sets the sandbox up (which drops it) or edits Codex's config.
const READ_TTL: Duration = Duration::from_secs(60);
/// Codex's setup waits on the administrator prompt, which waits on a person.
const SETUP_LIMIT: Duration = Duration::from_secs(10 * 60);
/// After its setup reports done, Codex keeps granting the sandbox accounts
/// read access across the profile (live: seven minutes on this machine's
/// home), in processes of the app-server's tree. Their end is waited for,
/// to this bound, before the tree is ended.
const AFTERCARE_LIMIT: Duration = Duration::from_secs(15 * 60);

/// The first Windows 11 updates with process isolation (KB5120998, August
/// 2026): 24H2 build 26100.9278 and 25H2 build 26200.9278.
const ISOLATION_UBR: u32 = 9278;

/// What this Windows is, from the registry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WinVersion {
    pub build: u32,
    pub ubr: u32,
    /// A Server edition (`InstallationType` other than `Client`).
    pub server: bool,
    /// The registry's `ProductName` (Windows 11 still says "Windows 10").
    pub product: String,
}

impl WinVersion {
    /// Windows process isolation, which agy's sandbox (and Codex's `mxc`)
    /// runs in: Windows 11 24H2/25H2 from the August 2026 update, and the
    /// releases after them. Not on any Server edition.
    pub(crate) fn has_process_isolation(&self) -> bool {
        !self.server
            && match self.build {
                26100 | 26200 => self.ubr >= ISOLATION_UBR,
                build => build > 26200,
            }
    }

    /// "Windows 11", or the Server edition's own name.
    pub(crate) fn name(&self) -> String {
        if self.server {
            self.product.clone()
        } else if self.build >= 22000 {
            "Windows 11".to_string()
        } else {
            "Windows 10".to_string()
        }
    }
}

/// Codex's own answer about its Windows sandbox.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CodexReading {
    NotInstalled,
    /// `windowsSandbox/readiness` failed, with why.
    Failed(String),
    /// The readiness word and the configured backend, as Codex spells them.
    Answered {
        readiness: String,
        backend: Option<String>,
    },
}

/// The one Codex setup this daemon runs at a time, and its last outcome.
#[derive(Clone, Debug, Default)]
struct SetupRun {
    /// Until Codex reports the setup's end (`setupCompleted`), or it fails
    /// to start.
    running: bool,
    /// After that end, while Codex's aftercare still runs in the
    /// app-server's tree ([`AFTERCARE_LIMIT`]): not shown as running, but a
    /// second setup is not started over it.
    aftercare: bool,
    error: Option<String>,
    finished_at_ms: Option<u64>,
}

impl SetupRun {
    /// Whether a new setup would run over one still under way.
    fn busy(&self) -> bool {
        self.running || self.aftercare
    }
}

/// Held in [`super::ProbeState`]: the cached Codex reading (one read in
/// flight at a time) and the setup's state.
#[derive(Default)]
pub(crate) struct SandboxState {
    reading: tokio::sync::Mutex<Option<(Instant, CodexReading)>>,
    setup: std::sync::Mutex<SetupRun>,
}

#[derive(serde::Deserialize)]
pub(crate) struct SandboxQuery {
    #[serde(default)]
    refresh: bool,
}

/// GET /api/v1/agents/sandbox[?refresh=true] — `{os, os_name?, agents:
/// [{id, state, text, backend?, warning?, setup?}]}`. `state` is `on` |
/// `not_set_up` | `unavailable` (not on this Windows version) |
/// `not_offered` (the agent has none on Windows) | `unknown`. `setup`
/// (`{mode, admin, running, error, finished_at_ms}`) is present where the
/// agent has a setup step the app can run. Off Windows `agents` is empty.
pub(crate) async fn get(
    State(state): State<Arc<AppState>>,
    Query(query): Query<SandboxQuery>,
) -> Json<Value> {
    if !cfg!(windows) {
        return Json(json!({ "os": std::env::consts::OS, "agents": [] }));
    }
    let version = tokio::task::spawn_blocking(windows_version)
        .await
        .ok()
        .flatten();
    let reading = codex_reading(&state, query.refresh).await;
    let setup = crate::lock(&state.probes.sandbox.setup).clone();
    Json(report(version.as_ref(), &reading, &setup))
}

/// POST /api/v1/agents/{id}/sandbox/setup — Codex only, on Windows: start
/// Codex's administrator setup (`windowsSandbox/setupStart {mode:
/// "elevated"}`) in the background and answer at once with the report.
/// A setup already running is joined, not started again. Windows asks the
/// person at this machine for administrator permission; the report's
/// `setup.running` turns false, with `error` and `finished_at_ms`, as soon
/// as Codex reports the setup's end (`setupCompleted`). Codex's aftercare
/// goes on after that in the app-server's tree, for up to
/// [`AFTERCARE_LIMIT`]: until it ends, a new request joins it as well
/// rather than start a second setup.
pub(crate) async fn setup(
    State(state): State<Arc<AppState>>,
    UrlPath(id): UrlPath<String>,
) -> Response {
    if id != "codex" {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "this agent has no sandbox setup the app can run" })),
        )
            .into_response();
    }
    if !cfg!(windows) {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "error": "Codex's sandbox needs no setup on this system" })),
        )
            .into_response();
    }
    let start = {
        let mut run = crate::lock(&state.probes.sandbox.setup);
        if run.busy() {
            false
        } else {
            *run = SetupRun {
                running: true,
                ..SetupRun::default()
            };
            true
        }
    };
    if start {
        let state = Arc::clone(&state);
        tokio::spawn(async move { run_codex_setup(&state).await });
    }
    let version = tokio::task::spawn_blocking(windows_version)
        .await
        .ok()
        .flatten();
    let reading = codex_reading(&state, false).await;
    let setup = crate::lock(&state.probes.sandbox.setup).clone();
    (
        StatusCode::ACCEPTED,
        Json(report(version.as_ref(), &reading, &setup)),
    )
        .into_response()
}

/// The report for a Windows host, from what was read.
///
/// Grok has no row, on purpose. No pass has found or probed a Grok Build
/// sandbox on native Windows (PROTOCOL.md Pass 82 covers Claude Code,
/// Codex, agy and Cursor), so there is nothing true to say beyond "none
/// known", and no state the app could act on. The UI treats an agent with
/// no row as one with no sandbox: its no-prompt mode (Grok's Always
/// approve) is marked "no sandbox", which is the safe reading. A row joins
/// here once a pass says what Grok does on Windows.
fn report(version: Option<&WinVersion>, codex: &CodexReading, setup: &SetupRun) -> Value {
    let mut out = json!({
        "os": "windows",
        "agents": [claude_row(), codex_row(codex, setup), agy_row(version), cursor_row()],
    });
    if let Some(v) = version {
        out["os_name"] = json!(v.name());
        out["os_build"] = json!(format!("{}.{}", v.build, v.ubr));
    }
    out
}

fn claude_row() -> Value {
    json!({
        "id": "claude",
        "state": "not_offered",
        "text": "Claude Code runs commands without a sandbox on native Windows. Its sandbox needs macOS, Linux or WSL2.",
    })
}

fn cursor_row() -> Value {
    json!({
        "id": "cursor",
        "state": "not_offered",
        "text": "Cursor runs commands without a sandbox on native Windows. Its sandbox needs macOS, Linux or WSL2.",
    })
}

fn agy_row(version: Option<&WinVersion>) -> Value {
    let Some(v) = version else {
        return json!({
            "id": "agy", "state": "unknown",
            "text": "Couldn't read which Windows this is.",
        });
    };
    if v.has_process_isolation() {
        return json!({
            "id": "agy", "state": "on", "backend": "process isolation",
            "text": "Antigravity runs commands in Windows process isolation in Auto mode. Nothing to set up.",
        });
    }
    let why = if v.server {
        format!(
            "Antigravity's sandbox needs Windows 11 (24H2 with the August 2026 update or later); {} doesn't have it.",
            v.name()
        )
    } else {
        format!(
            "Antigravity's sandbox needs Windows 11 24H2 with the August 2026 update or later (build 26100.{ISOLATION_UBR}); this is build {}.{}.",
            v.build, v.ubr
        )
    };
    json!({
        "id": "agy", "state": "unavailable",
        "text": format!("{why} agy doesn't offer Auto mode here and asks before each command; Full access runs every command without asking and without a sandbox."),
    })
}

fn codex_row(reading: &CodexReading, setup: &SetupRun) -> Value {
    let setup_field = json!({
        "mode": "elevated",
        "admin": true,
        "running": setup.running,
        "error": setup.error,
        "finished_at_ms": setup.finished_at_ms,
    });
    let mut row = match reading {
        CodexReading::NotInstalled => {
            return json!({ "id": "codex", "state": "unknown", "text": "Codex isn't installed." })
        }
        CodexReading::Failed(why) => json!({
            "id": "codex", "state": "unknown",
            "text": format!("Couldn't ask Codex about its sandbox: {why}"),
        }),
        CodexReading::Answered { readiness, backend } => {
            codex_answer(readiness, backend.as_deref())
        }
    };
    // Offered wherever Codex's own setup would change something; a setup
    // in progress (or its failure) shows whatever the reading says.
    let offer = row["state"] == "not_set_up"
        || row.get("warning").is_some()
        || setup.running
        || setup.error.is_some();
    if offer {
        row["setup"] = setup_field;
    }
    row
}

fn codex_answer(readiness: &str, backend: Option<&str>) -> Value {
    match readiness {
        "ready" => match backend {
            Some("elevated") => json!({
                "id": "codex", "state": "on", "backend": "elevated",
                "text": "Commands run in Codex's sandbox: separate Windows accounts, set up with administrator permission.",
            }),
            Some("mxc") => json!({
                "id": "codex", "state": "on", "backend": "mxc",
                "text": "Commands run in Codex's sandbox: Windows process isolation.",
            }),
            Some("unelevated") => json!({
                "id": "codex", "state": "on", "backend": "unelevated",
                "text": "Commands run in Codex's non-admin sandbox.",
                "warning": "In Auto and Auto review, Codex refuses commands there rather than run them: the non-admin sandbox can't keep parts of the workspace read-only. The default sandbox runs them.",
            }),
            other => json!({
                "id": "codex", "state": "on", "backend": other,
                "text": "Commands run in Codex's Windows sandbox.",
            }),
        },
        "notConfigured" => json!({
            "id": "codex", "state": "not_set_up",
            "text": "Not set up. Codex can't confine commands here, so it asks before each one it doesn't consider safe, and runs what is approved without a sandbox.",
        }),
        "updateRequired" => json!({
            "id": "codex", "state": "not_set_up", "backend": backend,
            "text": "Codex's sandbox setup needs to run again. Until then Codex asks before each command it doesn't consider safe.",
        }),
        other => json!({
            "id": "codex", "state": "unknown",
            "text": format!("Codex answered “{}”.", chimaera_agent::model::truncate_label(other, 40)),
        }),
    }
}

/// Codex's reading, reused for [`READ_TTL`]; one read in flight at a time.
async fn codex_reading(state: &Arc<AppState>, refresh: bool) -> CodexReading {
    let mut cached = state.probes.sandbox.reading.lock().await;
    if !refresh {
        if let Some((at, reading)) = cached.as_ref() {
            if at.elapsed() < READ_TTL {
                return reading.clone();
            }
        }
    }
    let reading = read_codex(state).await;
    // A failure is asked again next time; an answer is kept.
    if !matches!(reading, CodexReading::Failed(_)) {
        *cached = Some((Instant::now(), reading.clone()));
    }
    reading
}

async fn read_codex(state: &Arc<AppState>) -> CodexReading {
    let Ok((bin, _version, _retained)) = bin_of(state, AgentKind::Codex).await else {
        return CodexReading::NotInstalled;
    };
    let Some(home) = chimaera_core::paths::home_dir().filter(|h| !h.as_os_str().is_empty()) else {
        return CodexReading::Failed("HOME is not set".to_string());
    };
    let _permit = super::gate(state).await;
    let prelude = ProbePrelude::write(state, None).await;
    match ask_codex(&bin, &home, &prelude).await {
        Ok((readiness, backend)) => CodexReading::Answered { readiness, backend },
        Err(why) => CodexReading::Failed(why),
    }
}

async fn ask_codex(
    bin: &Path,
    home: &Path,
    prelude: &ProbePrelude,
) -> Result<(String, Option<String>), String> {
    let prelude = Some(prelude);
    let mut rpc = CodexRpc::open(bin, home, prelude).await?;
    let readiness = rpc.request("windowsSandbox/readiness", Value::Null).await;
    // The backend is only a label: a config read that fails leaves it out.
    let config = rpc
        .request("config/read", json!({ "includeLayers": false }))
        .await;
    rpc.close().await;
    let readiness = readiness?;
    let word = readiness["status"]
        .as_str()
        .ok_or("codex answered windowsSandbox/readiness without a status")?
        .to_string();
    let backend = config.ok().and_then(|c| {
        c["config"]["windows"]["sandbox"]
            .as_str()
            .map(str::to_string)
    });
    Ok((word, backend))
}

/// Codex's administrator setup, start to end, as Codex runs it: its outcome
/// is published the moment Codex reports it ([`setup_ended`]), then the
/// aftercare is waited out.
async fn run_codex_setup(state: &Arc<AppState>) {
    let opened = async {
        let (bin, _version, _retained) = bin_of(state, AgentKind::Codex)
            .await
            .map_err(|_| "Codex isn't installed".to_string())?;
        let home = chimaera_core::paths::home_dir()
            .filter(|h| !h.as_os_str().is_empty())
            .ok_or("HOME is not set")?;
        // Not under the probe gate: this waits on a person, for minutes.
        let prelude = ProbePrelude::write(state, None).await;
        let rpc = CodexRpc::open(&bin, &home, Some(&prelude)).await?;
        Ok::<_, String>((rpc, prelude))
    };
    let (mut rpc, _prelude) = match opened.await {
        Ok(opened) => opened,
        Err(error) => {
            setup_ended(state, Err(error), false).await;
            return;
        }
    };
    let outcome = setup_exchange(&mut rpc).await;
    setup_ended(state, outcome, true).await;
    rpc.close_after_aftercare(AFTERCARE_LIMIT).await;
    crate::lock(&state.probes.sandbox.setup).aftercare = false;
    // What the aftercare finished may change Codex's answer.
    *state.probes.sandbox.reading.lock().await = None;
}

/// The setup ended with `outcome`: shown at once, with `aftercare` still
/// holding off a second setup while Codex finishes in the background.
async fn setup_ended(state: &Arc<AppState>, outcome: Result<(), String>, aftercare: bool) {
    if let Err(error) = &outcome {
        tracing::warn!(%error, "codex sandbox setup failed");
    }
    // The next read asks Codex again.
    *state.probes.sandbox.reading.lock().await = None;
    *crate::lock(&state.probes.sandbox.setup) = SetupRun {
        running: false,
        aftercare,
        error: outcome.err(),
        finished_at_ms: Some(crate::timeline::now_ms()),
    };
}

async fn setup_exchange(rpc: &mut CodexRpc) -> Result<(), String> {
    // No `cwd`: the app-server's own (the home folder) is the one Codex uses.
    let (answer, early) = rpc
        .request_watching(
            "windowsSandbox/setupStart",
            json!({ "mode": "elevated" }),
            SETUP_DONE,
        )
        .await?;
    if answer["started"].as_bool() != Some(true) {
        return Err("Codex didn't start its sandbox setup".to_string());
    }
    let done = match early {
        Some(done) => done,
        None => tokio::time::timeout(SETUP_LIMIT, rpc.notification(SETUP_DONE))
            .await
            .map_err(|_| {
                "Codex's setup didn't finish in 10 minutes. Was the administrator prompt answered?"
                    .to_string()
            })??,
    };
    setup_outcome(&done)
}

const SETUP_DONE: &str = "windowsSandbox/setupCompleted";

/// `windowsSandbox/setupCompleted {mode, success, error}` as a result.
fn setup_outcome(params: &Value) -> Result<(), String> {
    if params["success"].as_bool() == Some(true) {
        return Ok(());
    }
    let why = params["error"]
        .as_str()
        .map(|e| chimaera_agent::model::truncate_label(e, 300))
        .unwrap_or_else(|| "Codex's sandbox setup failed".to_string());
    Err(why)
}

impl CodexRpc {
    /// One request → its result, plus `watch`'s params if that notification
    /// arrived before the answer (setup can end before its start is acked).
    async fn request_watching(
        &mut self,
        method: &str,
        params: Value,
        watch: &str,
    ) -> Result<(Value, Option<Value>), String> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({"id": id, "method": method, "params": params}))
            .await?;
        let mut seen = None;
        let read = async {
            for _ in 0..1024 {
                let msg = self.next_message().await?;
                if msg.get("method").and_then(Value::as_str) == Some(watch) {
                    seen = Some(msg.get("params").cloned().unwrap_or(Value::Null));
                    continue;
                }
                if msg.get("method").is_some() || msg.get("id").and_then(Value::as_u64) != Some(id)
                {
                    continue;
                }
                if let Some(err) = msg.get("error") {
                    return Err(format!(
                        "codex {method}: {}",
                        err.get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("error")
                    ));
                }
                return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
            }
            Err("too many codex notifications".to_string())
        };
        let answer = tokio::time::timeout(Duration::from_secs(30), read)
            .await
            .map_err(|_| format!("codex {method} timed out"))??;
        Ok((answer, seen))
    }

    /// The params of the next `method` notification; anything else is
    /// skipped. Unbounded in count (the caller bounds the time): Codex may
    /// stream warnings while a person answers a prompt.
    async fn notification(&mut self, method: &str) -> Result<Value, String> {
        loop {
            let msg = self.next_message().await?;
            if msg.get("method").and_then(Value::as_str) == Some(method) {
                return Ok(msg.get("params").cloned().unwrap_or(Value::Null));
            }
        }
    }

    async fn next_message(&mut self) -> Result<Value, String> {
        loop {
            let Some(line) = read_rpc_line(&mut self.stdout)
                .await
                .map_err(|e| format!("codex app-server read failed: {e}"))?
            else {
                return Err("codex app-server closed".to_string());
            };
            if let Ok(msg) = serde_json::from_slice::<Value>(&line) {
                return Ok(msg);
            }
        }
    }

    /// Close stdin and let the app-server, and whatever its setup left
    /// running, finish (to `limit`), then end the tree.
    async fn close_after_aftercare(self, limit: Duration) {
        let CodexRpc {
            group,
            mut child,
            stdin,
            ..
        } = self;
        drop(stdin);
        let started = Instant::now();
        let _ = tokio::time::timeout(limit, child.wait()).await;
        while started.elapsed() < limit && group.alive() {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        drop(group);
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
}

impl super::GroupKill {
    /// Whether any process of the tree still runs (none adopted: no).
    fn alive(&self) -> bool {
        self.0.as_ref().is_some_and(|tree| tree.alive())
    }
}

/// This Windows, from `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion`.
#[cfg(windows)]
fn windows_version() -> Option<WinVersion> {
    use chimaera_core::win::{reg_dword, reg_string_unexpanded, Hive};
    const KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let text = |name: &str| reg_string_unexpanded(Hive::LocalMachine, KEY, name);
    let dword = |name: &str| reg_dword(Hive::LocalMachine, KEY, name);
    let build = text("CurrentBuildNumber")?.trim().parse().ok()?;
    Some(WinVersion {
        build,
        ubr: dword("UBR").unwrap_or(0),
        server: text("InstallationType").is_some_and(|t| t != "Client"),
        product: text("ProductName").unwrap_or_else(|| "Windows".to_string()),
    })
}

#[cfg(not(windows))]
fn windows_version() -> Option<WinVersion> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(build: u32, ubr: u32, server: bool) -> WinVersion {
        WinVersion {
            build,
            ubr,
            server,
            product: if server {
                "Windows Server 2025 Datacenter".into()
            } else {
                "Windows 10 Pro".into()
            },
        }
    }

    #[test]
    fn process_isolation_needs_the_august_2026_windows_11_update() {
        assert!(!win(26100, 9277, false).has_process_isolation());
        assert!(win(26100, 9278, false).has_process_isolation());
        assert!(win(26200, 9300, false).has_process_isolation());
        assert!(!win(26200, 100, false).has_process_isolation());
        assert!(win(28000, 0, false).has_process_isolation());
        assert!(!win(22631, 9999, false).has_process_isolation());
        assert!(!win(19045, 9999, false).has_process_isolation());
        // This machine: Windows Server 2025, build 26100.7462.
        assert!(!win(26100, 7462, true).has_process_isolation());
        assert!(!win(26100, 9999, true).has_process_isolation());
    }

    #[test]
    fn names_windows_11_though_the_registry_says_10() {
        assert_eq!(win(26100, 1, false).name(), "Windows 11");
        assert_eq!(win(19045, 1, false).name(), "Windows 10");
        assert_eq!(win(26100, 1, true).name(), "Windows Server 2025 Datacenter");
    }

    fn row<'a>(report: &'a Value, id: &str) -> &'a Value {
        report["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .unwrap()
    }

    fn answered(readiness: &str, backend: Option<&str>) -> CodexReading {
        CodexReading::Answered {
            readiness: readiness.into(),
            backend: backend.map(str::to_string),
        }
    }

    #[test]
    fn codex_not_configured_offers_the_admin_setup() {
        let r = report(
            Some(&win(26100, 7462, true)),
            &answered("notConfigured", None),
            &SetupRun::default(),
        );
        let codex = row(&r, "codex");
        assert_eq!(codex["state"], "not_set_up");
        assert_eq!(codex["setup"]["mode"], "elevated");
        assert_eq!(codex["setup"]["admin"], true);
        assert_eq!(codex["setup"]["running"], false);
        // updateRequired is the same need, said differently.
        let r = report(
            None,
            &answered("updateRequired", Some("elevated")),
            &SetupRun::default(),
        );
        assert_eq!(row(&r, "codex")["state"], "not_set_up");
        assert!(row(&r, "codex")["setup"].is_object());
    }

    #[test]
    fn codex_ready_names_its_backend_and_offers_nothing_unless_unelevated() {
        for (backend, offered) in [("elevated", false), ("mxc", false), ("unelevated", true)] {
            let r = report(
                None,
                &answered("ready", Some(backend)),
                &SetupRun::default(),
            );
            let codex = row(&r, "codex");
            assert_eq!(codex["state"], "on", "{backend}");
            assert_eq!(codex["backend"], backend);
            assert_eq!(codex.get("setup").is_some(), offered, "{backend}");
            assert_eq!(codex.get("warning").is_some(), offered, "{backend}");
        }
    }

    #[test]
    fn a_running_or_failed_setup_stays_visible_whatever_codex_says() {
        let running = SetupRun {
            running: true,
            ..SetupRun::default()
        };
        let r = report(None, &answered("ready", Some("elevated")), &running);
        assert_eq!(row(&r, "codex")["setup"]["running"], true);
        let failed = SetupRun {
            running: false,
            aftercare: false,
            error: Some("The operation was canceled by the user.".into()),
            finished_at_ms: Some(1),
        };
        let r = report(None, &answered("notConfigured", None), &failed);
        assert_eq!(
            row(&r, "codex")["setup"]["error"],
            "The operation was canceled by the user."
        );
    }

    /// Once Codex reports the setup's end, the report says it finished
    /// (and how), though its aftercare still runs; that aftercare alone
    /// keeps a second setup from starting.
    #[test]
    fn a_finished_setup_shows_done_while_its_aftercare_holds_off_another() {
        let done = SetupRun {
            running: false,
            aftercare: true,
            error: None,
            finished_at_ms: Some(1),
        };
        let r = report(None, &answered("ready", Some("elevated")), &done);
        assert!(row(&r, "codex").get("setup").is_none(), "nothing to offer");
        let r = report(None, &answered("notConfigured", None), &done);
        assert_eq!(row(&r, "codex")["setup"]["running"], false);
        assert_eq!(row(&r, "codex")["setup"]["finished_at_ms"], 1);
        assert!(row(&r, "codex")["setup"].get("aftercare").is_none());
        assert!(done.busy());
        assert!(!SetupRun {
            aftercare: false,
            ..done
        }
        .busy());
    }

    #[test]
    fn codex_unread_or_absent_is_unknown_without_a_setup() {
        let r = report(None, &CodexReading::NotInstalled, &SetupRun::default());
        assert_eq!(row(&r, "codex")["state"], "unknown");
        assert!(row(&r, "codex").get("setup").is_none());
        let r = report(
            None,
            &CodexReading::Failed("codex app-server closed".into()),
            &SetupRun::default(),
        );
        assert_eq!(row(&r, "codex")["state"], "unknown");
        assert!(row(&r, "codex")["text"]
            .as_str()
            .unwrap()
            .contains("codex app-server closed"));
        let r = report(None, &answered("someNewWord", None), &SetupRun::default());
        assert_eq!(row(&r, "codex")["state"], "unknown");
    }

    #[test]
    fn agy_follows_the_windows_version_and_claude_and_cursor_have_none() {
        let server = report(
            Some(&win(26100, 7462, true)),
            &CodexReading::NotInstalled,
            &SetupRun::default(),
        );
        assert_eq!(row(&server, "agy")["state"], "unavailable");
        assert!(row(&server, "agy")["text"]
            .as_str()
            .unwrap()
            .contains("Windows Server 2025 Datacenter"));
        // Full access asks nothing: the text never says agy always asks.
        assert!(row(&server, "agy")["text"]
            .as_str()
            .unwrap()
            .contains("Full access runs every command without asking"));
        assert_eq!(server["os_name"], "Windows Server 2025 Datacenter");
        assert_eq!(server["os_build"], "26100.7462");
        let old = report(
            Some(&win(26100, 5000, false)),
            &CodexReading::NotInstalled,
            &SetupRun::default(),
        );
        assert_eq!(row(&old, "agy")["state"], "unavailable");
        assert!(row(&old, "agy")["text"]
            .as_str()
            .unwrap()
            .contains("26100.5000"));
        let new = report(
            Some(&win(26100, 9278, false)),
            &CodexReading::NotInstalled,
            &SetupRun::default(),
        );
        assert_eq!(row(&new, "agy")["state"], "on");
        let unread = report(None, &CodexReading::NotInstalled, &SetupRun::default());
        assert_eq!(row(&unread, "agy")["state"], "unknown");
        for id in ["claude", "cursor"] {
            assert_eq!(row(&server, id)["state"], "not_offered");
            assert!(row(&server, id).get("setup").is_none());
        }
    }

    #[test]
    fn setup_outcome_reads_codex_completion() {
        assert!(
            setup_outcome(&json!({"mode": "elevated", "success": true, "error": null})).is_ok()
        );
        assert_eq!(
            setup_outcome(&json!({"mode": "elevated", "success": false, "error": "denied"})),
            Err("denied".to_string())
        );
        assert!(setup_outcome(&json!({"success": false})).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn reads_this_windows_from_the_registry() {
        let v = windows_version().expect("the registry names this Windows");
        assert!(v.build >= 10240, "{v:?}");
        assert!(!v.product.is_empty());
    }
}
