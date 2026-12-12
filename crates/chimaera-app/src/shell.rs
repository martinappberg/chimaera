//! The native shell: app-global state plus the Tauri `Builder` that wires it
//! all together. The module is split into three seams behind this root:
//!
//! - [`commands`] — the IPC command surface the daemon-served UI calls
//!   (`web-ui/src/lib/native.ts` is the other half; change command and event
//!   names in lockstep).
//! - [`connect`] — the connect-flight state machine (one coalesced ssh attempt
//!   per host) and the host-row wire vocabulary.
//! - [`restore`] — opening UI windows, the live-tunnel health monitor, and
//!   reopening the persisted window set at launch.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use chimaera_remote::Tunnel;
use tauri::ipc::CapabilityBuilder;
use tauri::{AppHandle, Manager};

use crate::daemon::LocalDaemon;
use crate::windows::{WindowRecord, WindowRegistry};

mod cluster;
mod commands;
mod connect;
mod drag;
#[cfg(target_os = "macos")]
mod mission_control;
mod native_view;
pub(crate) mod notices;
mod office;
#[cfg(target_os = "macos")]
mod print_frame;
mod restore;
#[cfg(test)]
mod surface_tests;
pub(crate) mod title_bar;
mod unsaved;
#[cfg(windows)]
mod webview_drop;

pub use restore::open_ui_window;

/// Permissions exposed to a daemon-served workbench window. These grants are
/// installed at runtime for one volatile window label and one exact loopback
/// origin; the app has no static capability.
///
/// Exactly what the web UI and Tauri's injected drag-region script call —
/// never `core:default`: remote hosts' pages hold these grants too, and the
/// default set would hand them local PNG reads (`core:image`), the app menu
/// and tray (`core:menu`, `core:tray`) and forged shell events
/// (`core:event:allow-emit*`) into other windows.
pub(crate) const DAEMON_UI_CORE_PERMISSIONS: &[&str] = &[
    "core:event:allow-listen",
    "core:event:allow-unlisten",
    "core:window:allow-close",
    "core:window:allow-start-dragging",
    "core:window:allow-internal-toggle-maximize",
    "core:window:allow-set-title",
];

/// Debug builds only: the devtools shortcut script Tauri injects there calls
/// this (release builds have no devtools to toggle).
pub(crate) const DAEMON_UI_DEBUG_PERMISSIONS: &[&str] = if cfg!(debug_assertions) {
    &["core:webview:allow-internal-toggle-devtools"]
} else {
    &[]
};

static DAEMON_CAPABILITY_SEQ: AtomicU64 = AtomicU64::new(0);
/// Unique ids for test notifications (each must be a new alert, not a
/// replacement of the last one).
static TEST_NOTIFICATION_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) fn next_test_notification_id() -> u64 {
    TEST_NOTIFICATION_SEQ.fetch_add(1, Ordering::Relaxed)
}
/// Forces same-origin Home re-homes to be full document navigations instead
/// of hash-only changes (which do not rerun the SPA's scope bootstrap).
static HOME_NAV_SEQ: AtomicU64 = AtomicU64::new(0);

/// A connect attempt's shared outcome: `None` while in flight, then the
/// result. Joiners wait on this instead of racing their own ssh — see
/// `do_connect`.
type ConnectFlight = tokio::sync::watch::Receiver<Option<Result<(), String>>>;

/// App-global shell state.
pub struct Shell {
    /// The local daemon (mutable: the update affordance replaces it).
    pub local: Mutex<LocalDaemon>,
    /// Live tunnels by host alias.
    tunnels: tokio::sync::Mutex<HashMap<String, Tunnel>>,
    /// Tunnels that still have an owned forward but missed enough
    /// end-to-end probes to be considered down. Keeping this separate from
    /// `tunnels` lets reconnect do one final proof before teardown while
    /// `list_hosts` remains honest in a home-only window.
    unhealthy_tunnels: Mutex<HashSet<String>>,
    /// Aliases whose tunnel the monitor confirmed down and no connect has
    /// since proven — the "possibly a wedged ControlMaster" verdict. Unlike
    /// `unhealthy_tunnels` it is NOT pruned when the tunnel goes away: a
    /// retry after a failed flight must still clear the master, and a fresh
    /// process (launch restore) starts empty while ControlPersist keeps a
    /// wedged master alive for 10 m — `run_flight` covers that by also
    /// checking whenever it has no live tunnel at all. Cleared only by a
    /// successful publish or the user disconnecting/forgetting the host.
    wedge_suspects: Mutex<HashSet<String>>,
    /// The hosts.json entry each connected alias was last stamped with, so
    /// publishing a connect (joiners, healthy-tunnel reuse) never reloads
    /// the file.
    host_entries: Mutex<HashMap<String, chimaera_remote::hosts::HostEntry>>,
    /// Live tunnels to cluster workspace jobs, keyed `"{alias}#job{job_id}"`.
    /// Separate from `tunnels`: a job tunnel is its own type with its own
    /// ladder and a walltime-bounded lifetime.
    compute_tunnels: tokio::sync::Mutex<HashMap<String, chimaera_remote::ComputeTunnel>>,
    /// Per-cluster state of this process (see `cluster::ClusterLive`): what
    /// the last connect found, running workspaces' endpoints (kept here so
    /// no page ever sees a port or token), the notification diff.
    clusters: Mutex<HashMap<String, cluster::ClusterLive>>,
    /// Attached jobs (partitions that take only interactive jobs), held in the
    /// foreground by this app; quitting ends them (`cluster::end_attached_jobs`).
    attached_jobs: Mutex<HashMap<(String, String), cluster::Attached>>,
    /// Open login-node terminal windows: stable window id → their session on
    /// the local daemon, ended when the window goes (`cluster::
    /// terminal_window_closed`).
    terminal_windows: Mutex<HashMap<String, String>>,
    /// Composite keys mid-connect: one tunnel build per job at a time (a
    /// click storm must not race N tunnel builds — seen on first live use).
    compute_connecting: Mutex<std::collections::HashSet<String>>,
    /// In-flight connect per alias. One flight owns the ssh; every other
    /// caller (other windows' reconnects, the home screen, startup restore)
    /// awaits its outcome — so a drop never fans out into an auth-prompt
    /// stampede, and a click during a stuck attempt joins it instead of
    /// bouncing with an error.
    connecting: Mutex<HashMap<String, ConnectFlight>>,
    /// What each open window currently shows, keyed by window label. Drives
    /// focus-existing (open the same workspace → raise its window instead of a
    /// duplicate). The SPA reports its own scope because it swaps `ws`
    /// client-side without a shell round-trip.
    windows: Mutex<HashMap<String, WindowScope>>,
    /// Most recently focused native window. macOS clears every window's
    /// focused flag when the application deactivates, so Dock reopen and a
    /// repeated launch need this label to restore the prior frontmost window.
    last_focused_window: Mutex<Option<String>>,
    /// Serializes every check/create/reclaim handoff for the singleton local
    /// Home. IPC commands can arrive concurrently, so inspecting `windows`,
    /// retiring an older launcher, and claiming or opening its replacement
    /// must share this gate or expose a narrow duplicate-window race.
    home_opening: Mutex<()>,
    /// Serializes Home navigation from scope validation through the
    /// `navigation_pending` transition. Two host clicks may arrive through
    /// concurrent IPC commands; only the first may authorize and stage a
    /// destination for the singleton launcher.
    home_navigation: Mutex<()>,
    /// The only loopback port each daemon window may navigate to right now.
    /// Runtime ACLs are additive, so this guard also makes an origin granted
    /// before a reconnect unusable if its port is later recycled.
    allowed_daemon_ports: Mutex<HashMap<String, u16>>,
    /// The persisted window set (windows.json) — what the next launch reopens.
    registry: Mutex<WindowRegistry>,
    /// Last confirmed first-paint palette per host. Unlike web storage this
    /// survives volatile daemon/tunnel ports and app restarts.
    appearance: Mutex<crate::appearance::AppearanceCache>,
    /// Set once a quit is going ahead (after the unsaved-edits guard let it
    /// through): window teardown during quit must NOT remove records from the
    /// registry, or quitting would forget every window.
    quitting: AtomicBool,
    /// Set by the first [`quit_teardown`]: the Windows update's exit runs it
    /// from the updater's hook, and nothing may run it twice.
    torn_down: AtomicBool,
    /// The last destroyed workbench needs a local Home before automatic exit.
    /// Consumed only by the runtime's last-window exit, never explicit Quit.
    last_close_needs_home: AtomicBool,
    /// Each window's unsaved-file count and the close/quit prompts it is
    /// answering (see `unsaved`).
    unsaved: Mutex<unsaved::Guard>,
    /// Live cross-window drags: source label → the sibling its pointer
    /// currently hovers (None over desktop). Entries live for one drag;
    /// `done_drags` is what fences late per-frame updates, so the entry
    /// itself needs no id.
    drags: Mutex<HashMap<String, Option<String>>>,
    /// Highest drag id per source already ENDED by a drop or cancel. An
    /// in-flight rAF `drag_track` that lands after its drag ended must not
    /// re-insert the entry and re-light a target the cancel just cleared.
    done_drags: Mutex<HashMap<String, u64>>,
    /// Adopt transfers awaiting the target window's ack. The source removes
    /// its tabs only when the ok-ack comes back through here.
    transfers: Mutex<HashMap<u64, Transfer>>,
    /// Window labels, most-recently-focused first. The drag hit-test's
    /// tie-break for overlapping windows — the windowing API exposes no
    /// z-order, and recency is the closest observable proxy.
    focus_order: Mutex<Vec<String>>,
}

/// One in-flight cross-window tab move (drag drop or menu adopt).
struct Transfer {
    source: String,
    target: String,
    started: std::time::Instant,
}

/// Forget transfers old enough that both sides have given up (the source
/// toasts at 2s and stops listening at 10s — see crossWindow.ts).
const TRANSFER_TTL: Duration = Duration::from_secs(15);

