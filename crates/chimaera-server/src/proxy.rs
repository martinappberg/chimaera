//! The browser-pane reverse proxy: ticketed, target-pinned HTTP/WS forwarding
//! to live web apps (Jupyter, marimo, Streamlit, RStudio) running on the
//! daemon's host — or, via a second hop, on a Slurm compute node.
//!
//! Why it exists: the daemon already runs on the host that owns the work, so a
//! proxy route on the daemon makes `localhost:8888` on a login node reachable
//! through the existing tunnel with zero extra plumbing — remote-transparent
//! by construction.
//!
//! Two ways a page reaches its app:
//! - **App origins** (`app_origin`): each target has an origin of its own on
//!   the daemon's port, `http://<label>.localhost:<port>`, routed by the Host
//!   header before any daemon route. The app owns every path there (its own
//!   `/api/v1` and `/ws/` included), and its page is cross-origin to the
//!   workbench, so it can't reach the workbench's DOM or token.
//! - **Path mode**: `/proxy/{id}/…` on the workbench's own origin, with the
//!   absolute-path rescue in [`fallback`]. The fallback for clients where
//!   `*.localhost` doesn't reach the daemon (a workbench reached by another
//!   name, an app build without app origins).
//!
//! Security model (never an open relay):
//! - Minting a proxy session requires the bearer token; the data plane is
//!   authorized by the unguessable 128-bit id alone (iframes cannot send
//!   Authorization headers — the `/raw/{ticket}` story).
//! - An id is pinned to exactly ONE host:port for its whole life. Nothing a
//!   request carries can change where it is forwarded.
//! - Targets are allowlisted at mint time: loopback and the daemon's own
//!   host always qualify; a node the user's own Slurm jobs run on qualifies
//!   (the compute snapshot is the witness); anything else needs the caller
//!   to send `confirm: true` — the UI only does that after an explicit
//!   user dialog.
//!
//! Resource discipline (login-node rules): bodies stream in both directions
//! (never buffered), upgraded WebSocket tunnels are plain bounded-buffer byte
//! copies with a global cap, the registry is capped and idle-expired, and a
//! relay child (`ssh -N -L`, the compute-node hop) is owned by its entry and
//! killed with it.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use hyper::upgrade::OnUpgrade;
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use serde_json::json;
use tokio::net::TcpStream;

use crate::{assets, AppState};

pub(crate) mod app_origin;

/// Hard cap on live proxy sessions (each is one target the user opened).
const MAX_PROXIES: usize = 32;
/// A session unused this long is swept (mounted panes ping /health, so this
/// only reaps targets no window shows anymore).
const IDLE_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// How stale a compute-node session's ownership check may get before a dial
/// re-verifies the node is still in one of the user's RUNNING jobs. Bounds how
/// long a mounted pane's health pings can keep an id alive on a node whose
/// allocation ended (matches the compute snapshot's own cache window).
const REVALIDATE_TTL: Duration = Duration::from_secs(30);
/// Global cap on concurrently upgraded (WebSocket) tunnels.
const MAX_TUNNELS: usize = 256;
/// Dialing the target (per request, loopback or cached route).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// The first dial of a non-loopback host probes direct TCP this long before
/// falling back to an ssh relay.
const DIRECT_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
/// How long an ssh relay child gets to bring its forward up.
const RELAY_START_TIMEOUT: Duration = Duration::from_secs(12);
/// Waiting for upstream response HEADERS (bodies stream unbounded after).
const RESPONSE_HEAD_TIMEOUT: Duration = Duration::from_secs(60);
/// The cookie that lets absolute-path apps (Jupyter) escape the /proxy/{id}
/// prefix and still be routed: the SPA fallback rescues unknown paths that
/// carry it. HttpOnly — the workbench JS never needs it.
const RESCUE_COOKIE: &str = "chimaera_proxy";
/// The cookie that carries an app origin's ticket (set by its enter
/// redirect, `app_origin`). Never forwarded upstream.
const APP_COOKIE: &str = "chimaera_app";
/// The cookie an app origin's ping sets to learn whether this client keeps a
/// partitioned cookie in a frame. Never forwarded upstream.
const PROBE_COOKIE: &str = "chimaera_probe";
/// The file under the data dir holding the key app labels are derived from.
const LABEL_KEY_FILE: &str = "proxy-label-key";
/// The longest remembered document path an app origin reports to its pane.
const DOCUMENT_MAX: usize = 2048;
/// Recursion guard: a request that already went through this proxy once is
/// never proxied again (a target that loops back to the daemon).
const LOOP_GUARD: &str = "x-chimaera-proxied";

// --- the registry -------------------------------------------------------------

/// How a target is reached from the daemon host.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Route {
    /// Plain TCP to host:port.
    Direct,
    /// Through a daemon-owned `ssh -N -L` child; connect loopback:this port.
    Relay(u16),
}

struct ProxyEntry {
    host: String,
    port: u16,
    /// The target's app-origin label ([`label_for`]): stable for this
    /// target on this daemon, not a secret.
    label: String,
    /// The path (+ query) of the last document an app origin served, so a
    /// pane that can't read its cross-origin frame still knows where it is.
    last_document: Option<String>,
    last_used: Instant,
    /// Where the target sits relative to the daemon, snapshotted at mint. Drives
    /// both the relay gate (only compute nodes ssh-hop) and revalidation.
    class: HostClass,
    /// When a compute-node entry's ownership was last confirmed (see
    /// `REVALIDATE_TTL`). Ignored for other classes.
    revalidated_at: Instant,
    /// The proven route, cached after the first successful dial.
    route: Option<Route>,
    /// Single-flight guard for (re)probing the route.
    probe: Arc<tokio::sync::Mutex<()>>,
    /// The ssh relay child, when `route` is `Relay`.
    relay: Option<tokio::process::Child>,
}

/// In-memory registry of proxy sessions. Bearer-authed routes mint and revoke
/// entries; the unauthenticated data plane only ever looks ids up.
#[derive(Default)]
pub(crate) struct ProxyStore {
    entries: HashMap<String, ProxyEntry>,
    tunnels: Arc<AtomicUsize>,
    /// What app labels are derived from: the data dir's key mixed with what
    /// tells this machine apart ([`machine_salt`]), so a target's origin (and
    /// with it the app's own cookies and storage) survives a restart, and two
    /// daemons never share one, not even two nodes over one shared home.
    label_key: [u8; 32],
    /// Whether this daemon hands out app origins: it holds its port on both
    /// loopbacks (or the host has no IPv6 one), so no other process can
    /// answer `<label>.localhost:<port>`. Off until `lifecycle` binds.
    app_origins: bool,
}

impl ProxyStore {
    /// The store for a daemon on `hostname` whose state lives in `data_dir`
    /// (reads, or creates, the label key there).
    pub(crate) fn new(data_dir: &std::path::Path, hostname: &str) -> Self {
        use sha2::{Digest, Sha256};
        let mut input = load_label_key(data_dir).to_vec();
        let salt = if cfg!(target_os = "macos") {
            String::new()
        } else {
            machine_salt(machine_id().as_deref(), hostname)
        };
        input.extend_from_slice(salt.as_bytes());
        ProxyStore {
            label_key: Sha256::digest(&input).into(),
            ..ProxyStore::default()
        }
    }

    /// Turn app origins on (`lifecycle`, once both loopback listeners are
    /// held) or off. Off, no label leaves the daemon and the ping refuses,
    /// so every window stays in path mode.
    pub(crate) fn set_app_origins(&mut self, on: bool) {
        self.app_origins = on;
    }

    /// Purge idle entries, returning their relay children for the caller to
    /// kill OUTSIDE the store lock.
    fn purge(&mut self) -> Vec<tokio::process::Child> {
        let now = Instant::now();
        let dead: Vec<String> = self
            .entries
            .iter()
            .filter(|(_, e)| now.duration_since(e.last_used) > IDLE_TTL)
            .map(|(id, _)| id.clone())
            .collect();
        let mut children = Vec::new();
        for id in dead {
            if let Some(mut e) = self.entries.remove(&id) {
                if let Some(child) = e.relay.take() {
                    children.push(child);
                }
            }
        }
        children
    }
}

/// The null known_hosts for a relay hop, in the platform ssh's own spelling.
#[cfg(unix)]
const NULL_KNOWN_HOSTS: &str = "UserKnownHostsFile=/dev/null";
#[cfg(windows)]
const NULL_KNOWN_HOSTS: &str = "UserKnownHostsFile=NUL";