/// The (host, workspace) a window is showing. `alias` None = the local
/// daemon; `ws` None = the home screen. `stable_id` is the window's
/// registry/view-state identity — unlike the volatile Tauri label, it
/// survives app restarts.
#[derive(Clone, PartialEq)]
pub struct WindowScope {
    pub alias: Option<String>,
    pub ws: Option<String>,
    pub stable_id: String,
    /// This is the singleton launcher window, even while it temporarily
    /// browses a remote host. Opening a workspace promotes it into an ordinary
    /// restorable workspace window, leaving the next New Window free to create
    /// a fresh Home launcher.
    home_hub: bool,
    /// Shell-owned askpass identity. This is separate from `alias`: compute
    /// windows use a composite alias for focus/liveness, but authenticate
    /// through their explicitly recorded login host. Keeping the two facts
    /// separate prevents ordinary aliases that happen to contain `#job` from
    /// inheriting another host's prompts.
    askpass_scope: AskpassScope,
    /// Human name for the tray's window list ("Home", or the workspace name),
    /// reported by the SPA alongside the scope so the tray never has to read the
    /// racy OS titlebar. Empty until the first scope report lands.
    pub label: String,
    /// Destination metadata is installed before `window.navigate`, but its
    /// askpass privilege stays disabled until the new document starts. This
    /// prevents the unloading origin from borrowing the destination's scope.
    navigation_pending: bool,
    /// A solo window born by tearing a pane out of another window (its blob
    /// carries `dt:1`). Excluded from focus-existing raises — "open this
    /// workspace" must land on the real workspace window, never a torn-off
    /// pane that happens to share its scope. Set-only: the shell sets it at
    /// creation, the SPA may re-assert it after a restart restore, and
    /// nothing clears it.
    pub detached: bool,
    /// Session ids on screen in this window (each pane's active tab),
    /// reported by the page. A notice about one of these is not posted while
    /// this window has focus — the user is already looking at it. (A
    /// non-detached window also covers its workspace's hidden tabs: see
    /// `notices::covers`.)
    pub(crate) visible: Vec<String>,
}

#[derive(Clone, PartialEq)]
enum AskpassScope {
    None,
    Fallback,
    Host(String),
}

/// Whether a shell-owned window may observe or resolve an askpass prompt.
/// A local window currently at Home, or created there, is the cross-host
/// fallback. Host-scoped windows match only their explicitly registered login
/// alias; no authorization is inferred from the window's display alias.
fn askpass_scope_matches(scope: &AskpassScope, prompt_alias: Option<&str>) -> bool {
    match scope {
        AskpassScope::None => false,
        AskpassScope::Fallback => true,
        AskpassScope::Host(alias) => prompt_alias.is_some_and(|prompt| prompt == alias),
    }
}

impl WindowScope {
    pub(crate) fn new(alias: Option<String>, ws: Option<String>, stable_id: String) -> Self {
        let askpass_scope = match &alias {
            Some(alias) => AskpassScope::Host(alias.clone()),
            None if ws.is_none() => AskpassScope::Fallback,
            None => AskpassScope::None,
        };
        Self {
            alias,
            ws,
            stable_id,
            home_hub: askpass_scope == AskpassScope::Fallback,
            askpass_scope,
            label: String::new(),
            navigation_pending: false,
            detached: false,
            visible: Vec::new(),
        }
    }

    /// The scope of a detached (torn-off) solo window: same host/askpass
    /// facts as `new`, but flagged so focus-existing never raises it.
    pub(crate) fn new_detached(
        alias: Option<String>,
        ws: Option<String>,
        stable_id: String,
    ) -> Self {
        Self {
            detached: true,
            ..Self::new(alias, ws, stable_id)
        }
    }

    /// A compute window is keyed by its per-job tunnel alias while ssh still
    /// authenticates through the login host. Both identities come from the
    /// shell's typed connect state; neither is parsed from the other.
    pub(crate) fn new_compute(
        alias: String,
        login_alias: String,
        ws: Option<String>,
        stable_id: String,
    ) -> Self {
        Self {
            alias: Some(alias),
            ws,
            stable_id,
            home_hub: false,
            askpass_scope: AskpassScope::Host(login_alias),
            label: String::new(),
            navigation_pending: false,
            detached: false,
            visible: Vec::new(),
        }
    }

    /// A compute window's login host (its `alias` is then the per-job tunnel
    /// key). From the typed scope `new_compute` recorded, never parsed.
    pub(crate) fn compute_login(&self) -> Option<&str> {
        match &self.askpass_scope {
            AskpassScope::Host(login) if self.alias.as_deref() != Some(login.as_str()) => {
                Some(login)
            }
            _ => None,
        }
    }

    pub(crate) fn allows_askpass(&self, prompt_alias: Option<&str>) -> bool {
        askpass_scope_matches(&self.askpass_scope, prompt_alias)
    }

    /// Stable host identity for shell-owned per-host caches. Compute windows
    /// display a composite job alias but authenticate through (and inherit
    /// appearance from) their login host.
    pub(crate) fn appearance_alias(&self) -> Option<&str> {
        match &self.askpass_scope {
            AskpassScope::Host(alias) => Some(alias),
            AskpassScope::None | AskpassScope::Fallback => None,
        }
    }

    pub(crate) fn navigation_pending(&self) -> bool {
        self.navigation_pending
    }

    /// Apply a shell-owned Home navigation. The unused launcher is a broad
    /// askpass fallback only while it is on the local Home screen: a remote
    /// detail page may observe prompts for that host and no other, and entering
    /// any workspace consumes the launcher altogether.
    fn begin_home_navigation(&mut self, alias: Option<String>, ws: Option<String>, label: String) {
        self.alias = alias;
        self.ws = ws;
        self.label = label;
        self.home_hub = self.ws.is_none();
        self.askpass_scope = AskpassScope::None;
        self.navigation_pending = true;
    }

    /// Activate the destination's prompt scope at page-start, after the old
    /// document has gone but before the new document's scripts run.
    fn complete_home_navigation(&mut self) {
        if !self.navigation_pending {
            return;
        }
        self.navigation_pending = false;
        self.askpass_scope = match &self.alias {
            Some(alias) => AskpassScope::Host(alias.clone()),
            None if self.home_hub => AskpassScope::Fallback,
            None => AskpassScope::None,
        };
    }

    /// Retire an older unused launcher before another local Home reclaims the
    /// singleton identity. The window is closed immediately afterwards; scope
    /// narrowing first prevents even that short teardown interval from
    /// retaining broad fallback askpass access.
    fn relinquish_home(&mut self) {
        self.home_hub = false;
        self.navigation_pending = false;
        self.askpass_scope = self
            .alias
            .clone()
            .map_or(AskpassScope::None, AskpassScope::Host);
    }

    /// Apply the SPA's current route. Entering a workspace consumes the Home
    /// launcher: it becomes a normal window and its broad startup-askpass
    /// fallback narrows to this window's already shell-authorized host. If a
    /// promoted local workspace later disappears, its now-empty window can
    /// become the launcher again instead of making New Window create a second
    /// Home.
    pub(crate) fn report_page_scope(&mut self, ws: Option<String>, label: String) {
        // A torn-off solo window is never a Home surface: reporting an empty
        // scope (its workspace vanished) must not hand it the hub identity or
        // the cross-host askpass Fallback — the page keeps only ws/label.
        if self.detached {
            self.ws = ws;
            self.label = label;
            return;
        }
        if self.alias.is_none() && ws.is_none() {
            self.home_hub = true;
            self.askpass_scope = AskpassScope::Fallback;
        } else if self.home_hub && ws.is_some() {
            self.home_hub = false;
            self.askpass_scope = self
                .alias
                .clone()
                .map_or(AskpassScope::None, AskpassScope::Host);
        }
        self.ws = ws;
        self.label = label;
    }
}

impl Shell {
    /// Immutable shell-registered scope for one volatile Tauri window label.
    pub(crate) fn window_scope(&self, label: &str) -> Option<WindowScope> {
        lock(&self.windows).get(label).cloned()
    }

    /// Window labels allowed to receive a prompt event. Event delivery must
    /// enforce the same boundary as list/answer commands: a daemon page can
    /// subscribe to raw Tauri events without going through the Svelte modal.
    pub(crate) fn askpass_targets(&self, prompt_alias: Option<&str>) -> Vec<String> {
        lock(&self.windows)
            .iter()
            .filter(|(_, scope)| scope.allows_askpass(prompt_alias))
            .map(|(label, _)| label.clone())
            .collect()
    }
}

// --- event delivery to one window -------------------------------------------
//
// Tauri's `emit_to(label, …)` does NOT confine delivery to that label: its
// JS fan-out visits every webview and fires every listener registered with
// target `Any` — which is what the global `__TAURI__.event.listen` registers
// (tauri `event/listener.rs`, `match_any_or_filter`). Any daemon page, a
// remote host's included, could therefore read another window's token-bearing
// event. `deliver_to` instead evaluates Tauri's own dispatch inside the one
// target webview, so other webviews never see the payload at all.

/// Tauri's per-webview listener table and dispatch function (tauri
/// `event/listener.rs`, `event/mod.rs`); `surface_tests` pins both against
/// the locked tauri source so an upgrade that renames them fails a test
/// instead of silently dropping events.
pub(crate) const TAURI_JS_LISTENERS: &str = "__internal_unstable_listeners_object_id__";
pub(crate) const TAURI_JS_DISPATCH: &str = "__internal_unstable_listeners_function_id__";

/// The script that runs every `event` listener this one document registered,
/// with `payload` (already JSON). Listener ids are the table's own property
/// names (non-enumerable, hence `getOwnPropertyNames`). Tauri's unlisten only
/// unregisters the callback and leaves the table entry, so an entry whose
/// callback is gone is deleted here rather than dispatched (each would log
/// "Couldn't find callback id", and the table would grow per listen cycle).
fn dispatch_script(event: &str, payload_json: &str) -> String {
    let event = serde_json::Value::from(event).to_string();
    format!(
        "(function(){{var t=window['{TAURI_JS_LISTENERS}'];var f=window['{TAURI_JS_DISPATCH}'];\
         var l=t&&t[{event}];if(!f||!l)return;\
         var i=window.__TAURI_INTERNALS__;var c=i&&i.callbacks;\
         var ids=Object.getOwnPropertyNames(l).map(Number).filter(function(id){{\
         var e=l[id];if(c&&typeof c.has==='function'&&e&&!c.has(e.handlerId)){{delete l[id];return false}}\
         return true}});\
         if(ids.length)f({{event:{event},payload:{payload_json}}},ids)}})()"
    )
}

/// Deliver `event` to the listeners of exactly one window. A missing window
/// is not an error: it closed between the target pick and the send.
pub(crate) fn deliver_to<T: serde::Serialize + ?Sized>(
    app: &AppHandle,
    label: &str,
    event: &str,
    payload: &T,
) -> Result<(), String> {
    let Some(window) = app.get_webview_window(label) else {
        return Ok(());
    };
    let payload = serde_json::to_string(payload).map_err(|e| e.to_string())?;
    window
        .eval(dispatch_script(event, &payload))
        .map_err(|e| e.to_string())
}

/// Who receives a host's status event: `(full, public)` labels. `full` (the
/// copy that may carry the host's token) goes only to windows registered on
/// exactly `alias`; `public` (tokenless) goes to local windows and to the
/// Home hub wherever it is browsing, so host rows stay live. Another host's
/// window gets neither. A window mid-navigation still runs its OLD document,
/// so it never gets the full copy.
pub(crate) fn host_event_targets(
    windows: &HashMap<String, WindowScope>,
    alias: &str,
) -> (Vec<String>, Vec<String>) {
    let mut full = Vec::new();
    let mut public = Vec::new();
    for (label, scope) in windows {
        let own = scope.alias.as_deref() == Some(alias);
        if own && !scope.navigation_pending {
            full.push(label.clone());
        } else if own || scope.alias.is_none() || scope.home_hub {
            public.push(label.clone());
        }
    }
    full.sort();
    public.sort();
    (full, public)
}

/// Send a host-scoped event (C2): `full` to that host's own windows, `public`
/// (when given) to local windows and the Home hub, nothing anywhere else.
pub(crate) fn emit_host_scoped<T: serde::Serialize + Clone>(
    app: &AppHandle,
    event: &str,
    alias: &str,
    full: T,
    public: Option<T>,
) {
    let Some(shell) = app.try_state::<Shell>() else {
        return;
    };
    let (full_labels, public_labels) = host_event_targets(&lock(&shell.windows), alias);
    for label in full_labels {
        if let Err(error) = deliver_to(app, &label, event, &full) {
            tracing::warn!(%error, window = label, event, "could not deliver host event");
        }
    }
    let Some(public) = public else {
        return;
    };
    for label in public_labels {
        if let Err(error) = deliver_to(app, &label, event, &public) {
            tracing::warn!(%error, window = label, event, "could not deliver host event");
        }
    }
}

/// Events for the local daemon's windows only (`alias` None, not mid-
/// navigation): the local daemon's token rides `local-daemon-updated`.
pub(crate) fn local_event_targets(windows: &HashMap<String, WindowScope>) -> Vec<String> {
    let mut labels: Vec<String> = windows
        .iter()
        .filter(|(_, scope)| caller_is_local(scope))
        .map(|(label, _)| label.clone())
        .collect();
    labels.sort();
    labels
}

// --- caller authority (C3) ----------------------------------------------------
//
// Every daemon window holds the same command grants, remote hosts' pages
// included, so a command that names a host must check that the CALLER may act
// on it. The caller is the shell-registered scope of the invoking window's
// label, never anything the page says about itself.

/// Whether a window may act on `alias` (None = the local daemon). A local
/// window may target any host; a remote window only its own alias; a compute
/// (job) window its composite alias and its login host. A window that is
/// mid-navigation still runs its old document and may target nothing.
pub(crate) fn caller_may_target(scope: &WindowScope, alias: Option<&str>) -> bool {
    if scope.navigation_pending {
        return false;
    }
    match scope.alias.as_deref() {
        None => true,
        Some(own) => alias == Some(own) || (alias.is_some() && alias == scope.appearance_alias()),
    }
}

/// Whether a window is on this machine's daemon (host and update management,
/// local file hand-offs).
pub(crate) fn caller_is_local(scope: &WindowScope) -> bool {
    scope.alias.is_none() && !scope.navigation_pending
}

fn caller_scope(app: &AppHandle, caller_label: &str) -> Result<WindowScope, String> {
    app.try_state::<Shell>()
        .and_then(|shell| shell.window_scope(caller_label))
        .ok_or_else(|| "this window is not registered".to_string())
}

/// C3: refuse unless the calling window may act on `alias` (None = local).
pub(crate) fn require_target(
    app: &AppHandle,
    caller_label: &str,
    alias: Option<&str>,
) -> Result<(), String> {
    if caller_may_target(&caller_scope(app, caller_label)?, alias) {
        Ok(())
    } else {
        Err(format!(
            "this window cannot act on {}",
            alias.unwrap_or("this machine")
        ))
    }
}

/// C3: refuse unless the calling window is on this machine's daemon.
pub(crate) fn require_local(app: &AppHandle, caller_label: &str) -> Result<(), String> {
    if caller_is_local(&caller_scope(app, caller_label)?) {
        Ok(())
    } else {
        Err("only a window on this machine can do that".to_string())
    }
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A blocking JSON request to the daemon on loopback `port` (the local one,
/// or a remote one through its tunnel), bounded by `timeout`. A non-2xx
/// answer is an error carrying the daemon's own `error` text. `body` is
/// sent only with `POST`.
pub(super) fn daemon_api(
    port: u16,
    token: &str,
    method: &str,
    path: &str,
    body: serde_json::Value,
    timeout: Duration,
) -> Result<serde_json::Value, String> {
    let url = format!("http://127.0.0.1:{port}{path}");
    let agent = crate::http::agent();
    let auth = format!("Bearer {token}");
    let timeout = Some(timeout);
    let sent = match method {
        "POST" => agent
            .post(&url)
            .header("Authorization", &auth)
            .config()
            .timeout_global(timeout)
            .http_status_as_error(false)
            .build()
            .send_json(body),
        "GET" | "DELETE" => {
            let request = if method == "GET" {
                agent.get(&url)
            } else {
                agent.delete(&url)
            };
            request
                .header("Authorization", &auth)
                .config()
                .timeout_global(timeout)
                .http_status_as_error(false)
                .build()
                .call()
        }
        _ => return Err(format!("unsupported method {method}")),
    };
    let mut response = sent.map_err(|e| format!("the daemon didn't answer: {e}"))?;
    let status = response.status();
    let text = response
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("the daemon's answer was unreadable: {e}"))?;
    let v: serde_json::Value = serde_json::from_str(&text).unwrap_or(serde_json::json!({}));
    if !status.is_success() {
        return Err(v
            .get("error")
            .and_then(|e| e.as_str())
            .map(str::to_string)
            .unwrap_or_else(|| format!("the daemon answered HTTP {}", status.as_u16())));
    }
    Ok(v)
}

/// The daemon's registered workspaces (`GET /api/v1/workspaces`), as
/// [`daemon_api`].
pub(super) fn daemon_workspaces(
    port: u16,
    token: &str,
    timeout: Duration,
) -> Result<serde_json::Value, String> {
    daemon_api(
        port,
        token,
        "GET",
        "/api/v1/workspaces",
        serde_json::Value::Null,
        timeout,
    )
}

/// Grant one daemon window the shell bridge on one exact loopback origin and
/// make that origin its sole navigation target. The capability identifier is
/// always fresh because Tauri's runtime authority is additive and rejects an
/// identifier collision.
pub(super) fn authorize_daemon_origin(
    app: &AppHandle,
    window_label: &str,
    port: u16,
) -> tauri::Result<()> {
    let shell = app.state::<Shell>();
    if lock(&shell.allowed_daemon_ports).get(window_label) == Some(&port) {
        return Ok(());
    }

    let sequence = DAEMON_CAPABILITY_SEQ.fetch_add(1, Ordering::Relaxed);
    // Scoped to the window's own web view (a `WebviewWindow`'s web view
    // shares its label), not the whole window: Tauri grants a window-scoped
    // capability to every web view in it. Defence in depth — pane views
    // (`native_view.rs`) are plain WKWebViews with no IPC at all, but any
    // future Tauri web view added to a window must not inherit the grants.
    let mut capability = CapabilityBuilder::new(format!("daemon-ui-{window_label}-{sequence}"))
        .webview(window_label)
        .local(false)
        .remote(format!("http://127.0.0.1:{port}/*"));
    for permission in DAEMON_UI_CORE_PERMISSIONS
        .iter()
        .chain(DAEMON_UI_DEBUG_PERMISSIONS)
    {
        capability = capability.permission(*permission);
    }
    for command in crate::command_manifest::DAEMON_UI_COMMANDS {
        capability = capability.permission(format!("allow-{}", command.replace('_', "-")));
    }
    app.add_capability(capability)?;
    lock(&shell.allowed_daemon_ports).insert(window_label.to_string(), port);
    Ok(())
}

/// Authorize a moved daemon origin for every open window in the matching
/// scope before broadcasting the event that makes those windows navigate.
pub(super) fn authorize_scope_origin(
    app: &AppHandle,
    scope_alias: Option<&str>,
    port: u16,
) -> tauri::Result<()> {
    let shell = app.state::<Shell>();
    let labels: Vec<String> = lock(&shell.windows)
        .iter()
        .filter(|(_, scope)| scope.alias.as_deref() == scope_alias)
        .map(|(label, _)| label.clone())
        .collect();
    for label in labels {
        authorize_daemon_origin(app, &label, port)?;
    }
    Ok(())
}

pub(super) fn daemon_navigation_allowed(app: &AppHandle, label: &str, url: &tauri::Url) -> bool {
    let Some(shell) = app.try_state::<Shell>() else {
        return false;
    };
    let port = lock(&shell.allowed_daemon_ports).get(label).copied();
    daemon_origin_matches(port, url)
}

/// Whether `url` is an app origin of window `label`'s daemon: a proxied
/// app on `http://<label>.localhost:<that daemon's port>` (the daemon's
/// `proxy::app_origin`). Pane views and the browser pane's frame load these;
/// the window's own page never does, and no IPC is ever granted to one
/// (`authorize_daemon_origin` names `127.0.0.1` only).
pub(super) fn app_navigation_allowed(app: &AppHandle, label: &str, url: &tauri::Url) -> bool {
    let Some(shell) = app.try_state::<Shell>() else {
        return false;
    };
    let port = lock(&shell.allowed_daemon_ports).get(label).copied();
    app_origin_matches(port, url)
}

/// `http://a<24 hex>.localhost:<port>/…`, nothing else: no userinfo, no other
/// scheme or port, no deeper or shallower name.
pub(super) fn app_origin_matches(port: Option<u16>, url: &tauri::Url) -> bool {
    let label_ok = |label: &str| {
        label.len() == 25
            && label.starts_with('a')
            && label[1..]
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    url.scheme() == "http"
        && url.username().is_empty()
        && url.password().is_none()
        && port.is_some()
        && url.port() == port
        && url
            .host_str()
            .and_then(|h| h.strip_suffix(".localhost"))
            .is_some_and(label_ok)
}

fn daemon_origin_matches(port: Option<u16>, url: &tauri::Url) -> bool {
    url.scheme() == "http"
        && url.host_str() == Some("127.0.0.1")
        && url.username().is_empty()
        && url.password().is_none()
        && url.port() == port
}

/// An iframe's inline document (`<iframe srcdoc>`: the slides view, slide
/// embeds, the live HTML preview, notebook HTML output). WebKit asks the
/// navigation policy for subframes too and the guard sees only the URL, so
/// without this every srcdoc frame is cancelled and draws blank. `about:srcdoc`
/// can only ever name an iframe's own document, never a top-level page, so
/// admitting it still keeps the main frame on the daemon origin.
pub(super) fn is_srcdoc_frame(url: &tauri::Url) -> bool {
    url.scheme() == "about" && url.path() == "srcdoc"
}

/// The open windows for the tray's window list: `(window label, display
/// name)`, restricted to windows that still exist. The name is the SPA-reported
/// `label` (workspace name / "Home"); a window not yet mounted falls back to
/// "Home" (home screen) or "Loading…" (a workspace still resolving its name) —
/// never the generic OS title. Ordering is left to the caller.
pub(crate) fn tray_windows(app: &AppHandle) -> Vec<(String, String)> {
    let Some(shell) = app.try_state::<Shell>() else {
        return Vec::new();
    };
    let live: HashSet<String> = app.webview_windows().into_keys().collect();
    let windows = lock(&shell.windows);
    let out = windows
        .iter()
        .filter(|(label, _)| live.contains(*label))
        .map(|(label, scope)| {
            let name = if !scope.label.is_empty() {
                scope.label.clone()
            } else if scope.ws.is_none() {
                "Home".to_string()
            } else {
                "Loading…".to_string()
            };
            (label.clone(), name)
        })
        .collect();
    drop(windows);
    out
}

/// Explicit quit (menu / tray / ⌘Q). Windows with unsaved edits are asked
/// first (`unsaved`); a quit they hold is finished by `finish_quit` once the
/// last of them lets go, or dropped when one cancels.
pub(crate) fn request_quit(app: &AppHandle) {
    if let Some(shell) = app.try_state::<Shell>() {
        // An exit is already under way (Tauri delivers a tray menu event to
        // BOTH the tray's own handler and the global app handler).
        if shell.quitting.load(Ordering::Relaxed) {
            return;
        }
        if !unsaved::quit_may_proceed(app) {
            return;
        }
    }
    finish_quit(app);
}

/// Exit now, nothing left to ask: flag `quitting` BEFORE exiting so each
/// window's `Destroyed` keeps it in the registry for the next launch (the
/// flag is what tells "the user quit" from "the user closed the last window").
pub(crate) fn finish_quit(app: &AppHandle) {
    if let Some(shell) = app.try_state::<Shell>() {
        // Idempotent: do the exit once however many paths arrive here.
        if shell.quitting.swap(true, Ordering::Relaxed) {
            return;
        }
        lock(&shell.registry).save_if_dirty();
    }
    app.exit(0);
}

/// Quit through [`finish_quit`] on SIGTERM or SIGHUP, which otherwise end the
/// process at once: no window set saved, no `quit_teardown` for its attached
/// jobs, tunnels and relays. A Linux logout or shutdown ends a GUI app with
/// SIGTERM (macOS asks through `terminate:` first, see `unsaved`; Windows
/// through `WM_ENDSESSION`, which tao turns into `RunEvent::Exit`). Nobody is
/// there to answer an unsaved-edits prompt, so this does not ask.
///
/// A second SIGTERM or SIGHUP ends the process at once, as it would have
/// without this handler: a teardown that hangs must not leave a process that
/// no polite signal can end any more.
#[cfg(unix)]
fn quit_on_signal(app: &AppHandle) {
    use tokio::signal::unix::{signal, SignalKind};
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let (Ok(mut term), Ok(mut hup)) = (
            signal(SignalKind::terminate()),
            signal(SignalKind::hangup()),
        ) else {
            tracing::warn!(
                "no SIGTERM/SIGHUP handler: a logout will end the app without its quit teardown"
            );
            return;
        };
        let mut quitting = false;
        loop {
            let (what, number) = tokio::select! {
                _ = term.recv() => ("SIGTERM", nix::libc::SIGTERM),
                _ = hup.recv() => ("SIGHUP", nix::libc::SIGHUP),
            };
            if quitting {
                tracing::warn!(signal = what, "a second signal while quitting; exiting now");
                std::process::exit(128 + number);
            }
            quitting = true;
            tracing::info!(signal = what, "quitting on a signal");
            finish_quit(&app);
        }
    });
}