/// The label key in `data_dir`, created (0600, atomically) on first use. A
/// key that can't be saved still serves this run; labels then change at the
/// next start, which costs the apps their stored state, nothing more.
fn load_label_key(data_dir: &std::path::Path) -> [u8; 32] {
    let path = data_dir.join(LABEL_KEY_FILE);
    if let Some(key) = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| parse_key(text.trim()))
    {
        return key;
    }
    let hex = chimaera_core::generate_token();
    let key = parse_key(&hex).unwrap_or([0u8; 32]);
    let saved = std::fs::create_dir_all(data_dir)
        .map_err(anyhow::Error::from)
        .and_then(|()| chimaera_core::atomic_write_private(&path, hex.as_bytes()));
    if let Err(err) = saved {
        tracing::warn!(%err, "could not save the proxy label key; app origins change at the next start");
    }
    key
}

/// What tells this machine apart from others that may share its data dir
/// (cluster nodes over one home), off macOS: the OS `machine-id` where there
/// is one, and the hostname always. The hostname covers nodes with no
/// machine-id (stateless images, a container with the image's `/etc`) or a
/// cloned one (golden-image provisioning); a cluster node's is stable. On
/// macOS nothing is mixed in: a Mac's home is its own, and its hostname
/// follows its network, which would give every app a new origin.
fn machine_salt(machine_id: Option<&str>, hostname: &str) -> String {
    format!("{}\n{hostname}", machine_id.unwrap_or_default())
}

/// The OS `machine-id` (systemd's, else D-Bus's copy), if there is one; at
/// most 64 characters read.
fn machine_id() -> Option<String> {
    use std::io::Read;
    ["/etc/machine-id", "/var/lib/dbus/machine-id"]
        .iter()
        .find_map(|p| {
            let mut id = String::new();
            std::fs::File::open(p)
                .ok()?
                .take(65)
                .read_to_string(&mut id)
                .ok()?;
            let id = id.trim();
            (!id.is_empty() && id.len() <= 64).then(|| id.to_string())
        })
}

/// 64 hex characters as 32 bytes.
fn parse_key(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 || !hex.is_ascii() {
        return None;
    }
    let mut key = [0u8; 32];
    for (i, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(key)
}

/// A target's app-origin label: `a` + 24 lowercase hex characters of a
/// keyed hash of `host:port`. One DNS label, stable for the target on this
/// daemon. Not a secret: the ticket is what authorizes (`app_origin`).
fn label_for(key: &[u8; 32], host: &str, port: u16) -> String {
    use sha2::{Digest, Sha256};
    let mut input = Vec::with_capacity(32 + host.len() + 6);
    input.extend_from_slice(key);
    input.extend_from_slice(host.as_bytes());
    input.extend_from_slice(format!(":{port}").as_bytes());
    let digest = Sha256::digest(&input);
    let mut label = String::with_capacity(25);
    label.push('a');
    for byte in &digest[..12] {
        label.push_str(&format!("{byte:02x}"));
    }
    label
}

/// Whether `s` has the shape [`label_for`] produces.
pub(crate) fn is_app_label(s: &str) -> bool {
    s.len() == 25
        && s.starts_with('a')
        && s[1..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// SIGKILL + reap a relay child off the caller's path.
fn kill_relay(mut child: tokio::process::Child) {
    let _ = child.start_kill();
    tokio::spawn(async move {
        let _ = child.wait().await;
    });
}

/// Kill every relay child (graceful daemon shutdown — an orphaned `ssh -N`
/// would linger on the login node).
pub(crate) fn shutdown_relays(state: &AppState) {
    let children: Vec<_> = {
        let mut store = crate::lock(&state.proxies);
        store
            .entries
            .values_mut()
            .filter_map(|e| e.relay.take())
            .collect()
    };
    for child in children {
        kill_relay(child);
    }
}

/// Periodic idle sweep (also kills the swept entries' relay children).
pub(crate) async fn sweeper(state: Arc<AppState>) {
    let mut tick = tokio::time::interval(Duration::from_secs(600));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let children = crate::lock(&state.proxies).purge();
        for child in children {
            kill_relay(child);
        }
    }
}

// --- mint-time policy ----------------------------------------------------------

/// Where a requested target host sits relative to this daemon.
#[derive(Debug, PartialEq, Clone, Copy)]
pub(crate) enum HostClass {
    Loopback,
    SelfHost,
    ComputeNode,
    Other,
}

/// The ssh `-N -L` relay second hop exists for ONE case: a service bound to an
/// allocated compute node's loopback. It must never fire for anything else —
/// a confirmed ordinary remote whose direct probe fails is simply unreachable,
/// not a reason to `ssh <that host>` with the user's agent and disabled
/// host-key checking (codex round 5 P2).
fn relay_allowed(class: HostClass) -> bool {
    matches!(class, HostClass::ComputeNode)
}

/// Is a cached route still usable for the entry's CURRENT class? `Direct` always
/// is (retrying a direct dial is harmless). A cached `Relay` is not once the
/// class no longer permits one — a re-mint can flip a compute node to a
/// confirmed `Other` when its allocation ends, and an ssh `-L` tunnel must
/// never outlive the class that justified it (codex round 6).
fn cached_route_usable(route: Route, class: HostClass) -> bool {
    match route {
        Route::Direct => true,
        Route::Relay(_) => relay_allowed(class),
    }
}

pub(crate) fn is_loopback_host(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Hostname charset sanity: DNS-ish labels only (also excludes whitespace,
/// `@`, `:` — so no userinfo smuggling into the ssh relay argv).
fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && !host.starts_with('-')
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' || c == ':')
        && (!host.contains(':') || host.parse::<IpAddr>().is_ok())
}

/// First DNS label, lowercased ("sh03-ln06.int" -> "sh03-ln06").
fn short_label(host: &str) -> String {
    host.split('.').next().unwrap_or(host).to_ascii_lowercase()
}

/// Does `host` name `trusted` closely enough to skip the user confirmation the
/// proxy relies on? Either an exact, case-insensitive match, or a BARE short
/// name (no dot) equal to `trusted`'s first label — the ordinary case where an
/// app prints `sh03-09n14` but the daemon knows the node as `sh03-09n14.int`.
///
/// A DOTTED host is trusted ONLY by exact match. Matching on the short label
/// alone would wave through `trusted.attacker.example`: an attacker can stand
/// up a host whose first label coincides with the daemon's own name or an
/// allocated node, and short-label matching would auto-open it as a
/// same-origin pane without the confirmation gate (P1, codex round 4).
fn host_matches(host: &str, trusted: &str) -> bool {
    host.eq_ignore_ascii_case(trusted)
        || (!host.contains('.') && short_label(host) == short_label(trusted))
}

/// Expand a Slurm nodelist expression conservatively: `a[1-3,7],b02` →
/// a1 a2 a3 a7 b02. Zero-padding is preserved; anything unparseable is kept
/// verbatim (it then only matches exactly). Capped — a giant allocation must
/// not balloon the allowlist.
fn expand_nodelist(list: &str, cap: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut item = String::new();
    let mut items = Vec::new();
    for c in list.chars() {
        match c {
            '[' => {
                depth += 1;
                item.push(c);
            }
            ']' => {
                depth = depth.saturating_sub(1);
                item.push(c);
            }
            ',' if depth == 0 => {
                items.push(std::mem::take(&mut item));
            }
            _ => item.push(c),
        }
    }
    if !item.is_empty() {
        items.push(item);
    }
    for it in items {
        if out.len() >= cap {
            break;
        }
        match (it.find('['), it.rfind(']')) {
            (Some(open), Some(close)) if close == it.len() - 1 && open < close => {
                let prefix = &it[..open];
                let body = &it[open + 1..close];
                for part in body.split(',') {
                    if out.len() >= cap {
                        break;
                    }
                    if let Some((a, b)) = part.split_once('-') {
                        let width = a.len();
                        if let (Ok(lo), Ok(hi)) = (a.parse::<u64>(), b.parse::<u64>()) {
                            // saturating: a pathological node number must not
                            // overflow (debug panic) before the out.len() cap.
                            for n in lo..=hi.min(lo.saturating_add(cap as u64)) {
                                if out.len() >= cap {
                                    break;
                                }
                                out.push(format!("{prefix}{n:0width$}"));
                            }
                            continue;
                        }
                    }
                    out.push(format!("{prefix}{part}"));
                }
            }
            _ => out.push(it),
        }
    }
    out
}

async fn classify_host(state: &AppState, host: &str) -> HostClass {
    if is_loopback_host(host) {
        return HostClass::Loopback;
    }
    if host_matches(host, &state.hostname) {
        return HostClass::SelfHost;
    }
    // A node one of the user's own Slurm jobs runs on is theirs to reach.
    // Only RUNNING jobs have a real nodelist in `nodes`; for a pending job
    // that field is Slurm's pending-reason text, not a nodelist (matches the
    // UI's nodeCandidates filter). The nodelist is short names — a probed
    // target is too (nodeCandidates), so host_matches auto-allows only a bare
    // node name, never `<node>.attacker.example`.
    let snapshot = state.compute.snapshot(false).await;
    if snapshot.scheduler == "slurm" {
        for job in snapshot.jobs.iter().filter(|j| j.state == "RUNNING") {
            for node in expand_nodelist(&job.nodes, 512) {
                if host_matches(host, &node) {
                    return HostClass::ComputeNode;
                }
            }
        }
    }
    HostClass::Other
}

/// Why a target is not openable without more from the caller.
#[derive(Debug, PartialEq)]
pub(crate) enum Refusal {
    /// Not a host name or IP literal (or port 0).
    Invalid,
    /// Outside the auto allowlist: only an explicit user confirmation opens it.
    ConfirmRequired,
    /// The daemon's own port on this host (a same-origin loop).
    Daemon,
}

/// Brackets and surrounding whitespace off a requested host (`[::1]`).
pub(crate) fn normalize_host(raw: &str) -> String {
    raw.trim().trim_matches(['[', ']']).to_string()
}

/// THE mint allowlist, shared by every way a target gets opened (the UI's
/// mint and the agent `open_browser` tool), so the two can never disagree
/// about what is reachable without a person confirming it. `host` must
/// already be normalized ([`normalize_host`]).
pub(crate) async fn check_target(
    state: &AppState,
    host: &str,
    port: u16,
) -> Result<HostClass, Refusal> {
    if !valid_host(host) || port == 0 {
        return Err(Refusal::Invalid);
    }
    let class = classify_host(state, host).await;
    if class == HostClass::Other {
        return Err(Refusal::ConfirmRequired);
    }
    if port == state.port && matches!(class, HostClass::Loopback | HostClass::SelfHost) {
        return Err(Refusal::Daemon);
    }
    Ok(class)
}

// --- REST: mint / list / revoke / health ----------------------------------------

#[derive(Deserialize)]
pub(crate) struct MintReq {
    host: String,
    port: u16,
    /// The user explicitly confirmed a target outside the auto allowlist.
    #[serde(default)]
    confirm: bool,
}

/// POST /api/v1/proxy {host, port, confirm?} — mint (or refresh) the proxy
/// session for a target. Idempotent per host:port.
pub(crate) async fn create_proxy(
    State(state): State<Arc<AppState>>,
    Json(req): Json<MintReq>,
) -> Response {
    let host = normalize_host(&req.host);
    let class = match check_target(&state, &host, req.port).await {
        Ok(class) => class,
        // A confirmed foreign host is dialed directly; the daemon-port rule
        // only ever concerns loopback and this host, never an `Other`.
        Err(Refusal::ConfirmRequired) if req.confirm => HostClass::Other,
        Err(Refusal::Invalid) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": "invalid target host/port"})),
            )
                .into_response();
        }
        Err(Refusal::ConfirmRequired) => {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({
                    "error": "confirm_required",
                    "detail": format!("{host} is not this host, loopback, or one of your compute nodes"),
                })),
            )
                .into_response();
        }
        // The daemon itself is not a proxy target (a same-origin loop).
        Err(Refusal::Daemon) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": "that port is chimaera itself"})),
            )
                .into_response();
        }
    };

    let id = mint_entry(&state, &host, req.port, class);
    tracing::info!(%id, %host, port = req.port, "proxy session minted");
    // `url` is path mode's; `label`, when app origins are on, names the app's
    // own origin, `http://<label>.localhost:<the port this window reaches the
    // daemon on>`.
    let mut body = json!({
        "id": id,
        "host": host,
        "port": req.port,
        "url": format!("/proxy/{id}/"),
    });
    if let Some(label) = label_of(&state, &id) {
        body["label"] = json!(label);
    }
    Json(body).into_response()
}