/// Activate the app the way a macOS app conventionally answers a Dock click
/// or a repeated launch — never by un-minimizing the whole window set:
///
/// - some window is on screen → leave the set alone. A Dock click's own
///   AppKit activation already brings every visible window forward
///   (`dock_click`); a repeated launch gets no such activation, so it focuses
///   the most recently used on-screen window.
/// - every window is minimized or hidden → restore ONLY the most recently
///   used one; the rest stay in the Dock where the user put them.
/// - no window at all (a repeated launch racing startup; closing the last
///   Home window quits the app) → open Home.
pub(crate) fn activate_app(app: &AppHandle, dock_click: bool) {
    let windows: Vec<_> = app.webview_windows().into_values().collect();
    let on_screen = |w: &tauri::WebviewWindow| {
        w.is_visible().unwrap_or(false) && !w.is_minimized().unwrap_or(false)
    };
    let any_on_screen = windows.iter().any(on_screen);
    if any_on_screen && dock_click {
        return;
    }
    // A ⌘H-hidden app has no window on screen: unhide it as a whole (the
    // way the user hid it) before picking a window to restore.
    #[cfg(target_os = "macos")]
    if !any_on_screen {
        let _ = app.show();
    }
    if windows.is_empty() {
        if app.try_state::<Shell>().is_some() {
            if let Err(e) = show_local_home(app, None) {
                tracing::warn!("could not open Home on activation: {e}");
            }
        }
        return;
    }
    let recent = most_recent_window(app, &windows, |w| !any_on_screen || on_screen(w));
    if let Some(window) = recent {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// The most recently focused window among `windows` that passes `eligible`,
/// by the shell's focus-recency order; unfocused-since-launch windows fall
/// back to the Home launcher, then label order.
fn most_recent_window<'a>(
    app: &AppHandle,
    windows: &'a [tauri::WebviewWindow],
    eligible: impl Fn(&tauri::WebviewWindow) -> bool,
) -> Option<&'a tauri::WebviewWindow> {
    let by_label = |label: &str| windows.iter().find(|w| w.label() == label && eligible(w));
    if let Some(shell) = app.try_state::<Shell>() {
        let order = lock(&shell.focus_order).clone();
        if let Some(w) = order.iter().find_map(|label| by_label(label)) {
            return Some(w);
        }
        let hub = lock(&shell.windows)
            .iter()
            .find(|(_, scope)| scope.home_hub)
            .map(|(label, _)| label.clone());
        if let Some(w) = hub.as_deref().and_then(by_label) {
            return Some(w);
        }
    }
    windows
        .iter()
        .filter(|w| eligible(w))
        .max_by(|a, b| a.label().cmp(b.label()))
}

/// The window to flash for attention (Windows' taskbar, where macOS bounces
/// its Dock icon): the most recently focused one that has a taskbar button.
#[cfg(windows)]
pub(crate) fn attention_window(app: &AppHandle) -> Option<tauri::WebviewWindow> {
    let windows: Vec<_> = app.webview_windows().into_values().collect();
    most_recent_window(app, &windows, |w| w.is_visible().unwrap_or(false)).cloned()
}