/// The app-origin label of a live proxy id, when app origins are on.
pub(crate) fn label_of(state: &AppState, id: &str) -> Option<String> {
    let store = crate::lock(&state.proxies);
    if !store.app_origins {
        return None;
    }
    store.entries.get(id).map(|e| e.label.clone())
}

/// Whether this daemon hands out app origins ([`ProxyStore::set_app_origins`]).
pub(crate) fn app_origins_on(state: &AppState) -> bool {
    crate::lock(&state.proxies).app_origins
}

/// The live proxy id an app-origin label names, and its target.
pub(crate) fn by_label(state: &AppState, label: &str) -> Option<(String, String, u16)> {
    crate::lock(&state.proxies)
        .entries
        .iter()
        .find(|(_, e)| e.label == label)
        .map(|(id, e)| (id.clone(), e.host.clone(), e.port))
}

/// Remember the document an app origin is about to serve (bounded; a longer
/// one is forgotten rather than cut).
fn note_document(state: &AppState, id: &str, path_and_query: &str) {
    if let Some(e) = crate::lock(&state.proxies).entries.get_mut(id) {
        e.last_document =
            (path_and_query.len() <= DOCUMENT_MAX).then(|| path_and_query.to_string());
    }
}

/// Mint (or refresh) the entry for an allowlisted target, without the HTTP
/// route's `confirm` path: the agent browser's app engine loads its pages
/// through `/proxy/{id}{path}` exactly like a pane. `Err` is the same
/// refusal [`check_target`] gives.
pub(crate) async fn mint(state: &AppState, host: &str, port: u16) -> Result<String, Refusal> {
    let host = normalize_host(host);
    let class = check_target(state, &host, port).await?;
    let id = mint_entry(state, &host, port, class);
    tracing::info!(%id, %host, port, "proxy session minted for the agent browser");
    Ok(id)
}

/// The target a live proxy id is pinned to (the agent browser reports page
/// URLs in the agent's terms, `http://host:port/path`, not `/proxy/{id}`).
pub(crate) fn target_of(state: &AppState, id: &str) -> Option<(String, u16)> {
    crate::lock(&state.proxies)
        .entries
        .get(id)
        .map(|e| (e.host.clone(), e.port))
}

/// Insert or refresh the entry for `host:port` (already classified) and
/// return its id. Relay children evicted on the way are killed outside the
/// store lock.
fn mint_entry(state: &AppState, host: &str, port: u16, class: HostClass) -> String {
    let (id, evicted) = {
        let mut store = crate::lock(&state.proxies);
        let mut evicted = store.purge();
        if let Some((id, entry)) = store
            .entries
            .iter_mut()
            .find(|(_, e)| e.host == host && e.port == port)
        {
            entry.last_used = Instant::now();
            // A re-mint is a fresh classification: refresh the stored class and
            // reset the revalidation clock (the caller's gate already re-ran
            // classify_host). A CHANGED class invalidates the proven
            // route — most importantly, a compute node whose allocation ended
            // and is now a confirmed Other must not keep its ssh relay: drop
            // the route and kill the orphaned child (outside the lock, below).
            if entry.class != class {
                entry.route = None;
                if let Some(child) = entry.relay.take() {
                    evicted.push(child);
                }
            }
            entry.class = class;
            entry.revalidated_at = Instant::now();
            (id.clone(), evicted)
        } else {
            if store.entries.len() >= MAX_PROXIES {
                // Evict the most idle entry — the cap protects memory, not
                // correctness (an evicted pane transparently re-mints).
                if let Some(oldest) = store
                    .entries
                    .iter()
                    .min_by_key(|(_, e)| e.last_used)
                    .map(|(id, _)| id.clone())
                {
                    if let Some(mut e) = store.entries.remove(&oldest) {
                        if let Some(child) = e.relay.take() {
                            evicted.push(child);
                        }
                    }
                }
            }
            let id = format!("p-{}", &chimaera_core::generate_token()[..32]);
            let label = label_for(&store.label_key, host, port);
            store.entries.insert(
                id.clone(),
                ProxyEntry {
                    host: host.to_string(),
                    port,
                    label,
                    last_document: None,
                    last_used: Instant::now(),
                    class,
                    revalidated_at: Instant::now(),
                    route: None,
                    probe: Arc::new(tokio::sync::Mutex::new(())),
                    relay: None,
                },
            );
            (id, evicted)
        }
    };
    for child in evicted {
        kill_relay(child);
    }
    id
}

/// GET /api/v1/proxy — the live sessions (debugging / UI reconciliation).
pub(crate) async fn list_proxies(State(state): State<Arc<AppState>>) -> Response {
    let store = crate::lock(&state.proxies);
    let list: Vec<_> = store
        .entries
        .iter()
        .map(|(id, e)| {
            json!({
                "id": id,
                "host": e.host,
                "port": e.port,
                "label": e.label,
                "idle_secs": e.last_used.elapsed().as_secs(),
                "via": e.route.map(|r| match r { Route::Direct => "direct", Route::Relay(_) => "relay" }),
            })
        })
        .collect();
    Json(json!({"proxies": list})).into_response()
}