/// Re-home the singleton navigation window onto the local daemon or one live
/// remote tunnel, optionally scoped to a workspace. Launcher/detail navigation
/// keeps the local Home record; entering a workspace promotes and persists the
/// window.
///
/// A Home hub can never contain an editable workspace: local workspace entry
/// is an SPA route that immediately consumes the hub, while cross-daemon entry
/// starts from a detail page with no workspace. That invariant is what makes
/// this document navigation safe from the workbench's unsaved-edit
/// `beforeunload` guard.
pub(crate) fn navigate_home_hub(
    app: &AppHandle,
    window: &tauri::WebviewWindow,
    port: u16,
    token: &str,
    alias: Option<String>,
    ws: Option<String>,
) -> tauri::Result<()> {
    let shell = app.state::<Shell>();
    let home_navigation = lock(&shell.home_navigation);
    let previous_scope = lock(&shell.windows)
        .get(window.label())
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("this window is not registered"))?;
    if !previous_scope.home_hub
        || previous_scope.ws.is_some()
        || previous_scope.navigation_pending()
    {
        return Err(anyhow::anyhow!("this window is not the Home navigation hub").into());
    }
    // Before Home became the singleton navigation hub, remote detail pages
    // were persisted as ordinary `(alias, None)` windows. Startup restore can
    // still bring one back while also creating the new local Home fallback.
    // Reuse that legacy surface instead of turning the hub into a duplicate;
    // leaving Home in place also preserves the app's New Window launcher.
    if let (Some(target_alias), None) = (alias.as_deref(), ws.as_ref()) {
        let legacy_label = {
            let windows = lock(&shell.windows);
            legacy_host_detail_label(&windows, target_alias, window.label())
        };
        if let Some(label) = legacy_label {
            if let Some(existing) = app.get_webview_window(&label) {
                existing.unminimize()?;
                existing.show()?;
                existing.set_focus()?;
                return Ok(());
            }
        }
    }
    // Don't unload a real prompt for another connection. An install or
    // tunnel check in progress might ask later, but has nothing to answer yet.
    if let Some(target_alias) = alias.as_deref() {
        let askpass = app.state::<crate::askpass::Askpass>();
        let pending_other = askpass
            .pending_scoped(&previous_scope)
            .into_iter()
            .find(|prompt| prompt.alias() != Some(target_alias))
            .map(|prompt| prompt.alias().map(str::to_string));
        if let Some(Some(owner)) = &pending_other {
            return Err(anyhow::anyhow!(
                "finish authentication for {owner} before opening {target_alias}"
            )
            .into());
        }
        if pending_other.is_some() {
            return Err(anyhow::anyhow!(
                "finish the pending SSH authentication before opening {target_alias}"
            )
            .into());
        }
        let keep_home = needs_ssh_fallback(
            &previous_scope,
            target_alias,
            lock(&shell.connecting).keys().map(String::as_str),
        );
        if keep_home {
            // Leave local Home available for later prompts. The destination
            // gets only its own host's scope, just like Cmd/Ctrl-click.
            drop(home_navigation);
            if let Some(label) = commands::find_by_scope(&shell.windows, &alias, &ws, None) {
                if let Some(existing) = app.get_webview_window(&label) {
                    existing.unminimize()?;
                    existing.show()?;
                    return existing.set_focus();
                }
            }
            return open_ui_window(app, port, token, &WindowRecord::new(alias, ws));
        }
    }
    let previous_port = lock(&shell.allowed_daemon_ports)
        .get(window.label())
        .copied();
    let stable_id = previous_scope.stable_id.clone();
    let appearance = lock(&shell.appearance).get(alias.as_deref());
    let mut url = restore::daemon_window_url(
        port,
        token,
        &previous_scope.stable_id,
        ws.as_deref(),
        alias.as_deref(),
        restore::WindowUrlKind::HomeHub,
        appearance.as_ref(),
    )?;
    url.query_pairs_mut().append_pair(
        "home-nav",
        &HOME_NAV_SEQ.fetch_add(1, Ordering::Relaxed).to_string(),
    );

    authorize_daemon_origin(app, window.label(), port)?;
    {
        let mut windows = lock(&shell.windows);
        let scope = windows
            .get_mut(window.label())
            .ok_or_else(|| anyhow::anyhow!("this window is not registered"))?;
        let label = match (&alias, &ws) {
            (None, None) => "Home".to_string(),
            (Some(host), None) => format!("{host} Home"),
            (Some(host), Some(_)) => format!("{host} Workbench"),
            (None, Some(_)) => "Workbench".to_string(),
        };
        scope.begin_home_navigation(alias.clone(), ws.clone(), label);
    }
    // A competing navigation can now acquire the gate, but it will observe
    // `navigation_pending` and fail before changing authorization or scope.
    drop(home_navigation);
    if let Err(error) = window.navigate(url) {
        lock(&shell.windows).insert(window.label().to_string(), previous_scope);
        let mut allowed = lock(&shell.allowed_daemon_ports);
        match previous_port {
            Some(port) => {
                allowed.insert(window.label().to_string(), port);
            }
            None => {
                allowed.remove(window.label());
            }
        }
        return Err(error);
    }
    if ws.is_some() && !stable_id.is_empty() {
        lock(&shell.registry).set_scope(&stable_id, alias.clone(), ws);
    }

    let title = alias.map_or_else(
        || "chimaera".to_string(),
        |host| format!("{host} — chimaera"),
    );
    let _ = window.set_title(&title);
    crate::tray::rebuild(app);
    crate::menu::sync_settings_enabled(app);
    Ok(())
}

fn needs_ssh_fallback<'a>(
    scope: &WindowScope,
    target: &str,
    mut connecting: impl Iterator<Item = &'a str>,
) -> bool {
    scope.home_hub && caller_is_local(scope) && connecting.any(|alias| alias != target)
}

fn legacy_host_detail_label(
    windows: &HashMap<String, WindowScope>,
    alias: &str,
    exclude: &str,
) -> Option<String> {
    windows
        .iter()
        .find(|(label, scope)| {
            label.as_str() != exclude
                && !scope.home_hub
                && scope.alias.as_deref() == Some(alias)
                && scope.ws.is_none()
        })
        .map(|(label, _)| label.clone())
}

/// Fulfil New Window with the one unused Home launcher. If a launcher/detail
/// window exists, focus it (and re-home a remote detail); otherwise create a
/// fresh Home without touching any ordinary workspace windows.
pub(crate) fn show_local_home(
    app: &AppHandle,
    preferred_record: Option<WindowRecord>,
) -> tauri::Result<()> {
    if let Some(shell) = app.try_state::<Shell>() {
        let _opening = lock(&shell.home_opening);
        let existing = lock(&shell.windows)
            .iter()
            .find(|(_, scope)| scope.home_hub)
            .map(|(label, scope)| (label.clone(), scope.alias.is_some() || scope.ws.is_some()));
        if let Some((label, needs_local_navigation)) = existing {
            if let Some(window) = app.get_webview_window(&label) {
                if needs_local_navigation {
                    let (port, token) = {
                        let local = lock(&shell.local);
                        (local.port, local.token.clone())
                    };
                    navigate_home_hub(app, &window, port, &token, None, None)?;
                }
                window.unminimize()?;
                window.show()?;
                window.set_focus()?;
                return Ok(());
            }
        }

        let (port, token) = {
            let local = lock(&shell.local);
            (local.port, local.token.clone())
        };
        let record = preferred_record.unwrap_or_else(|| WindowRecord::new(None, None));
        return open_ui_window(app, port, &token, &record);
    }
    Ok(())
}

/// Whether focus belongs to a managed daemon window (Home or a workspace).
/// Drives the menu's Settings item. Reads the scope map (populated by
/// `open_ui_window` and `report_window_scope`); false before startup, and for
/// a login-node terminal window (`cluster_open_terminal`): daemon-served, but a
/// bare terminal page with no settings surface and no `menu` listener.
#[cfg(not(windows))]
pub(crate) fn focused_daemon_open(app: &AppHandle) -> bool {
    app.webview_windows()
        .into_values()
        .find(crate::shell::window_has_focus)
        .is_some_and(|focused| daemon_window_open(app, focused.label()))
}

/// Whether the window `label` is a managed daemon window with a settings
/// surface (Home or a workspace): `focused_daemon_open` for the focused
/// window, and the Windows title bar's menu for its own.
pub(crate) fn daemon_window_open(app: &AppHandle, label: &str) -> bool {
    let Some(shell) = app.try_state::<Shell>() else {
        return false;
    };
    // Two short locks, never held together.
    let stable_id = lock(&shell.windows)
        .get(label)
        .map(|scope| scope.stable_id.clone());
    match stable_id {
        Some(id) => !lock(&shell.terminal_windows).contains_key(&id),
        None => false,
    }
}

/// Complete startup once a local daemon exists: manage `Shell` (BEFORE any
/// window opens, so each registers its scope), reopen the persisted window
/// set or the home window, and start the monitors. Re-entrant: an
/// already-managed Shell keeps its state (monitors are NOT spawned twice);
/// only the daemon handle is refreshed and the windows re-attempted.
pub(crate) fn finish_startup(
    handle: &tauri::AppHandle,
    local: LocalDaemon,
    reconnect: Vec<String>,
) -> tauri::Result<()> {
    let (port, token) = (local.port, local.token.clone());
    let fresh = handle.try_state::<Shell>().is_none();
    if fresh {
        handle.manage(Shell {
            local: Mutex::new(local),
            tunnels: tokio::sync::Mutex::new(HashMap::new()),
            unhealthy_tunnels: Mutex::new(HashSet::new()),
            wedge_suspects: Mutex::new(HashSet::new()),
            host_entries: Mutex::new(HashMap::new()),
            compute_tunnels: tokio::sync::Mutex::new(HashMap::new()),
            clusters: Mutex::new(HashMap::new()),
            attached_jobs: Mutex::new(HashMap::new()),
            terminal_windows: Mutex::new(HashMap::new()),
            compute_connecting: Mutex::new(std::collections::HashSet::new()),
            connecting: Mutex::new(HashMap::new()),
            windows: Mutex::new(HashMap::new()),
            last_focused_window: Mutex::new(None),
            home_opening: Mutex::new(()),
            home_navigation: Mutex::new(()),
            allowed_daemon_ports: Mutex::new(HashMap::new()),
            registry: Mutex::new(WindowRegistry::load_default()),
            appearance: Mutex::new(crate::appearance::AppearanceCache::load_default()),
            quitting: AtomicBool::new(false),
            torn_down: AtomicBool::new(false),
            last_close_needs_home: AtomicBool::new(false),
            unsaved: Mutex::new(unsaved::Guard::default()),
            drags: Mutex::new(HashMap::new()),
            done_drags: Mutex::new(HashMap::new()),
            transfers: Mutex::new(HashMap::new()),
            focus_order: Mutex::new(Vec::new()),
        });
    } else {
        *lock(&handle.state::<Shell>().local) = local;
    }
    if fresh {
        // Before any window opens: the watchers start polling right away,
        // and a window's first scope report may already owe it a focus.
        notices::start(handle);
        // Resumes the persisted PowerPoint round trips.
        office::start(handle);
    }
    // Reopen last session's windows. Restore itself registers a home surface
    // before launching any remote ssh that may need askpass, and also covers
    // the empty/failed local restore case so the app never comes up invisible.
    restore::restore_windows(handle, port, &token, reconnect)?;
    if fresh {
        restore::spawn_health_monitor(handle.clone());
        crate::update::spawn_update_watch(handle.clone());
        crate::telemetry::spawn_schedule(handle.clone());
        // Slow flush for the geometry dirty flag (window drags).
        let flush = handle.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                let Some(shell) = flush.try_state::<Shell>() else {
                    break;
                };
                lock(&shell.registry).save_if_dirty();
            }
        });
    }
    // Seed the Settings item's enabled state for the windows just opened, in
    // case a restored workspace window doesn't emit an early Focused event.
    crate::menu::sync_settings_enabled(handle);
    Ok(())
}

/// Record where a window sits after a move or resize. On Windows a maximized
/// window's frame is the monitor's (its next launch would come back as a
/// screen-sized normal window), and a minimized one's is a parking spot far
/// off screen: neither replaces the normal frame, and maximized is kept as a
/// flag with the monitor it is on (Win+Shift+Arrow moves a maximized window
/// to another monitor and leaves the normal frame where it was). Windows
/// also records the physical position: a logical one names no monitor where
/// their scales differ. Full screen (F11) is the same case as maximized: its
/// frame is the monitor's, so it is kept as a flag beside the frame and the
/// maximized state it left, which is what leaving full screen goes back to.
/// macOS and Linux keep recording every frame: there the state cannot be
/// read reliably at the moment the event fires.
fn track_geometry(shell: &Shell, window: &tauri::Window) {
    let Some(stable_id) = lock(&shell.windows)
        .get(window.label())
        .map(|s| s.stable_id.clone())
    else {
        return;
    };
    #[cfg(windows)]
    {
        // tao sets its full-screen state before it moves the window onto the
        // monitor and clears it before it puts the window back, so every
        // Moved/Resized in between reads it set.
        if window.is_fullscreen().unwrap_or(false) {
            record_frame(shell, &stable_id, window, Recorded::FULL_SCREEN);
            return;
        }
        // The window's style, not tao's flag: Windows sets WS_MAXIMIZE before
        // the move that maximizes it, while tao's flag only changes in the
        // WM_SIZE after it, so a Moved event in between would read stale.
        if let Ok(hwnd) = window.hwnd() {
            use windows_sys::Win32::UI::WindowsAndMessaging::{IsIconic, IsZoomed};
            let hwnd = hwnd.0 as windows_sys::Win32::Foundation::HWND;
            // SAFETY: plain state queries on a window this process owns.
            if unsafe { IsIconic(hwnd) } != 0 {
                return;
            }
            if unsafe { IsZoomed(hwnd) } != 0 {
                record_frame(shell, &stable_id, window, Recorded::MAXIMIZED);
                return;
            }
        }
    }
    record_frame(shell, &stable_id, window, Recorded::FRAME);
}

/// What `record_frame` writes of a window.
#[derive(Debug, Clone, Copy)]
struct Recorded {
    /// The window's current frame, as its normal one.
    frame: bool,
    /// Maximized, on the monitor it is on now.
    maximized: bool,
    /// Full screen, the frame and maximized state from before kept.
    full_screen: bool,
}

impl Recorded {
    const FRAME: Recorded = Recorded {
        frame: true,
        maximized: false,
        full_screen: false,
    };
    #[cfg(windows)]
    const MAXIMIZED: Recorded = Recorded {
        frame: false,
        maximized: true,
        full_screen: false,
    };
    #[cfg(windows)]
    const FULL_SCREEN: Recorded = Recorded {
        frame: false,
        maximized: false,
        full_screen: true,
    };
}

/// Write `window`'s frame (logical, plus the physical position on Windows)
/// and state into record `id`, in that order: a frame clears both flags, a
/// maximize clears full screen. The window is read before the registry is
/// locked. Nothing is written when a frame was asked for and could not be
/// read.
fn record_frame(shell: &Shell, id: &str, window: &tauri::Window, what: Recorded) {
    let frame = if what.frame {
        let scale = window.scale_factor().unwrap_or(1.0);
        let (Ok(pos), Ok(size)) = (window.outer_position(), window.inner_size()) else {
            return;
        };
        let physical = cfg!(windows).then_some((pos.x, pos.y));
        let pos = pos.to_logical::<f64>(scale);
        let size = size.to_logical::<f64>(scale);
        Some((pos, size, physical))
    } else {
        None
    };
    let on = if what.maximized {
        window.current_monitor().ok().flatten().map(|monitor| {
            let origin = monitor.work_area().position;
            (origin.x, origin.y)
        })
    } else {
        None
    };
    let mut registry = lock(&shell.registry);
    if let Some((pos, size, physical)) = frame {
        registry.set_geometry(id, pos.x, pos.y, size.width, size.height, physical);
    }
    if what.maximized {
        registry.set_maximized(id, on);
    }
    if what.full_screen {
        registry.set_fullscreen(id);
    }
}

/// Whether `window` has the user's focus. On Windows tauri's `is_focused`
/// reads the top-level window's own keyboard focus, which WebView2's child
/// window takes as soon as the page loads, so it answers false for the window
/// the user is in (Settings… stayed greyed on Home). The foreground window is
/// the one the user is in, the page focused or not.
pub(crate) fn window_has_focus(window: &tauri::WebviewWindow) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, IsIconic};
        match window.hwnd() {
            // A minimized window can stay the foreground window (the last
            // one open minimizes to the taskbar), but nobody is looking at it.
            // SAFETY: both only read window state; the handle is the
            // window's own.
            Ok(hwnd) => {
                let hwnd = hwnd.0 as windows_sys::Win32::Foundation::HWND;
                std::ptr::eq(unsafe { GetForegroundWindow() }, hwnd)
                    && unsafe { IsIconic(hwnd) } == 0
            }
            Err(_) => false,
        }
    }
    #[cfg(not(windows))]
    window.is_focused().unwrap_or(false)
}

/// How long quit waits for every tunnel's teardown together. Each close can
/// take its own ~12 s on a dead link (reap + `-O cancel`); one at a time,
/// a few hosts after sleep held quit for a minute. Past the deadline the
/// rest are dropped, and dropping a tunnel kills its ssh child.
const QUIT_TUNNEL_DEADLINE: Duration = Duration::from_secs(5);

type TunnelClose = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

/// Run every close at once, bounded by one `deadline`.
async fn close_all_within(closes: Vec<TunnelClose>, deadline: Duration) {
    let mut set = tokio::task::JoinSet::new();
    for close in closes {
        set.spawn(close);
    }
    let drained =
        tokio::time::timeout(deadline, async { while set.join_next().await.is_some() {} }).await;
    if drained.is_err() {
        tracing::warn!(
            left = set.len(),
            "tunnels still closing at the quit deadline; dropping them"
        );
    }
    // Dropping the set aborts whatever is left.
}