/// DELETE /api/v1/proxy/{id} — revoke a session (pane closed).
pub(crate) async fn delete_proxy(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Response {
    let child = {
        let mut store = crate::lock(&state.proxies);
        store.entries.remove(&id).and_then(|mut e| e.relay.take())
    };
    if let Some(child) = child {
        kill_relay(child);
    }
    StatusCode::NO_CONTENT.into_response()
}

/// GET /api/v1/proxy/{id}/health — dial the target and report. Doubles as the
/// mounted pane's keep-alive (refreshes the idle clock).
pub(crate) async fn proxy_health(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Response {
    match dial(&state, &id).await {
        Ok((stream, route)) => {
            drop(stream);
            // Where the app's page is, for a pane whose frame is on the app's
            // own origin (cross-origin: it can't read the location itself).
            let document = crate::lock(&state.proxies)
                .entries
                .get(&id)
                .and_then(|e| e.last_document.clone());
            Json(json!({
                "ok": true,
                "via": match route { Route::Direct => "direct", Route::Relay(_) => "relay" },
                "document": document,
            }))
            .into_response()
        }
        Err(DialError::Expired) => (
            StatusCode::NOT_FOUND,
            Json(json!({"ok": false, "error": "expired"})),
        )
            .into_response(),
        Err(DialError::Unreachable(detail)) => {
            Json(json!({"ok": false, "error": "unreachable", "detail": detail})).into_response()
        }
    }
}

// --- dialing (direct, then the ssh second hop) -----------------------------------

enum DialError {
    /// No such proxy session (expired / revoked / daemon restarted).
    Expired,
    Unreachable(String),
}

/// One entry's dialing ingredients, snapshotted outside the store lock.
struct DialPlan {
    host: String,
    port: u16,
    class: HostClass,
    revalidated_at: Instant,
    route: Option<Route>,
    probe: Arc<tokio::sync::Mutex<()>>,
}

fn plan(state: &AppState, id: &str) -> Option<DialPlan> {
    let mut store = crate::lock(&state.proxies);
    let e = store.entries.get_mut(id)?;
    e.last_used = Instant::now();
    Some(DialPlan {
        host: e.host.clone(),
        port: e.port,
        class: e.class,
        revalidated_at: e.revalidated_at,
        route: e.route,
        probe: e.probe.clone(),
    })
}

/// Refresh a compute-node entry's ownership clock after a successful re-check.
fn mark_revalidated(state: &AppState, id: &str) {
    if let Some(e) = crate::lock(&state.proxies).entries.get_mut(id) {
        e.revalidated_at = Instant::now();
    }
}

/// Drop an entry whose compute-node ownership lapsed (the allocation ended),
/// killing any relay child off the lock. The pane sees `expired` and re-mints —
/// which now re-classifies the host and demands confirmation if it's foreign.
fn expire(state: &AppState, id: &str) {
    let child = {
        let mut store = crate::lock(&state.proxies);
        store.entries.remove(id).and_then(|mut e| e.relay.take())
    };
    if let Some(child) = child {
        kill_relay(child);
    }
    tracing::info!(%id, "compute-node proxy expired: node no longer in a running job");
}

async fn connect_route(host: &str, port: u16, route: Route) -> std::io::Result<TcpStream> {
    let attempt = async {
        match route {
            Route::Direct => TcpStream::connect((host, port)).await,
            Route::Relay(local) => TcpStream::connect(("127.0.0.1", local)).await,
        }
    };
    match tokio::time::timeout(CONNECT_TIMEOUT, attempt).await {
        Ok(r) => r,
        Err(_) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "connect timed out",
        )),
    }
}

/// Dial a proxy session's target: cached route fast path, else probe (direct
/// TCP first, then the daemon-side `ssh -N -L` relay for loopback-bound
/// services on compute nodes). Returns the stream and the route used.
async fn dial(state: &AppState, id: &str) -> Result<(TcpStream, Route), DialError> {
    let p = plan(state, id).ok_or(DialError::Expired)?;

    // A compute-node session is the user's only for as long as the allocation
    // is. Re-verify ownership when the stored check has gone stale (cheap — the
    // compute snapshot is itself cached), so a mounted pane's health pings
    // cannot keep an id alive dialing a node whose job ended and was handed to
    // another user (codex round 5 P1).
    if p.class == HostClass::ComputeNode && p.revalidated_at.elapsed() > REVALIDATE_TTL {
        if classify_host(state, &p.host).await == HostClass::ComputeNode {
            mark_revalidated(state, id);
        } else {
            expire(state, id);
            return Err(DialError::Expired);
        }
    }

    // Fast path: a proven route, no locks held. A cached route is honored only
    // while the current class still permits it — an ssh relay must never
    // outlive a drop to a non-relay class (codex round 6); an unusable one
    // clears and re-probes below (direct-only for a non-relay class).
    if let Some(route) = p.route {
        if cached_route_usable(route, p.class) {
            if let Ok(s) = connect_route(&p.host, p.port, route).await {
                return Ok((s, route));
            }
        }
        // Route went stale (server restarted, relay died) or the class revoked
        // it: clear and reprobe.
        let dead_relay = {
            let mut store = crate::lock(&state.proxies);
            store.entries.get_mut(id).and_then(|e| {
                e.route = None;
                e.relay.take()
            })
        };
        if let Some(child) = dead_relay {
            kill_relay(child);
        }
    }

    // Probe under the entry's single-flight lock.
    let _guard = p.probe.lock().await;
    // Someone else may have proven a route while we waited.
    let fresh = plan(state, id).ok_or(DialError::Expired)?;
    if let Some(route) = fresh.route {
        if let Ok(s) = connect_route(&fresh.host, fresh.port, route).await {
            return Ok((s, route));
        }
    }

    let host = fresh.host;
    let port = fresh.port;
    // The ssh relay second hop is for compute nodes only (see `relay_allowed`).
    // A direct-only target — loopback, the daemon's own host, or a confirmed
    // ordinary remote — gets the full connect timeout and, if the direct dial
    // fails, is simply unreachable: we never ssh to it. A compute node fails
    // fast on the direct probe so the relay attempt can follow.
    let relay_ok = relay_allowed(fresh.class);
    let direct_timeout = if relay_ok {
        DIRECT_PROBE_TIMEOUT
    } else {
        CONNECT_TIMEOUT
    };
    let direct =
        tokio::time::timeout(direct_timeout, TcpStream::connect((host.as_str(), port))).await;
    match direct {
        Ok(Ok(stream)) => {
            set_route(state, id, Route::Direct, None);
            return Ok((stream, Route::Direct));
        }
        _ if !relay_ok => {
            return Err(DialError::Unreachable(format!(
                "nothing is listening on {host}:{port}"
            )));
        }
        _ => {}
    }

    // Second hop: the target is a compute node whose service may be bound to
    // its loopback — stand up ssh -N -L and connect through it.
    let (child, local) = start_relay(&host, port)
        .await
        .map_err(DialError::Unreachable)?;
    match connect_route(&host, port, Route::Relay(local)).await {
        Ok(stream) => {
            set_route(state, id, Route::Relay(local), Some(child));
            Ok((stream, Route::Relay(local)))
        }
        Err(err) => {
            kill_relay(child);
            Err(DialError::Unreachable(format!(
                "relay to {host} came up but {host}:{port} refused: {err}"
            )))
        }
    }
}

fn set_route(state: &AppState, id: &str, route: Route, relay: Option<tokio::process::Child>) {
    let orphan = {
        let mut store = crate::lock(&state.proxies);
        match store.entries.get_mut(id) {
            // The class can change while a probe runs (a re-mint after the
            // allocation ended). Only store a route the CURRENT class still
            // permits — otherwise a stale compute-node probe would write its
            // relay back onto a now-Other entry, and a waiter reading
            // `fresh.route` could use it before the next dial clears it (codex
            // round 7). Orphan the incoming child in that case.
            Some(e) if cached_route_usable(route, e.class) => {
                e.route = Some(route);
                std::mem::replace(&mut e.relay, relay)
            }
            // Class no longer permits this route, or the entry was revoked
            // mid-probe: don't store it, and don't leak the child.
            _ => relay,
        }
    };
    if let Some(child) = orphan {
        kill_relay(child);
    }
}