/// Build and run the Tauri app.
pub fn run() {
    tauri::Builder::default()
        // Must be registered first: the plugin intercepts a second launch
        // before any other plugin or process-global shell resource starts.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            // A repeated launch activates the running instance like a Dock
            // click would. During early daemon startup there may not be a
            // window yet (and no Shell); startup opens Home on its own then.
            activate_app(app, false);
        }))
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_clipboard_manager::init())
        .invoke_handler(tauri::generate_handler![
            commands::list_hosts,
            commands::add_host,
            commands::remove_host,
            commands::connect_host,
            commands::disconnect_host,
            commands::end_host_sessions,
            commands::shutdown_host,
            commands::local_state,
            commands::update_local_daemon,
            commands::remote_workspaces,
            cluster::cluster_overview,
            cluster::cluster_facts,
            cluster::cluster_add_workspace,
            cluster::cluster_remove_workspace,
            cluster::cluster_list_dir,
            cluster::cluster_start_job,
            cluster::cluster_continue_job,
            cluster::cluster_stop_job,
            cluster::cluster_dismiss_job,
            cluster::cluster_open,
            cluster::cluster_close,
            cluster::cluster_move,
            cluster::cluster_queue_open,
            cluster::set_not_cluster,
            cluster::cluster_set_startup,
            cluster::cluster_forget_setup,
            cluster::cluster_set_agent_rules,
            cluster::cluster_set_login_serve,
            cluster::cluster_stop_login_daemon,
            cluster::cluster_open_terminal,
            commands::open_window,
            commands::navigate_home,
            commands::open_detached_window,
            commands::drag_track,
            commands::drag_drop,
            commands::drag_cancel,
            commands::adopt_ack,
            commands::adopt_tab,
            commands::list_scope_windows,
            commands::check_app_update,
            commands::app_update_status,
            commands::begin_update,
            commands::telemetry_state,
            commands::telemetry_set_enabled,
            commands::telemetry_answer_notice,
            commands::shell_build,
            commands::write_clipboard,
            commands::copy_file_to_clipboard,
            commands::dropped_paths,
            commands::reveal_in_file_manager,
            commands::open_external,
            office::office_open,
            office::office_trip,
            office::office_trip_resolve,
            native_view::native_view_show,
            native_view::native_view_place,
            native_view::native_view_close,
            native_view::native_view_snapshot,
            native_view::native_view_chip,
            native_view::native_view_command,
            native_view::native_view_region,
            native_view::native_view_nav,
            native_view::native_view_drive,
            commands::answer_askpass,
            commands::list_askpass,
            commands::cache_appearance,
            commands::wsl_beta_status,
            commands::wsl_beta_dismiss,
            commands::wsl_beta_stop,
            commands::report_window_scope,
            commands::report_window_view,
            commands::report_unsaved,
            commands::reply_unsaved,
            commands::take_pending_focus,
            commands::notification_permission,
            commands::request_notification_permission,
            commands::open_notification_settings,
            commands::test_notification,
            commands::menu_state,
            commands::menu_action,
            commands::title_bar_shown,
        ])
        .on_window_event(|window, event| {
            let Some(shell) = window.try_state::<Shell>() else {
                return;
            };
            match event {
                // A window holding unsaved edits asks its page before it
                // goes (Save all / Don't save / Cancel); one with nothing
                // unsaved closes as it always has.
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    if unsaved::hold_window_close(window.app_handle(), window.label()) {
                        api.prevent_close();
                    }
                }
                // Forget a window's scope once it's gone, so focus-existing
                // never raises a dead label. Destroyed (not CloseRequested,
                // which can be vetoed) fires after teardown completes. The
                // persisted record goes too — a deliberately closed window
                // stays closed (macOS convention) — EXCEPT during quit, when
                // teardown destroys every window and forgetting them would
                // defeat restore.
                tauri::WindowEvent::Destroyed => {
                    native_view::close_owned(window.app_handle(), window.label());
                    lock(&shell.allowed_daemon_ports).remove(window.label());
                    let mut last_focused = lock(&shell.last_focused_window);
                    if last_focused.as_deref() == Some(window.label()) {
                        *last_focused = None;
                    }
                    drop(last_focused);
                    // Cross-window drag state involving a dead window is
                    // meaningless: its outgoing drag ends (the sibling it was
                    // hovering gets the leave nothing else would send), its
                    // pending transfers can never ack (the source's own
                    // timeout handles the UX), and it leaves the focus order.
                    if let Some(Some(target)) = lock(&shell.drags).remove(window.label()) {
                        commands::emit_drag_leave(window.app_handle(), &target);
                    }
                    lock(&shell.done_drags).remove(window.label());
                    #[cfg(windows)]
                    if let Some(stash) = window.try_state::<webview_drop::DropStash>() {
                        stash.forget(window.label());
                    }
                    lock(&shell.transfers)
                        .retain(|_, t| t.source != window.label() && t.target != window.label());
                    lock(&shell.focus_order).retain(|l| l != window.label());
                    notices::window_gone(window.app_handle(), window.label());
                    let scope = lock(&shell.windows).remove(window.label());
                    // A login-node terminal's session lives only as long as
                    // its window — quit included (it is never restored).
                    if let Some(scope) = &scope {
                        cluster::terminal_window_closed(
                            window.app_handle(),
                            &scope.stable_id,
                            shell.quitting.load(Ordering::Relaxed),
                        );
                    }
                    // After the scope and focus entries are gone: a quit this
                    // window was holding moves on to the next one.
                    unsaved::window_destroyed(window.app_handle(), window.label());
                    if !shell.quitting.load(Ordering::Relaxed) {
                        if let Some(scope) = &scope {
                            lock(&shell.registry).remove(&scope.stable_id);
                        }
                        // Only local Home ends the close-to-Home flow. Record
                        // the actual destroyed scope, after any unsaved prompt,
                        // and let ExitRequested decide whether it was the last.
                        shell.last_close_needs_home.store(
                            scope.as_ref().is_some_and(|scope| {
                                scope.alias.is_some() || scope.ws.is_some() || scope.detached
                            }),
                            Ordering::Relaxed,
                        );
                        // The tray lists open windows; drop the closed one, and
                        // resync Settings for whatever window is focused now
                        // (or none). Skipped during quit (all windows tear down).
                        crate::tray::rebuild(window.app_handle());
                        crate::menu::sync_settings_enabled(window.app_handle());
                    }
                }
                // Focus moved to this window — Settings tracks whether the now-
                // focused window is a daemon page (`focused_daemon_open`), and
                // the drag hit-test's recency order promotes it.
                tauri::WindowEvent::Focused(true) => {
                    *lock(&shell.last_focused_window) = Some(window.label().to_string());
                    {
                        let mut order = lock(&shell.focus_order);
                        order.retain(|l| l != window.label());
                        order.insert(0, window.label().to_string());
                    }
                    crate::menu::sync_settings_enabled(window.app_handle());
                    notices::window_focused(window.app_handle(), window.label());
                }
                // Track geometry in memory on every move/resize; a slow tick
                // (and exit) persists — never a file write per drag event.
                tauri::WindowEvent::Moved(_) | tauri::WindowEvent::Resized(_) => {
                    track_geometry(&shell, window);
                }
                _ => {}
            }
        })
        .setup(|app| {
            let handle = app.handle().clone();
            // The notification click delegate must be in place before launch
            // completes, so a click that launched the app is delivered.
            crate::notify::init(&handle);
            crate::menu::install(app)?;
            // Dock › Quit and logout reach the unsaved-edits guard only
            // through this AppKit delegate hook (see `unsaved`).
            #[cfg(target_os = "macos")]
            unsaved::install_os_quit_hook(&handle);
            // A logout or shutdown on Linux ends the app with SIGTERM (and
            // a closed terminal it was started from with SIGHUP); both quit
            // through the normal teardown instead of killing the process.
            #[cfg(unix)]
            quit_on_signal(&handle);
            // The page names its window large while Mission Control is open.
            #[cfg(target_os = "macos")]
            mission_control::install(&handle);
            // The menu-bar / system-tray status item. Installed before the
            // daemon is up (its click handlers read Shell.local, populated by
            // runtime); non-fatal if the platform tray is unavailable.
            if let Err(e) = crate::tray::install(app) {
                tracing::warn!("system tray unavailable: {e:#}");
            }
            // Route ssh auth prompts (password / 2FA) to the UI. Managed
            // before the listener starts so an early prompt finds the state.
            app.manage(native_view::NativeViews::default());
            #[cfg(windows)]
            app.manage(webview_drop::DropStash::default());
            app.manage(crate::askpass::Askpass::default());
            if let Err(e) = crate::askpass::install(&handle) {
                // Non-fatal: hosts with key/agent auth still connect; only
                // password/2FA hosts lose the in-app prompt.
                tracing::warn!("ssh askpass unavailable: {e:#}");
            }
            // The daemon must be up before the first window points at it;
            // block setup on it (fast when a daemon is already running).
            let mut local =
                match tauri::async_runtime::block_on(crate::daemon::ensure_local_daemon()) {
                    Ok(local) => local,
                    Err(e) => {
                        tracing::error!("{e:#}");
                        return Err(std::io::Error::other(format!("{e:#}")).into());
                    }
                };
            // A fresh update intent = the user clicked "update" in the OLD
            // process and the app half already swapped; finish the chain by
            // replacing the outdated daemon NOW, before any window loads its
            // (old) embedded UI. The daemon's handoff keeps port + token and
            // its ledger resurrects the sessions, so the windows restored
            // below land on the new daemon with everything where it was.
            let intent = crate::update::consume_intent();
            if intent.is_some() && local.outdated {
                tracing::info!("update intent: replacing the outdated local daemon");
                match tauri::async_runtime::block_on(crate::daemon::update_local_daemon()) {
                    Ok(fresh) => local = fresh,
                    // The old daemon keeps serving; the update stays a
                    // visible affordance instead of a silent failure.
                    Err(e) if e.kept_old => {
                        tracing::warn!("daemon update after app update failed: {}", e.message)
                    }
                    // Stopped and not restartable: opening windows on the
                    // dead port would show blank pages. Fail like a failed
                    // first start does.
                    Err(e) => {
                        tracing::error!("{}", e.message);
                        return Err(std::io::Error::other(e.message).into());
                    }
                }
            }
            // A login-node terminal a crash left without a window ends here
            // (off the startup path: two loopback calls at most).
            {
                let (port, token) = (local.port, local.token.clone());
                std::thread::spawn(move || cluster::sweep_terminals(port, token));
            }
            finish_startup(&handle, local, intent.unwrap_or_default())?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building chimaera")
        .run(|app, event| match event {
            // A Dock click: AppKit's activation already raises every visible
            // window; the shell only steps in when nothing is on screen.
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Reopen {
                has_visible_windows,
                ..
            } => {
                if !has_visible_windows {
                    activate_app(app, true);
                }
            }
            // Quit teardown destroys every window; flag it FIRST so those
            // Destroyed events keep the registry intact for the next launch.
            // A programmatic exit that did not come through `request_quit`
            // asks windows with unsaved edits first, like any quit.
            tauri::RunEvent::ExitRequested { code, api, .. } => {
                if let Some(state) = app.try_state::<Shell>() {
                    if code.is_none()
                        && !state.quitting.load(Ordering::Relaxed)
                        && state.last_close_needs_home.swap(false, Ordering::Relaxed)
                    {
                        api.prevent_exit();
                        let app = app.clone();
                        // WebView2 cannot create a window inside a synchronous
                        // event handler. Hold automatic exit while a worker
                        // opens Home; explicit Quit still takes precedence.
                        tauri::async_runtime::spawn_blocking(move || {
                            if app.state::<Shell>().quitting.load(Ordering::Relaxed) {
                                return;
                            }
                            if let Err(error) = show_local_home(&app, None) {
                                tracing::error!(
                                    "could not open Home after last window closed: {error}"
                                );
                                // A failed replacement must not leave an
                                // invisible app running with no way to close it.
                                if app.webview_windows().is_empty() {
                                    request_quit(&app);
                                }
                            }
                        });
                        return;
                    }
                    if unsaved::exit_may_hold(code, state.quitting.load(Ordering::Relaxed))
                        && !unsaved::quit_may_proceed(app)
                    {
                        api.prevent_exit();
                        return;
                    }
                    state.quitting.store(true, Ordering::Relaxed);
                    lock(&state.registry).save_if_dirty();
                }
            }
            tauri::RunEvent::Exit => quit_teardown(app),
            _ => {}
        });
}

/// How long quit waits for the tunnel maps' locks before closing whatever it
/// got: a task holding one across a stuck await must not hold the exit.
const QUIT_TUNNEL_LOCK_DEADLINE: Duration = Duration::from_secs(2);

/// Everything this process owns that must not outlive it: login-node
/// terminals, attached jobs (their `srun` would otherwise hold the allocation
/// to its time limit), in-flight connects, tunnels and compute tunnels (their
/// ssh children), the relay connections (each a `chimaera relay` on its
/// host), and a last save of the window set. The daemons keep running by
/// design.
///
/// Runs once, from `RunEvent::Exit` and, on Windows, from the updater's
/// `on_before_exit` hook: the update's install launches the installer and
/// then calls `std::process::exit`, which never reaches `RunEvent::Exit`.
/// Blocking (it drives the tunnel closes to completion with `block_on`), so
/// call it from the main thread or a blocking-pool thread, never from inside
/// an async task.
pub(crate) fn quit_teardown(app: &AppHandle) {
    let Some(state) = app.try_state::<Shell>() else {
        return;
    };
    if state.torn_down.swap(true, Ordering::SeqCst) {
        return;
    }
    tracing::info!("quit: ending this process's jobs, terminals, tunnels and relays");
    // Normally already set by ExitRequested; the update's exit has none, and
    // the window and tunnel events this teardown causes must read it.
    state.quitting.store(true, Ordering::Relaxed);
    lock(&state.registry).save_if_dirty();
    // Login-node terminals end with the app: a quit does not reliably deliver
    // each window's Destroyed first.
    cluster::end_all_terminals(app);
    cluster::end_attached_jobs(app);
    // An in-flight connect would otherwise finish after the drain below and
    // leave its tunnel's ssh behind.
    let in_flight: Vec<String> = lock(&state.connecting).keys().cloned().collect();
    for alias in in_flight {
        connect::cancel_connect(app, &alias);
    }
    tauri::async_runtime::block_on(async {
        let taken = tokio::time::timeout(QUIT_TUNNEL_LOCK_DEADLINE, async {
            let tunnels: Vec<_> = state.tunnels.lock().await.drain().map(|(_, t)| t).collect();
            // Compute-node tunnels too: closing a job's window does not tear
            // its forward down (a reconnect to the same job reuses it), so
            // quit is their cleanup.
            let compute: Vec<_> = state
                .compute_tunnels
                .lock()
                .await
                .drain()
                .map(|(_, t)| t)
                .collect();
            (tunnels, compute)
        })
        .await;
        let Ok((tunnels, compute)) = taken else {
            // Any tunnels already drained were dropped with the future, and
            // dropping one kills its ssh child.
            tracing::warn!("a tunnel map stayed locked at quit; its tunnels were not closed");
            return;
        };
        let mut closes: Vec<TunnelClose> = Vec::new();
        for tunnel in tunnels {
            closes.push(Box::pin(tunnel.close()));
        }
        for tunnel in compute {
            closes.push(Box::pin(tunnel.close()));
        }
        close_all_within(closes, QUIT_TUNNEL_DEADLINE).await;
    });
    // The relay connections last: the closes above may ride them. Each is one
    // ssh of ours and, on the host, one `chimaera relay` that must not outlive
    // this app.
    chimaera_remote::transport::disconnect_all();
}

/// The exit [`quit_teardown`] ran for did not happen (Windows: the installer
/// failed to start after the updater's hook). The app carries on, so a later
/// quit must tear down what it opens from here, and window closes must edit
/// the registry again.
#[cfg(windows)]
pub(crate) fn quit_teardown_abandoned(app: &AppHandle) {
    if let Some(state) = app.try_state::<Shell>() {
        if state.torn_down.swap(false, Ordering::SeqCst) {
            state.quitting.store(false, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod origin_tests {
    use std::collections::HashMap;

    use super::{
        app_origin_matches, daemon_origin_matches, is_srcdoc_frame, legacy_host_detail_label,
        WindowScope,
    };

    #[test]
    fn the_bundle_lets_pane_views_reach_app_origins() {
        // App Transport Security blocks plain http to `<label>.localhost`
        // unless the bundle exempts it; without it every pane view and the
        // window's ping fail and panes fall back to path mode.
        let plist = include_str!("../Info.plist");
        let ats = plist
            .split("<key>NSAppTransportSecurity</key>")
            .nth(1)
            .expect("Info.plist has an NSAppTransportSecurity dict");
        for key in [
            "<key>NSExceptionDomains</key>",
            "<key>localhost</key>",
            "<key>NSIncludesSubdomains</key>",
            "<key>NSExceptionAllowsInsecureHTTPLoads</key>",
        ] {
            assert!(ats.contains(key), "{key}");
        }
        assert!(!ats.contains("NSAllowsArbitraryLoads"));
    }

    #[test]
    fn the_bundle_offers_mailed_codes_only_to_code_fields() {
        // Without the key macOS pops "Fill code … From Mail" over every
        // focused text field in the app, the chat composer included.
        let plist = include_str!("../Info.plist");
        let after = plist
            .split("<key>NSAutoFillRequiresTextContentTypeForOneTimeCodeOnMac</key>")
            .nth(1)
            .expect("Info.plist sets NSAutoFillRequiresTextContentTypeForOneTimeCodeOnMac");
        assert!(after.trim_start().starts_with("<true/>"));
    }

    #[test]
    fn app_origins_are_exactly_a_label_on_the_window_port() {
        let label = "a0123456789abcdef01234567";
        for allowed in [
            format!("http://{label}.localhost:43123/"),
            format!("http://{label}.localhost:43123/.chimaera/enter?t=p-x&to=%2F"),
            format!("http://{}.LOCALHOST:43123/lab", label.to_uppercase()),
        ] {
            assert!(
                app_origin_matches(Some(43123), &allowed.parse().unwrap()),
                "{allowed}"
            );
        }
        for rejected in [
            format!("http://{label}.localhost:43124/"),
            format!("http://{label}.localhost/"),
            format!("https://{label}.localhost:43123/"),
            format!("http://user@{label}.localhost:43123/"),
            format!("http://x.{label}.localhost:43123/"),
            format!("http://{label}.localhost.example.com:43123/"),
            "http://a0123.localhost:43123/".to_string(),
            "http://localhost:43123/".to_string(),
            "http://127.0.0.1:43123/".to_string(),
        ] {
            assert!(
                !app_origin_matches(Some(43123), &rejected.parse().unwrap()),
                "{rejected}"
            );
        }
        let allowed: tauri::Url = format!("http://{label}.localhost:43123/").parse().unwrap();
        assert!(
            !app_origin_matches(None, &allowed),
            "a window with no daemon port"
        );
        assert!(
            !daemon_origin_matches(Some(43123), &allowed),
            "an app origin is never the window's own"
        );
    }

    #[test]
    fn srcdoc_frames_pass_and_nothing_else_under_about() {
        for allowed in ["about:srcdoc", "about:srcdoc#slide"] {
            assert!(is_srcdoc_frame(&allowed.parse().unwrap()), "{allowed}");
        }
        for rejected in [
            "about:blank",
            "about:srcdocx",
            "http://127.0.0.1:43123/srcdoc",
            "data:text/html,srcdoc",
        ] {
            assert!(!is_srcdoc_frame(&rejected.parse().unwrap()), "{rejected}");
        }
    }

    #[test]
    fn daemon_origin_requires_exact_scheme_host_and_port() {
        let allowed: tauri::Url = "http://127.0.0.1:43123/workspace#token=x".parse().unwrap();
        assert!(daemon_origin_matches(Some(43123), &allowed));

        for rejected in [
            "http://127.0.0.1:43124/",
            "http://localhost:43123/",
            "https://127.0.0.1:43123/",
            "http://user@127.0.0.1:43123/",
        ] {
            let url = rejected.parse().unwrap();
            assert!(!daemon_origin_matches(Some(43123), &url), "{rejected}");
        }
        assert!(!daemon_origin_matches(None, &allowed));
    }

    #[test]
    fn legacy_host_detail_reuse_ignores_hub_and_workspace_windows() {
        let windows = HashMap::from([
            (
                "home".into(),
                WindowScope::new(None, None, "home-record".into()),
            ),
            (
                "legacy-detail".into(),
                WindowScope::new(Some("cluster".into()), None, "legacy-record".into()),
            ),
            (
                "workspace".into(),
                WindowScope::new(
                    Some("cluster".into()),
                    Some("ws-1".into()),
                    "workspace-record".into(),
                ),
            ),
            (
                "other-detail".into(),
                WindowScope::new(Some("Other".into()), None, "other-record".into()),
            ),
        ]);

        assert_eq!(
            legacy_host_detail_label(&windows, "cluster", "home").as_deref(),
            Some("legacy-detail")
        );
        assert_eq!(
            legacy_host_detail_label(&windows, "cluster", "legacy-detail"),
            None
        );
        assert_eq!(legacy_host_detail_label(&windows, "Missing", "home"), None);
    }

    #[test]
    fn only_another_connection_needs_the_local_launcher_to_stay_available() {
        let home = WindowScope::new(None, None, "home".into());
        let keep = |scope: &WindowScope, hosts: &[&str]| {
            super::needs_ssh_fallback(scope, "a", hosts.iter().copied())
        };
        assert!(!keep(&home, &[]));
        assert!(!keep(&home, &["a"]));
        assert!(keep(&home, &["a", "b"]));
        let detail = WindowScope::new(Some("a".into()), None, "detail".into());
        assert!(!keep(&detail, &["b"]));
        assert!(!detail.allows_askpass(Some("b")));
        assert!(home.allows_askpass(Some("b")));
    }

    #[test]
    fn askpass_scope_is_explicit_and_home_promotion_narrows_it() {
        let mut fallback = WindowScope::new(None, None, "home".into());
        assert!(fallback.allows_askpass(Some("remote-2")));
        fallback.report_page_scope(Some("local-workspace".into()), "Workspace".into());
        assert!(!fallback.home_hub);
        assert!(!fallback.allows_askpass(Some("remote-2")));
        fallback.report_page_scope(None, "Home".into());
        assert!(fallback.home_hub);
        assert!(fallback.allows_askpass(Some("remote-2")));
        fallback.relinquish_home();
        assert!(!fallback.home_hub);
        assert!(!fallback.allows_askpass(Some("remote-2")));

        let mut remote_hub = WindowScope::new(None, None, "remote-home".into());
        remote_hub.begin_home_navigation(Some("cluster".into()), None, "cluster Home".into());
        assert!(remote_hub.navigation_pending());
        assert!(!remote_hub.allows_askpass(Some("cluster")));
        assert!(!remote_hub.allows_askpass(Some("remote-2")));
        remote_hub.complete_home_navigation();
        assert!(remote_hub.home_hub);
        assert!(remote_hub.allows_askpass(Some("cluster")));
        assert!(!remote_hub.allows_askpass(Some("remote-2")));
        assert!(!remote_hub.allows_askpass(None));
        remote_hub.begin_home_navigation(None, None, "Home".into());
        assert!(!remote_hub.allows_askpass(Some("cluster")));
        remote_hub.complete_home_navigation();
        assert!(remote_hub.allows_askpass(Some("remote-2")));
        remote_hub.begin_home_navigation(
            Some("cluster".into()),
            Some("workspace".into()),
            "cluster Workspace".into(),
        );
        assert!(!remote_hub.allows_askpass(Some("cluster")));
        remote_hub.complete_home_navigation();
        assert!(!remote_hub.home_hub);
        assert!(remote_hub.allows_askpass(Some("cluster")));
        assert!(!remote_hub.allows_askpass(Some("remote-2")));

        let local = WindowScope::new(None, Some("local-workspace".into()), "local".into());
        assert!(!local.allows_askpass(Some("remote-2")));
        assert_eq!(local.appearance_alias(), None);

        let remote = WindowScope::new(
            Some("cluster".into()),
            Some("workspace".into()),
            "remote".into(),
        );
        assert!(remote.allows_askpass(Some("cluster")));
        assert!(!remote.allows_askpass(Some("remote-2")));
        assert!(!remote.allows_askpass(None));
        let mut remote_home = remote.clone();
        remote_home.report_page_scope(None, "cluster Home".into());
        assert!(!remote_home.home_hub);
        assert!(remote_home.allows_askpass(Some("cluster")));

        // `cluster#job123` is itself a valid ordinary ssh alias. Its shape
        // must not grant access to the cluster's prompt.
        let colliding_remote = WindowScope::new(
            Some("cluster#job123".into()),
            Some("workspace".into()),
            "colliding-remote".into(),
        );
        assert!(!colliding_remote.allows_askpass(Some("cluster")));
        assert_eq!(colliding_remote.appearance_alias(), Some("cluster#job123"));

        let compute = WindowScope::new_compute(
            "cluster#job123".into(),
            "cluster".into(),
            Some("workspace".into()),
            "compute".into(),
        );
        assert!(compute.allows_askpass(Some("cluster")));
        assert!(!compute.allows_askpass(Some("cluster#job123")));
        assert_eq!(compute.appearance_alias(), Some("cluster"));

        // Only a compute scope routes an update to its job: a lookalike
        // ordinary alias, a remote home and a local window never do.
        assert_eq!(compute.compute_login(), Some("cluster"));
        assert_eq!(colliding_remote.compute_login(), None);
        assert_eq!(remote_home.compute_login(), None);
        assert_eq!(
            WindowScope::new(None, None, "local".into()).compute_login(),
            None
        );
    }
}