/// Spawn `ssh -N -L` to `host` and wait for the local forward to accept.
/// BatchMode: the daemon has no tty and no askpass — login→compute-node ssh
/// is hostbased/agent on clusters; anything interactive fails honestly.
async fn start_relay(host: &str, port: u16) -> Result<(tokio::process::Child, u16), String> {
    let local = {
        let sock = std::net::TcpListener::bind(("127.0.0.1", 0))
            .map_err(|e| format!("no local port for the relay: {e}"))?;
        sock.local_addr()
            .map_err(|e| format!("no local port for the relay: {e}"))?
            .port()
    };
    let mut ssh = tokio::process::Command::new("ssh");
    #[cfg(windows)]
    ssh.creation_flags(chimaera_core::CREATE_NO_WINDOW);
    let mut child = ssh
        .args([
            "-o",
            "BatchMode=yes",
            "-o",
            "ExitOnForwardFailure=yes",
            // Login-node OpenSSH can be ancient (one production cluster's rejects
            // `accept-new` — found live, again). `no` + a null known_hosts is
            // the old-ssh-safe form, and right for cluster-internal hops
            // anyway: node host keys churn on reimage, and the login→node
            // trust is hostbased, not TOFU (the chained tunnel rung's exact
            // reasoning — chimaera-remote::spawn_chained_node_tunnel).
            "-o",
            "StrictHostKeyChecking=no",
            "-o",
            NULL_KNOWN_HOSTS,
            "-o",
            "ConnectTimeout=10",
            "-o",
            "ServerAliveInterval=30",
            "-o",
            "ServerAliveCountMax=3",
            "-N",
            "-L",
        ])
        .arg(format!("127.0.0.1:{local}:127.0.0.1:{port}"))
        .arg(host)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("could not run ssh for the {host} relay: {e}"))?;

    let deadline = Instant::now() + RELAY_START_TIMEOUT;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            // Bounded read of ssh's last words — the honest error.
            let mut msg = String::new();
            if let Some(mut err) = child.stderr.take() {
                use tokio::io::AsyncReadExt;
                let mut buf = vec![0u8; 4096];
                if let Ok(Ok(n)) =
                    tokio::time::timeout(Duration::from_millis(500), err.read(&mut buf)).await
                {
                    msg = String::from_utf8_lossy(&buf[..n]).trim().to_string();
                }
            }
            return Err(format!(
                "ssh relay to {host} exited ({status}){}",
                if msg.is_empty() {
                    String::new()
                } else {
                    format!(": {msg}")
                }
            ));
        }
        if TcpStream::connect(("127.0.0.1", local)).await.is_ok() {
            return Ok((child, local));
        }
        if Instant::now() >= deadline {
            kill_relay(child);
            return Err(format!("ssh relay to {host} timed out"));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

// --- header hygiene + rewrites ---------------------------------------------------

const HOP_BY_HOP: [HeaderName; 8] = [
    header::CONNECTION,
    HeaderName::from_static("keep-alive"),
    header::PROXY_AUTHENTICATE,
    header::PROXY_AUTHORIZATION,
    header::TE,
    header::TRAILER,
    header::TRANSFER_ENCODING,
    header::UPGRADE,
];

/// Remove hop-by-hop headers (the static set plus anything the Connection
/// header names). Returns the Upgrade header value if the message asked for
/// an upgrade, so the caller can re-add the pair toward the other hop.
fn strip_hop_by_hop(headers: &mut HeaderMap) -> Option<HeaderValue> {
    let upgrade = headers.get(header::UPGRADE).cloned();
    let named: Vec<HeaderName> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|t| t.trim().parse::<HeaderName>().ok())
        .collect();
    for name in named {
        headers.remove(&name);
    }
    for name in HOP_BY_HOP {
        headers.remove(&name);
    }
    upgrade
}

fn wants_upgrade(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|t| t.trim().eq_ignore_ascii_case("upgrade"))
        && headers.contains_key(header::UPGRADE)
}

/// How the upstream server sees its own host — what its Host/Origin checks
/// validate against. When we reach it over loopback (a local loopback target,
/// or ANY target through the ssh relay, which forwards to the node's
/// 127.0.0.1) it is a loopback-bound server that only trusts localhost:
/// Jupyter's `allow_remote_access` 403s any other Host outright, before the
/// token is even read (found live on a compute node). Present loopback there;
/// keep the real host only for a directly-dialed routable target, which may
/// name-based-vhost on it.
fn upstream_host(host: &str, route: Route) -> String {
    if matches!(route, Route::Relay(_)) || is_loopback_host(host) {
        "127.0.0.1".to_string()
    } else {
        host.to_string()
    }
}

/// Map an absolute-path (or target-absolute) Location back under the proxy
/// prefix. Relative and foreign locations pass through untouched.
fn rewrite_location(loc: &str, id: &str, host: &str, port: u16) -> Option<String> {
    if loc.starts_with('/') && !loc.starts_with("//") {
        return Some(format!("/proxy/{id}{loc}"));
    }
    for scheme in ["http", "https"] {
        for authority in [format!("{host}:{port}"), host.to_string()] {
            let origin = format!("{scheme}://{authority}");
            if let Some(rest) = loc.strip_prefix(&origin) {
                if rest.is_empty() {
                    return Some(format!("/proxy/{id}/"));
                }
                if rest.starts_with('/') {
                    return Some(format!("/proxy/{id}{rest}"));
                }
            }
        }
    }
    None
}

/// Rebuild the Referer a proxied app sees so it looks like a same-origin
/// referer on the app's own authority (some apps CSRF-check it), and so the
/// proxy id never leaks upstream in a URL.
fn map_referer(referer: &str, id: &str, host: &str, port: u16) -> Option<String> {
    let uri: Uri = referer.parse().ok()?;
    let mut path = uri.path_and_query().map(|pq| pq.to_string())?;
    if let Some(rest) = path.strip_prefix(&format!("/proxy/{id}")) {
        path = if rest.is_empty() {
            "/".into()
        } else {
            rest.into()
        };
    }
    Some(format!("http://{host}:{port}{path}"))
}

/// The rescue id named by our cookie, if any.
fn cookie_rescue_id(headers: &HeaderMap) -> Option<String> {
    for value in headers.get_all(header::COOKIE) {
        let Ok(s) = value.to_str() else { continue };
        for pair in s.split(';') {
            if let Some((k, v)) = pair.split_once('=') {
                if k.trim() == RESCUE_COOKIE && !v.trim().is_empty() {
                    return Some(v.trim().to_string());
                }
            }
        }
    }
    None
}

/// The rescue id named by a `/proxy/{id}/…` Referer, if any.
fn referer_rescue_id(headers: &HeaderMap) -> Option<String> {
    let referer = headers.get(header::REFERER)?.to_str().ok()?;
    let uri: Uri = referer.parse().ok()?;
    let rest = uri.path().strip_prefix("/proxy/")?;
    let id = rest.split('/').next()?;
    if id.starts_with("p-") && id.len() > 8 {
        Some(id.to_string())
    } else {
        None
    }
}

/// Strip our own cookies (the rescue cookie, an app origin's ticket and its
/// probe) from what goes upstream; every other cookie (the app's _xsrf,
/// session cookies) passes through.
fn strip_own_cookies(headers: &mut HeaderMap) {
    let kept: Vec<HeaderValue> = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|s| {
            let kept: Vec<&str> = s
                .split(';')
                .map(str::trim)
                .filter(|p| {
                    p.split_once('=').is_none_or(|(k, _)| {
                        !matches!(k.trim(), RESCUE_COOKIE | APP_COOKIE | PROBE_COOKIE)
                    })
                })
                .collect();
            if kept.is_empty() {
                None
            } else {
                HeaderValue::from_str(&kept.join("; ")).ok()
            }
        })
        .collect();
    headers.remove(header::COOKIE);
    for v in kept {
        headers.append(header::COOKIE, v);
    }
}

/// Whether this request is a document/iframe navigation (claims the rescue
/// cookie). Sec-Fetch-Dest is the modern truth; the Accept sniff covers
/// clients that omit it.
fn is_doc_navigation(headers: &HeaderMap) -> bool {
    if let Some(dest) = headers.get("sec-fetch-dest").and_then(|v| v.to_str().ok()) {
        return matches!(dest, "document" | "iframe" | "frame");
    }
    headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|a| a.contains("text/html"))
}

// --- referrer floor ------------------------------------------------------------------

/// Policies that never put a URL's path in a cross-origin `Referer`. The
/// `/proxy/{id}` path IS the capability (the data plane is unauthenticated),
/// so a pane's page may choose any of these and nothing weaker.
const STRONG_REFERRER_POLICIES: [&str; 6] = [
    "no-referrer",
    "same-origin",
    "origin",
    "strict-origin",
    "origin-when-cross-origin",
    "strict-origin-when-cross-origin",
];

/// Recognized policies that send the full URL (path included) cross-origin.
const WEAK_REFERRER_POLICIES: [&str; 2] = ["unsafe-url", "no-referrer-when-downgrade"];

/// The policy a browser would apply from these headers: every
/// `Referrer-Policy` line read as one comma list, the LAST recognized token
/// wins and unknown tokens are skipped (the Referrer Policy spec's parse).
/// Matched case-insensitively, as Chromium does. `None` when nothing is
/// recognized or a value isn't text.
fn effective_referrer_policy(headers: &HeaderMap) -> Option<&'static str> {
    let mut effective = None;
    for value in headers.get_all(header::REFERRER_POLICY) {
        // A line that isn't visible ASCII is one bad line, not a reason to
        // forget the tokens before it (a browser skips it the same way).
        let Ok(text) = value.to_str() else {
            continue;
        };
        for token in text.split(',').map(str::trim) {
            if let Some(known) = STRONG_REFERRER_POLICIES
                .iter()
                .chain(WEAK_REFERRER_POLICIES.iter())
                .find(|p| p.eq_ignore_ascii_case(token))
            {
                effective = Some(*known);
            }
        }
    }
    effective
}

/// Leave exactly one `Referrer-Policy` line: the app's effective policy when it
/// is at least as strict as `same-origin`'s guarantee (no cross-origin path),
/// else `same-origin`. Writing the single canonical token, never the app's
/// list, means a browser that matches case-sensitively or doesn't know a newer
/// token can't fall back to an earlier, weaker one. A page's own
/// `<meta name="referrer">` or `referrerpolicy=` still overrides this (bodies
/// are opaque here; see docs/features/browser-pane.md).
fn floor_referrer_policy(headers: &mut HeaderMap) {
    let policy = effective_referrer_policy(headers)
        .filter(|p| STRONG_REFERRER_POLICIES.contains(p))
        .unwrap_or("same-origin");
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static(policy));
}

// --- error pages ------------------------------------------------------------------

/// A quiet, theme-neutral page for proxy failures — this renders inside the
/// pane's iframe, so it must not look like a raw browser error.
fn error_page(status: StatusCode, kind: &str, title: &str, detail: &str) -> Response {
    let body = format!(
        "<!doctype html><meta charset=\"utf-8\">\
         <meta name=\"color-scheme\" content=\"light dark\">\
         <style>body{{display:flex;align-items:center;justify-content:center;height:100vh;\
         margin:0;font:13px/1.6 -apple-system,'Segoe UI',sans-serif;color:#888}}\
         div{{max-width:26rem;text-align:center;padding:0 1rem}}\
         b{{font-weight:600;color:#666}}@media(prefers-color-scheme:dark){{b{{color:#aaa}}}}</style>\
         <div><b>{}</b><br>{}</div>",
        html_escape(title),
        html_escape(detail),
    );
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .header("x-chimaera-proxy", kind)
        .body(Body::from(body))
        .unwrap_or_else(|_| status.into_response())
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

// --- the data plane -----------------------------------------------------------------

/// ANY /proxy/{id} and ANY /proxy/{id}/{*path} — the ticketed forwarder. The
/// wildcard is parsed off the raw URI (axum's Path decodes percent-escapes,
/// which must survive verbatim on a proxy).
pub(crate) async fn data_plane(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let path = req.uri().path();
    let Some(rest) = path.strip_prefix("/proxy/") else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let (id, upstream_path) = match rest.split_once('/') {
        Some((id, tail)) => (id.to_string(), format!("/{tail}")),
        None => {
            // /proxy/{id} bare: redirect to the slashed form so the app's
            // relative URLs resolve under the prefix.
            let id = rest.to_string();
            let query = req
                .uri()
                .query()
                .map(|q| format!("?{q}"))
                .unwrap_or_default();
            return Response::builder()
                .status(StatusCode::TEMPORARY_REDIRECT)
                .header(header::LOCATION, format!("/proxy/{id}/{query}"))
                .header(header::REFERRER_POLICY, "same-origin")
                .body(Body::empty())
                .unwrap_or_else(|_| StatusCode::TEMPORARY_REDIRECT.into_response());
        }
    };
    let query = req
        .uri()
        .query()
        .map(|q| format!("?{q}"))
        .unwrap_or_default();
    forward(
        state,
        id,
        format!("{upstream_path}{query}"),
        Mode::Path,
        req,
    )
    .await
}

/// How a request reached the forwarder, which decides the response fixups.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Mode {
    /// `/proxy/{id}/…`: redirects re-prefixed, documents claim the rescue
    /// cookie.
    Path,
    /// A root-form path rescued by [`fallback`]: forwarded as is.
    Rescue,
    /// The app's own origin (`app_origin`). `frame_port` is the port the
    /// browser reached the daemon on (the workbench's, which may frame it).
    Origin { frame_port: Option<u16> },
}

/// The router fallback: embedded UI assets first, then the proxy rescue for
/// absolute-path apps (Jupyter with base_url `/` asks for `/static/…`,
/// `/api/kernels/…` — paths that escape any prefix), then the SPA rules.
pub(crate) async fn fallback(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let path = req.uri().path().to_string();

    let trimmed = path.trim_start_matches('/');
    if !trimmed.is_empty() {
        if let Some(resp) = assets::try_serve(trimmed) {
            return resp;
        }
    }

    // The proxy rescue. Reserved daemon namespaces are never proxied, so a
    // stale cookie cannot shadow real (or future) chimaera surface. /assets
    // is deliberately NOT reserved: chimaera's own chunks were already tried
    // above, and Vite-built apps (marimo) load their bundles from absolute
    // /assets/… paths that need the rescue.
    const RESERVED: [&str; 7] = [
        "/api/v1",
        "/ws/",
        "/proxy/",
        "/raw/",
        "/download/",
        "/agent-events/",
        "/mcp/",
    ];
    let reserved = RESERVED.iter().any(|p| path.starts_with(p));
    // A TOP-LEVEL document navigation is the workbench itself — a pane
    // iframe's navigations arrive as dest=iframe — so rescuing it would hand
    // the whole UI over to the proxied app on the user's next reload. The
    // bare "/" (the app shell) is protected unconditionally, fetch metadata
    // or not.
    let top_level_doc = req
        .headers()
        .get("sec-fetch-dest")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|d| d.eq_ignore_ascii_case("document"));
    if !reserved && path != "/" && !top_level_doc && req.headers().get(LOOP_GUARD).is_none() {
        // The requesting page's Referer names the exact app; the cookie
        // covers what carries no Referer (WebSocket handshakes, redirected
        // navigations). But `/assets/` is chimaera's OWN chunk namespace too:
        // a proxied app's asset carries a `/proxy/{id}` Referer (rescued by
        // the first branch), while a STALE workbench chunk after a redeploy
        // carries the workbench's own Referer and must fall through to the
        // `/assets/` 404 below — never be cookie-rescued to the app (which
        // would hand it 200 HTML, silently breaking the SPA). So skip the
        // bare-cookie fallback under `/assets/`; referer rescue still serves
        // a proxied app's bundles.
        let cookie_ok = !path.starts_with("/assets/");
        let id = referer_rescue_id(req.headers())
            .filter(|id| plan(&state, id).is_some())
            .or_else(|| {
                if cookie_ok {
                    cookie_rescue_id(req.headers()).filter(|id| plan(&state, id).is_some())
                } else {
                    None
                }
            });
        if let Some(id) = id {
            let pq = req
                .uri()
                .path_and_query()
                .map(|pq| pq.to_string())
                .unwrap_or(path.clone());
            return forward(state, id, pq, Mode::Rescue, req).await;
        }
    }

    // The SPA rules, exactly as before the proxy existed: /api stays a JSON
    // 404, and a missing hashed build chunk under /assets/ must 404, not fall
    // back to index.html — a browser holding a stale index.html after a
    // redeploy would otherwise get HTML (200, text/html) for an old
    // `/assets/index-*.js`, fail to parse it as a module, and break silently
    // with no signal to hard-reload. SPA routes (extension-less paths) still
    // get index.html so client-side routing works.
    if path.starts_with("/api") {
        return (StatusCode::NOT_FOUND, Json(json!({"error": "not found"}))).into_response();
    }
    if path.starts_with("/assets/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    assets::try_serve("index.html").unwrap_or_else(|| StatusCode::NOT_FOUND.into_response())
}

/// The forwarder: dial, stream the request up, stream the response back,
/// relaying a WebSocket upgrade as a raw byte tunnel. Every answer — the
/// app's, its redirects and errors, and the proxy's own failure pages — leaves
/// through the referrer floor; a 101 is relayed verbatim (nothing navigates
/// from it).
pub(crate) async fn forward(
    state: Arc<AppState>,
    id: String,
    upstream_pq: String,
    mode: Mode,
    req: Request,
) -> Response {
    let mut resp = forward_inner(state, id, upstream_pq, mode, req).await;
    if resp.status() != StatusCode::SWITCHING_PROTOCOLS {
        floor_referrer_policy(resp.headers_mut());
    }
    resp
}

async fn forward_inner(
    state: Arc<AppState>,
    id: String,
    upstream_pq: String,
    mode: Mode,
    req: Request,
) -> Response {
    if req.method() == Method::CONNECT {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    if req.headers().contains_key(LOOP_GUARD) {
        return error_page(
            StatusCode::BAD_GATEWAY,
            "loop",
            "Proxy loop",
            "This target forwards back to chimaera itself.",
        );
    }

    let (host, port) = match plan(&state, &id) {
        Some(p) => (p.host, p.port),
        None => {
            return error_page(
                StatusCode::NOT_FOUND,
                "expired",
                "Preview session expired",
                "Reopen this page from chimaera to mint a fresh one.",
            )
        }
    };

    let (stream, route) = match dial(&state, &id).await {
        Ok(ok) => ok,
        Err(DialError::Expired) => {
            return error_page(
                StatusCode::NOT_FOUND,
                "expired",
                "Preview session expired",
                "Reopen this page from chimaera to mint a fresh one.",
            )
        }
        Err(DialError::Unreachable(detail)) => {
            return error_page(
                StatusCode::BAD_GATEWAY,
                "unreachable",
                &format!("Can't reach {host}:{port}"),
                &format!("{detail}. Is the server still running?"),
            )
        }
    };

    let (mut send, conn) = match hyper::client::conn::http1::handshake(TokioIo::new(stream)).await {
        Ok(ok) => ok,
        Err(err) => {
            return error_page(
                StatusCode::BAD_GATEWAY,
                "unreachable",
                &format!("Can't reach {host}:{port}"),
                &format!("handshake failed: {err}"),
            )
        }
    };
    tokio::spawn(async move {
        // with_upgrades: the connection hands the socket over after a 101.
        if let Err(err) = conn.with_upgrades().await {
            tracing::debug!(%err, "proxy upstream connection ended");
        }
    });

    // Build the upstream request from the incoming one.
    let (mut parts, body) = req.into_parts();
    let client_upgrade = parts.extensions.remove::<OnUpgrade>();
    let upgrading = wants_upgrade(&parts.headers);
    let upgrade_proto = strip_hop_by_hop(&mut parts.headers);
    strip_own_cookies(&mut parts.headers);

    let up_host = upstream_host(&host, route);
    let authority = format!("{up_host}:{port}");
    if let Ok(v) = HeaderValue::from_str(&authority) {
        parts.headers.insert(header::HOST, v);
    }
    // The proxy is the client from the app's point of view: Origin/Referer
    // move to the app's own authority (Jupyter rejects WS handshakes whose
    // Origin doesn't match its Host), and the proxy id never leaks upstream.
    if parts.headers.contains_key(header::ORIGIN) {
        if let Ok(v) = HeaderValue::from_str(&format!("http://{authority}")) {
            parts.headers.insert(header::ORIGIN, v);
        }
    }
    if let Some(referer) = parts
        .headers
        .get(header::REFERER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
    {
        match map_referer(&referer, &id, &up_host, port)
            .and_then(|r| HeaderValue::from_str(&r).ok())
        {
            Some(v) => {
                parts.headers.insert(header::REFERER, v);
            }
            None => {
                parts.headers.remove(header::REFERER);
            }
        }
    }
    parts.headers.insert(
        HeaderName::from_static(LOOP_GUARD),
        HeaderValue::from_static("1"),
    );
    if upgrading {
        if let Some(proto) = upgrade_proto.clone() {
            parts.headers.insert(header::UPGRADE, proto);
            parts
                .headers
                .insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
        }
    }

    let uri: Uri = match upstream_pq.parse() {
        Ok(u) => u,
        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
    };
    let mut upstream_req = Request::builder()
        .method(parts.method.clone())
        .uri(uri)
        .version(axum::http::Version::HTTP_11)
        .body(body)
        .expect("proxy request build cannot fail");
    *upstream_req.headers_mut() = parts.headers.clone();

    let resp =
        match tokio::time::timeout(RESPONSE_HEAD_TIMEOUT, send.send_request(upstream_req)).await {
            Ok(Ok(resp)) => resp,
            Ok(Err(err)) => {
                return error_page(
                    StatusCode::BAD_GATEWAY,
                    "unreachable",
                    &format!("Can't reach {host}:{port}"),
                    &format!("{err}"),
                )
            }
            Err(_) => {
                return error_page(
                    StatusCode::GATEWAY_TIMEOUT,
                    "unreachable",
                    &format!("{host}:{port} did not answer"),
                    "The server accepted the connection but never sent response headers.",
                )
            }
        };

    // A 101 switches both sides to a raw byte tunnel.
    if resp.status() == StatusCode::SWITCHING_PROTOCOLS {
        let Some(client_upgrade) = client_upgrade else {
            return error_page(
                StatusCode::BAD_GATEWAY,
                "upgrade",
                "Upgrade failed",
                "The app switched protocols but the client connection cannot.",
            );
        };
        let tunnels = crate::lock(&state.proxies).tunnels.clone();
        if tunnels.fetch_add(1, Ordering::SeqCst) >= MAX_TUNNELS {
            tunnels.fetch_sub(1, Ordering::SeqCst);
            return error_page(
                StatusCode::SERVICE_UNAVAILABLE,
                "tunnels",
                "Too many live connections",
                "The daemon's WebSocket tunnel cap was reached.",
            );
        }
        let mut resp = resp;
        let upstream_upgrade = hyper::upgrade::on(&mut resp);
        tokio::spawn(async move {
            struct Release(Arc<AtomicUsize>);
            impl Drop for Release {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, Ordering::SeqCst);
                }
            }
            let _release = Release(tunnels);
            let (client, upstream) = match tokio::join!(client_upgrade, upstream_upgrade) {
                (Ok(c), Ok(u)) => (c, u),
                (c, u) => {
                    tracing::debug!(
                        client_err = c.is_err(),
                        upstream_err = u.is_err(),
                        "proxy upgrade did not complete"
                    );
                    return;
                }
            };
            let mut client = TokioIo::new(client);
            let mut upstream = TokioIo::new(upstream);
            let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
        });

        // Relay the 101 verbatim (Sec-WebSocket-Accept and friends) so the
        // client's own upgrade completes; hyper hands the socket to the task
        // above once this response is written.
        let (parts, _) = resp.into_parts();
        let mut out = Response::builder()
            .status(StatusCode::SWITCHING_PROTOCOLS)
            .body(Body::empty())
            .expect("101 build cannot fail");
        *out.headers_mut() = parts.headers;
        return out;
    }

    // Plain response: stream it back, with header-level fixups only.
    let (mut rparts, rbody) = resp.into_parts();
    strip_hop_by_hop(&mut rparts.headers);
    if let Mode::Origin { frame_port } = mode {
        app_origin::fix_response_headers(&mut rparts.headers, &up_host, port, frame_port);
    }
    if mode == Mode::Path {
        if let Some(loc) = rparts
            .headers
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
        {
            // The app's self-referential absolute redirects use the authority
            // we told it (up_host), so match that when re-prefixing.
            if let Some(mapped) = rewrite_location(loc, &id, &up_host, port) {
                if let Ok(v) = HeaderValue::from_str(&mapped) {
                    rparts.headers.insert(header::LOCATION, v);
                }
            }
        }
    }
    // Documents claim the rescue cookie: from here on, this app owns the
    // origin's unknown-path fallback (until another pane navigates).
    if mode == Mode::Path && is_doc_navigation(&parts.headers) {
        if let Ok(v) = HeaderValue::from_str(&format!(
            "{RESCUE_COOKIE}={id}; Path=/; HttpOnly; SameSite=Strict"
        )) {
            rparts.headers.append(header::SET_COOKIE, v);
        }
    }
    let mut out = Response::new(Body::new(rbody));
    *out.status_mut() = rparts.status;
    *out.headers_mut() = rparts.headers;
    out
}

// --- tests ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    #[test]
    fn nodes_over_one_home_differ_even_without_a_machine_id() {
        use super::machine_salt;
        // No machine-id (stateless image) or a cloned one: the hostname
        // still tells the nodes apart.
        assert_ne!(machine_salt(None, "node1"), machine_salt(None, "node2"));
        assert_ne!(
            machine_salt(Some("abc"), "node1"),
            machine_salt(Some("abc"), "node2")
        );
        assert_ne!(
            machine_salt(Some("abc"), "node1"),
            machine_salt(Some("def"), "node1")
        );
        // Stable for the same machine.
        assert_eq!(
            machine_salt(Some("abc"), "node1"),
            machine_salt(Some("abc"), "node1")
        );
    }

    use super::*;

    #[test]
    fn loopback_hosts_classify() {
        assert!(is_loopback_host("localhost"));
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("::1"));
        assert!(!is_loopback_host("sh02-01n58"));
        assert!(!is_loopback_host("10.0.0.1"));
    }

    #[test]
    fn host_charset_rejects_smuggling() {
        assert!(valid_host("sh02-01n58"));
        assert!(valid_host("node.cluster.edu"));
        assert!(valid_host("::1"));
        assert!(!valid_host("user@host"));
        assert!(!valid_host("host -oProxyCommand=evil"));
        assert!(!valid_host("-oProxyCommand=evil"));
        assert!(!valid_host(""));
        assert!(!valid_host("host:22")); // colon only allowed in IP literals
    }

    #[test]
    fn nodelist_expansion() {
        assert_eq!(expand_nodelist("sh02-01n58", 16), vec!["sh02-01n58"]);
        assert_eq!(
            expand_nodelist("sh02-01n[58-60]", 16),
            vec!["sh02-01n58", "sh02-01n59", "sh02-01n60"]
        );
        assert_eq!(
            expand_nodelist("a[01-03,7],b02", 16),
            vec!["a01", "a02", "a03", "a7", "b02"]
        );
        assert_eq!(expand_nodelist("n[1-100000]", 4).len(), 4, "cap holds");
        assert_eq!(expand_nodelist("", 4), Vec::<String>::new());
    }

    #[test]
    fn host_match_requires_exact_or_bare_short() {
        // Bare short name matching the trusted short label — the ordinary case
        // (an app prints `login01`, the daemon knows itself as `login01.int`).
        assert!(host_matches("login01", "login01.cluster.edu"));
        assert!(host_matches("SH03-09N14", "sh03-09n14"), "case-insensitive");
        // Exact canonical match, FQDN or bare.
        assert!(host_matches("login01.cluster.edu", "login01.cluster.edu"));
        assert!(host_matches("login01", "login01"));
        // The exploit: a DOTTED attacker host whose first label coincides with
        // a trusted short name must NOT auto-allow — it needs confirmation.
        assert!(!host_matches("login01.attacker.example", "login01"));
        assert!(!host_matches(
            "login01.attacker.example",
            "login01.cluster.edu"
        ));
        assert!(!host_matches("sh03-09n14.attacker.example", "sh03-09n14"));
        // A different bare name is never a match.
        assert!(!host_matches("login02", "login01"));
    }

    #[test]
    fn only_compute_nodes_get_the_ssh_relay() {
        assert!(relay_allowed(HostClass::ComputeNode));
        assert!(!relay_allowed(HostClass::Loopback));
        assert!(!relay_allowed(HostClass::SelfHost));
        // The security crux: a confirmed ordinary remote is dialed directly or
        // reported unreachable — the daemon never ssh-relays to it.
        assert!(!relay_allowed(HostClass::Other));
    }

    #[test]
    fn cached_relay_dies_when_class_no_longer_allows_it() {
        // Direct is always retryable.
        assert!(cached_route_usable(Route::Direct, HostClass::Other));
        assert!(cached_route_usable(Route::Direct, HostClass::Loopback));
        // A relay is honored only while the class still permits one.
        assert!(cached_route_usable(
            Route::Relay(40000),
            HostClass::ComputeNode
        ));
        // The crux: a relay proven while the node was allocated must NOT be
        // reused once a re-mint flips the entry to a confirmed Other.
        assert!(!cached_route_usable(Route::Relay(40000), HostClass::Other));
        assert!(!cached_route_usable(
            Route::Relay(40000),
            HostClass::Loopback
        ));
    }

    #[test]
    fn upstream_host_presents_loopback_over_loopback_routes() {
        // A relay reaches the node's loopback → present localhost (Jupyter's
        // allow_remote_access 403s any other Host).
        assert_eq!(
            upstream_host("sh04-18n32", Route::Relay(40000)),
            "127.0.0.1"
        );
        // A loopback target is loopback whatever the route.
        assert_eq!(upstream_host("localhost", Route::Direct), "127.0.0.1");
        assert_eq!(upstream_host("127.0.0.1", Route::Direct), "127.0.0.1");
        // A directly-dialed routable target keeps its real host (vhost-safe).
        assert_eq!(
            upstream_host("app.cluster.edu", Route::Direct),
            "app.cluster.edu"
        );
    }

    #[test]
    fn location_rewrites() {
        assert_eq!(
            rewrite_location("/lab?next=x", "p-abc", "127.0.0.1", 8888).as_deref(),
            Some("/proxy/p-abc/lab?next=x")
        );
        assert_eq!(
            rewrite_location("http://127.0.0.1:8888/tree", "p-abc", "127.0.0.1", 8888).as_deref(),
            Some("/proxy/p-abc/tree")
        );
        assert_eq!(
            rewrite_location("https://example.com/x", "p-abc", "127.0.0.1", 8888),
            None,
            "foreign absolute URLs pass through"
        );
        assert_eq!(
            rewrite_location("subpage", "p-abc", "127.0.0.1", 8888),
            None,
            "relative locations pass through"
        );
        assert_eq!(
            rewrite_location("//evil.com/x", "p-abc", "127.0.0.1", 8888),
            None,
            "protocol-relative is not an absolute path"
        );
    }

    #[test]
    fn referer_maps_to_target_authority() {
        assert_eq!(
            map_referer(
                "http://127.0.0.1:9700/proxy/p-abc/lab",
                "p-abc",
                "127.0.0.1",
                8888
            )
            .as_deref(),
            Some("http://127.0.0.1:8888/lab")
        );
        assert_eq!(
            map_referer("http://127.0.0.1:9700/lab/tree", "p-abc", "127.0.0.1", 8888).as_deref(),
            Some("http://127.0.0.1:8888/lab/tree"),
            "root-form (rescued) referers keep their path"
        );
        assert_eq!(
            map_referer(
                "http://127.0.0.1:9700/proxy/p-abc",
                "p-abc",
                "127.0.0.1",
                8888
            )
            .as_deref(),
            Some("http://127.0.0.1:8888/")
        );
    }

    #[test]
    fn rescue_ids_parse() {
        let mut h = HeaderMap::new();
        h.insert(
            header::COOKIE,
            HeaderValue::from_static("foo=bar; chimaera_proxy=p-abc123; _xsrf=x"),
        );
        assert_eq!(cookie_rescue_id(&h).as_deref(), Some("p-abc123"));
        let mut h = HeaderMap::new();
        h.insert(
            header::REFERER,
            HeaderValue::from_static("http://127.0.0.1:9700/proxy/p-abcdef1234/static/main.js"),
        );
        assert_eq!(referer_rescue_id(&h).as_deref(), Some("p-abcdef1234"));
        let mut h = HeaderMap::new();
        h.insert(
            header::REFERER,
            HeaderValue::from_static("http://127.0.0.1:9700/#token=x"),
        );
        assert_eq!(referer_rescue_id(&h), None);
    }

    #[test]
    fn own_cookies_stripped_others_kept() {
        let mut h = HeaderMap::new();
        h.insert(
            header::COOKIE,
            HeaderValue::from_static(
                "chimaera_proxy=p-abc; _xsrf=tok; chimaera_app=p-x; theme=dark; chimaera_probe=1",
            ),
        );
        strip_own_cookies(&mut h);
        assert_eq!(
            h.get(header::COOKIE).and_then(|v| v.to_str().ok()),
            Some("_xsrf=tok; theme=dark")
        );
        let mut h = HeaderMap::new();
        h.insert(
            header::COOKIE,
            HeaderValue::from_static("chimaera_proxy=p-abc"),
        );
        strip_own_cookies(&mut h);
        assert!(h.get(header::COOKIE).is_none());
    }

    #[test]
    fn hop_by_hop_stripped_including_connection_named() {
        let mut h = HeaderMap::new();
        h.insert(
            header::CONNECTION,
            HeaderValue::from_static("keep-alive, x-custom"),
        );
        h.insert(
            HeaderName::from_static("x-custom"),
            HeaderValue::from_static("v"),
        );
        h.insert(
            header::TRANSFER_ENCODING,
            HeaderValue::from_static("chunked"),
        );
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html"));
        strip_hop_by_hop(&mut h);
        assert!(h.get(header::CONNECTION).is_none());
        assert!(h.get("x-custom").is_none());
        assert!(h.get(header::TRANSFER_ENCODING).is_none());
        assert!(h.get(header::CONTENT_TYPE).is_some());
    }

    #[test]
    fn doc_navigation_detection() {
        let mut h = HeaderMap::new();
        h.insert("sec-fetch-dest", HeaderValue::from_static("iframe"));
        assert!(is_doc_navigation(&h));
        let mut h = HeaderMap::new();
        h.insert("sec-fetch-dest", HeaderValue::from_static("empty"));
        assert!(!is_doc_navigation(&h));
        let mut h = HeaderMap::new();
        h.insert(
            header::ACCEPT,
            HeaderValue::from_static("text/html,application/xhtml+xml"),
        );
        assert!(is_doc_navigation(&h));
    }
}
