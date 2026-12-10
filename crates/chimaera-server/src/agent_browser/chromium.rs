//! The Chromium engine: a headless Chrome or Chromium already on the
//! daemon's host, driven over `--remote-debugging-pipe` ([`super::cdp`]).
//!
//! It answers when no app window can (a cluster job while the laptop is
//! closed, a Linux host). Nothing is bundled, and the engine never
//! downloads: the browser is `browser.path`, else a system install on PATH,
//! else a macOS app bundle or a Windows install of Chrome or Edge, else one
//! a plugin active in the session's workspace provides (`provides.browser`,
//! [`crate::plugins::browser`]), which its tool downloaded on the user's
//! click.
//!
//! - **One browser per daemon**, launched on the first `Open`, in a process
//!   tree of its own (`chimaera_core::proc`: a process group on Unix, a
//!   kill-on-close Job Object on Windows), with a throwaway profile under
//!   the node-local runtime dir (never NFS/Lustre/GPFS). It is closed when
//!   it has no pages left at a reap, and its tree is killed at daemon
//!   shutdown. Login-node daemons never launch it.
//! - **The DevTools pipe** is fds 3 and 4 on Unix; on Windows two inherited
//!   handles named by `--remote-debugging-io-pipes` ([`windows`]).
//! - **One target per page key**, at most [`MAX_PAGES`]; a page idle for
//!   [`IDLE`] is closed by [`Chromium::reap_idle`].
//! - **The allowlist holds for every main-frame document** the page loads,
//!   redirects and page-initiated navigations included: `Fetch` pauses each
//!   one and [`proxy::check_target`] decides, the same rule as pane views.
//!   Subframes and subresources pass.
//! - Console and network rings use the bridge's shapes (CONTRACTS §5):
//!   300 entries each, every entry ≤ 2 KB, ids monotonic from 1; a read
//!   returns the entries with `id >= since` and `*_next` = the last id + 1.
//!
//! Every CDP call has a timeout; a browser that dies fails its pending calls
//! at once ([`BrowserError::Gone`]). No std lock is held across an await.

use std::collections::{HashMap, VecDeque};
#[cfg(unix)]
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use chimaera_core::proc::ProcessTree;
use serde_json::{json, Value};
use tokio::io::AsyncReadExt;
use tokio::sync::{mpsc, watch};

use super::cdp::{CdpError, Conn, Event};
use super::{
    Action, ActionOut, BrowserError, ConsoleEntry, HistoryOp, ImageFormat, Modifier, NetworkEntry,
    Rect, RingsOut, TargetUrl, World,
};
use crate::plugins::browser::Offer;
use crate::state::lock;
use crate::{proxy, AppState};

/// Pages (targets) one browser holds at once: one per agent.
const MAX_PAGES: usize = 4;
/// A page untouched this long is closed at the next reap.
const IDLE: Duration = Duration::from_secs(600);
/// Entries kept per ring.
const RING: usize = 300;
/// Bytes of console text per entry (the entry stays under 2 KB).
const TEXT_MAX: usize = 1800;
/// Bytes of URL / error per network entry.
const URL_MAX: usize = 1500;
const ERROR_MAX: usize = 300;
/// Requests tracked for timing and the in-flight count; past this, new
/// ones go untracked (the count reads low rather than memory growing).
const MAX_REQUESTS: usize = 500;
/// The default CDP call timeout.
const CALL: Duration = Duration::from_secs(10);
/// From spawn to the first answer (a cold Chrome on a slow disk). Longer on
/// Windows: every launch is a first run on a fresh profile, and Defender
/// scans the browser's images as they load and each profile file as it is
/// written. On a loaded 4-core host (CI's Windows runner during the test
/// suite) Chrome passed 20 s with nothing on stderr: slow, not broken. Only
/// a browser that hangs waits this out; one that crashes closes the pipe
/// and is reported at once.
const LAUNCH: Duration = Duration::from_secs(if cfg!(windows) { 60 } else { 20 });
/// How long a navigation may take to settle before the result says it is
/// still loading.
const LOAD: Duration = Duration::from_secs(15);
/// After a click or key: how long to watch for a navigation it started,
/// and how long to wait for that navigation to settle.
const NAV_START_GRACE: Duration = Duration::from_millis(120);
const NAV_SETTLE: Duration = Duration::from_secs(5);
/// Fetch pauses queued per page, and decided at once.
const FETCH_QUEUE: usize = 64;
const FETCH_CONCURRENCY: usize = 16;
/// Popups being closed at once; past this a popup is closed unread.
const POPUP_QUEUE: usize = 16;
const POPUP_CONCURRENCY: usize = 8;
/// How long a popup may take to ask for its first document before it is
/// closed without a URL.
const POPUP_WAIT: Duration = Duration::from_secs(3);
/// How long an auto-attached page target may stay unclaimed before it is
/// treated as a window opened without an opener, and closed.
const UNCLAIMED_GRACE: Duration = Duration::from_secs(5);
/// Auto-attached page targets awaiting their `create_page`.
const MAX_UNCLAIMED: usize = 32;
/// Bytes of browser stderr kept for startup diagnostics.
const STDERR_TAIL: usize = 16 * 1024;
/// How long stderr is still read after the browser exits.
const STDERR_AFTER_EXIT: Duration = Duration::from_secs(1);
/// The isolated world's name (the snapshot script runs there).
const WORLD: &str = "chimaera-agent";
/// A full-page or clipped screenshot's largest side, CSS px.
const SHOT_MAX_SIDE: f64 = 8000.0;
/// An eval result's JSON, in bytes.
const EVAL_RESULT_MAX: usize = 2 * 1024 * 1024;
/// Characters `Text { per_key: true }` will type one key at a time.
const PER_KEY_MAX: usize = 10_000;
/// How long a discovery answer is reused (PATH entries can sit on NFS).
const DISCOVERY_TTL: Duration = Duration::from_secs(30);
/// After "no browser here" with no plugin offering one: the ways to get one,
/// the opt-in download first.
const GET_ONE: &str = "Ask the user to get one: in Extensions → Plugins, install the Chromium \
     plugin, switch it on in this workspace and click Install under its Tools (it downloads a \
     pinned chrome-headless-shell, checked against its sha256, into Chimaera's tools folder). \
     Or install Chrome or Chromium on this host and set browser.path in Chimaera's settings to \
     its executable, or connect the Chimaera app.";
/// After a plugin's browser that isn't ready yet: the user's other ways.
const OR_OWN: &str = "Or the user can set browser.path in Chimaera's settings to a Chrome or \
     Chromium on this host, or connect the Chimaera app.";
/// Executable names looked up on PATH, in order.
#[cfg(unix)]
const PATH_NAMES: [&str; 6] = [
    "google-chrome",
    "google-chrome-stable",
    "chromium",
    "chromium-browser",
    "chrome",
    "chrome-headless-shell",
];
#[cfg(windows)]
const PATH_NAMES: [&str; 4] = [
    "chrome.exe",
    "chromium.exe",
    "msedge.exe",
    "chrome-headless-shell.exe",
];
#[cfg(target_os = "macos")]
const MAC_BUNDLES: [&str; 2] = [
    "Google Chrome.app/Contents/MacOS/Google Chrome",
    "Chromium.app/Contents/MacOS/Chromium",
];
/// Where the Chrome, Chromium and Edge installers put the browser, under
/// Program Files (machine-wide) or `%LOCALAPPDATA%` (per user), in order.
/// Edge comes last: Windows always has it, so it answers only when the
/// user has no Chrome of their own.
#[cfg(windows)]
const WIN_INSTALLS: [&str; 3] = [
    r"Google\Chrome\Application\chrome.exe",
    r"Chromium\Application\chrome.exe",
    r"Microsoft\Edge\Application\msedge.exe",
];

/// Daemon-wide; lives in the core's `Browsers` state. Cheap to construct
/// (launches nothing).
pub(crate) struct Chromium {
    browser: Mutex<Option<Arc<Browser>>>,
    /// Held across a launch and a page creation (and by the reaper while it
    /// closes things), so a page is never created on a browser being shut.
    launching: tokio::sync::Mutex<()>,
    discovery: Mutex<Option<Discovery>>,
    /// Where profiles go: `None` is the process-wide runtime dir (a
    /// daemon); a test names a folder of its own, so no test run writes into
    /// the developer's real runtime dir.
    profile_root: Option<PathBuf>,
}

struct Discovery {
    setting: Option<String>,
    at: Instant,
    result: Result<PathBuf, String>,
}

/// Why the engine can't run here, sorted into the error the core reports.
enum Unavailable {
    /// Policy: a login node, a profile on a network filesystem.
    Refused(String),
    /// Nothing to launch.
    NoEngine(String),
}

impl Unavailable {
    fn text(self) -> String {
        match self {
            Unavailable::Refused(s) | Unavailable::NoEngine(s) => s,
        }
    }
    fn error(self) -> BrowserError {
        match self {
            Unavailable::Refused(s) => BrowserError::Refused(s),
            Unavailable::NoEngine(s) => BrowserError::NoEngine(s),
        }
    }
}

/// A dropped engine (the daemon's state going away, a test ending) takes
/// its browser with it; its profile is removed on a thread of its own.
impl Drop for Chromium {
    fn drop(&mut self) {
        drop(self.shutdown());
    }
}

impl Chromium {
    /// An engine whose profiles go under `root` (`None`: the process-wide
    /// runtime dir).
    pub(crate) fn with_profile_root(root: Option<PathBuf>) -> Self {
        Chromium {
            browser: Mutex::new(None),
            launching: tokio::sync::Mutex::new(()),
            discovery: Mutex::new(None),
            profile_root: root,
        }
    }

    /// [`profile_root`] for a blocking task: resolving the folder creates
    /// it.
    fn profile_root_later(&self) -> impl FnOnce() -> PathBuf + Send + 'static {
        let own = self.profile_root.clone();
        move || profile_root(own.as_deref())
    }

    /// The browser this daemon would launch for a session in `ws`, or why it
    /// can't (no browser found, login node, NFS profile dir…): model-facing
    /// text naming the fix. The filesystem checks run off the reactor.
    pub(crate) async fn available(
        &self,
        state: &AppState,
        ws: Option<&str>,
    ) -> Result<PathBuf, String> {
        self.check(state, ws).await.map_err(Unavailable::text)
    }

    async fn check(&self, state: &AppState, ws: Option<&str>) -> Result<PathBuf, Unavailable> {
        if state.compute.is_login_node() {
            return Err(Unavailable::Refused(
                "This daemon runs on a cluster login node, where Chimaera never starts a browser. \
                 Open the workspace as a cluster job (or connect the Chimaera app) to use the \
                 browser tools."
                    .to_string(),
            ));
        }
        // Unknown is not "no": a failed Slurm probe must never let a login
        // node launch a browser.
        if state.compute.login_node_unknown() {
            return Err(Unavailable::Refused(format!(
                "Couldn't tell whether this host is a cluster login node (the Slurm probe \
                 failed), and Chimaera never starts a browser on one. Try again in a moment; if \
                 this host is not a cluster, start the daemon with {}=1.",
                chimaera_core::cluster::ENV_NOT_A_CLUSTER
            )));
        }
        let setting = lock(&state.settings).browser_path();
        let exe = match self.discover(setting.clone()).await {
            Ok(exe) => exe,
            // A browser.path that names nothing is the user's own choice:
            // say so rather than quietly using another browser.
            Err(Unavailable::NoEngine(none)) if setting.is_none() => {
                match crate::plugins::browser::offer(state, ws).await {
                    Offer::Ready(exe) => exe,
                    Offer::NotReady(why) => {
                        return Err(Unavailable::NoEngine(format!("{none} {why} {OR_OWN}")))
                    }
                    Offer::Nothing => {
                        return Err(Unavailable::NoEngine(format!("{none} {GET_ONE}")))
                    }
                }
            }
            Err(e) => return Err(e),
        };
        let root = self.profile_root_later();
        let fs = tokio::task::spawn_blocking(move || profile_fs_ok(&root()))
            .await
            .unwrap_or(Ok(()));
        fs.map_err(Unavailable::Refused)?;
        Ok(exe)
    }

    async fn discover(&self, setting: Option<String>) -> Result<PathBuf, Unavailable> {
        {
            let cached = lock(&self.discovery);
            if let Some(d) = cached.as_ref() {
                if d.setting == setting && d.at.elapsed() < DISCOVERY_TTL {
                    return d.result.clone().map_err(Unavailable::NoEngine);
                }
            }
        }
        // Metadata walks over PATH, whose entries can sit on NFS.
        let wanted = setting.clone();
        let result = tokio::task::spawn_blocking(move || {
            let path_var = std::env::var_os("PATH").unwrap_or_default();
            let home = chimaera_core::paths::home_dir();
            find_browser(wanted.as_deref(), &path_var, home.as_deref())
        })
        .await
        .unwrap_or_else(|e| Err(format!("browser discovery failed: {e}")));
        *lock(&self.discovery) = Some(Discovery {
            setting,
            at: Instant::now(),
            result: result.clone(),
        });
        result.map_err(Unavailable::NoEngine)
    }

    /// Act on the page keyed `page`. `Action::Open` creates the target
    /// (launching the browser on first use); any other action on an unknown
    /// key is `Gone`. `Close` closes the target. Open/Navigate/History
    /// answer `Value({"url","title","status"})` once the load settles
    /// (≤ 15 s; `"loading": true` if it hadn't). Click/Key/Text answer
    /// `Done`, or `Value({"blocked": "<why>"})` when a main-frame navigation
    /// was refused since the last result.
    /// `ws` is the session's workspace (which plugins' browsers it may use
    /// when this opens the browser).
    pub(crate) async fn act(
        &self,
        state: &Arc<AppState>,
        ws: Option<&str>,
        page: &str,
        action: Action,
    ) -> Result<ActionOut, BrowserError> {
        if let Action::Open { url, width, height } = action {
            return self.open(state, ws, page, &url, width, height).await;
        }
        let (browser, pg) = self.find(page)?;
        let _op = pg.op.lock().await;
        pg.touch();
        let out = match pg.alive(&browser) {
            Ok(()) => self.run(&browser, &pg, page, action).await,
            Err(e) => Err(e),
        };
        pg.touch();
        if matches!(out, Err(BrowserError::Gone(_))) {
            self.forget(&browser, page);
        }
        out
    }

    async fn run(
        &self,
        browser: &Arc<Browser>,
        pg: &Arc<Page>,
        key: &str,
        action: Action,
    ) -> Result<ActionOut, BrowserError> {
        match action {
            Action::Open { .. } => unreachable!("handled by open"),
            Action::Navigate { url } => pg.navigate(&browser.conn, &url.url()).await,
            Action::History { op } => pg.history(&browser.conn, op).await,
            Action::Eval {
                world,
                body,
                args,
                timeout_ms,
            } => pg
                .eval(&browser.conn, world, &body, &args, timeout_ms)
                .await
                .map(ActionOut::Value),
            Action::Click {
                x,
                y,
                clicks,
                modifiers,
            } => {
                let mark = pg.mark();
                pg.click(&browser.conn, x, y, clicks.max(1), &modifiers)
                    .await?;
                pg.after_input(mark).await
            }
            Action::Move { x, y } => {
                pg.mouse_move(&browser.conn, x, y, 0).await?;
                Ok(ActionOut::Done)
            }
            Action::Drag { from, to, steps } => {
                let mark = pg.mark();
                pg.drag(&browser.conn, from, to, steps).await?;
                pg.after_input(mark).await
            }
            Action::Key { key, modifiers } => {
                let mark = pg.mark();
                pg.key(&browser.conn, &key, &modifiers).await?;
                pg.after_input(mark).await
            }
            Action::Text { text, per_key } => {
                let mark = pg.mark();
                pg.text(&browser.conn, &text, per_key).await?;
                pg.after_input(mark).await
            }
            Action::Scroll { x, y, dx, dy } => {
                pg.scroll(&browser.conn, x, y, dx, dy).await?;
                Ok(ActionOut::Done)
            }
            Action::Screenshot {
                clip,
                full_page,
                max_width,
                format,
                quality,
            } => {
                pg.screenshot(&browser.conn, clip, full_page, max_width, format, quality)
                    .await
            }
            Action::Rings {
                console_since,
                network_since,
            } => Ok(ActionOut::Rings(pg.rings(console_since, network_since))),
            Action::Close => {
                browser.close_page(key, pg).await;
                Ok(ActionOut::Done)
            }
        }
    }

    /// The live browser and the page keyed `key`, or why there is none.
    fn find(&self, key: &str) -> Result<(Arc<Browser>, Arc<Page>), BrowserError> {
        let browser = lock(&self.browser).clone();
        let Some(browser) = browser.filter(|b| b.alive.load(Ordering::Acquire)) else {
            return Err(BrowserError::Gone(
                "No page is open in the headless browser (it may have exited or been closed \
                 when idle). Call browser_navigate to start a new page."
                    .to_string(),
            ));
        };
        let pg = lock(&browser.pages).get(key).cloned();
        match pg {
            Some(pg) => Ok((browser, pg)),
            None => Err(BrowserError::Gone(
                "No page is open (it was closed, or reaped after 10 idle minutes). Call \
                 browser_navigate to start a new page."
                    .to_string(),
            )),
        }
    }

    /// Drops a dead page (and the browser, if it died) from the maps.
    fn forget(&self, browser: &Arc<Browser>, key: &str) {
        browser.drop_page(key);
        if !browser.alive.load(Ordering::Acquire) {
            let mut slot = lock(&self.browser);
            if slot.as_ref().is_some_and(|b| Arc::ptr_eq(b, browser)) {
                *slot = None;
            }
        }
    }

    async fn open(
        &self,
        state: &Arc<AppState>,
        ws: Option<&str>,
        key: &str,
        url: &TargetUrl,
        width: u32,
        height: u32,
    ) -> Result<ActionOut, BrowserError> {
        let (width, height) = (width.clamp(200, 4096), height.clamp(200, 4096));
        let (browser, pg, existed) = {
            let _launch = self.launching.lock().await;
            let browser = self.live_or_launch(state, ws).await?;
            let existing = lock(&browser.pages).get(key).cloned();
            match existing {
                Some(pg) => (browser, pg, true),
                None => {
                    if lock(&browser.pages).len() >= MAX_PAGES {
                        return Err(BrowserError::Refused(format!(
                            "The headless browser already has {MAX_PAGES} agent pages open. \
                             Close one with browser_close, or wait: pages idle for 10 minutes \
                             are closed automatically."
                        )));
                    }
                    let pg = browser.create_page(state, width, height).await?;
                    lock(&browser.pages).insert(key.to_string(), Arc::clone(&pg));
                    (browser, pg, false)
                }
            }
        };
        let _op = pg.op.lock().await;
        pg.touch();
        let out = async {
            pg.alive(&browser)?;
            if existed {
                pg.set_viewport(&browser.conn, width, height).await?;
            }
            pg.navigate(&browser.conn, &url.url()).await
        }
        .await;
        pg.touch();
        if matches!(out, Err(BrowserError::Gone(_))) {
            self.forget(&browser, key);
        }
        out
    }

    /// The running browser, or a fresh one. Caller holds `launching`.
    async fn live_or_launch(
        &self,
        state: &Arc<AppState>,
        ws: Option<&str>,
    ) -> Result<Arc<Browser>, BrowserError> {
        let current = lock(&self.browser).clone();
        if let Some(b) = current {
            if b.alive.load(Ordering::Acquire) {
                return Ok(b);
            }
            *lock(&self.browser) = None;
        }
        // Never launch on an unasked daemon that may be a login node.
        if state.compute.login_node_unknown() {
            let _ = state.compute.detection().await;
        }
        let exe = self.check(state, ws).await.map_err(Unavailable::error)?;
        let browser = Browser::launch(&exe, self.profile_root_later()).await?;
        *lock(&self.browser) = Some(Arc::clone(&browser));
        Ok(browser)
    }

    /// Keep the page keyed `page` on documents under `prefix` (a plugin's
    /// headless page, after its first load): any other main-frame
    /// navigation is refused.
    pub(crate) fn pin(&self, page: &str, prefix: &str) {
        if let Ok((_, pg)) = self.find(page) {
            *lock(&pg.shared.pinned) = Some(prefix.to_string());
        }
    }

    /// Close targets idle ≥ 10 min, and the browser itself when it has no
    /// targets left (call every minute from the core's reaper).
    pub(crate) async fn reap_idle(&self) {
        let _launch = self.launching.lock().await;
        let Some(browser) = lock(&self.browser).clone() else {
            return;
        };
        if !browser.alive.load(Ordering::Acquire) {
            *lock(&self.browser) = None;
            return;
        }
        let idle: Vec<(String, Arc<Page>)> = lock(&browser.pages)
            .iter()
            .filter(|(_, p)| p.idle_for() >= IDLE)
            .map(|(k, p)| (k.clone(), Arc::clone(p)))
            .collect();
        for (key, pg) in idle {
            // An action in progress keeps its page.
            let Ok(_op) = pg.op.try_lock() else { continue };
            if pg.idle_for() < IDLE {
                continue;
            }
            tracing::info!(page = %key, "agent browser: closing an idle page");
            browser.close_page(&key, &pg).await;
        }
        if lock(&browser.pages).is_empty() {
            *lock(&self.browser) = None;
            tracing::info!("agent browser: no pages left, closing the headless browser");
            browser.close().await;
        }
    }

    /// Kill the browser's process tree now (daemon shutdown, the engine
    /// dropped). The kill is a signal, never a wait; the profile's removal,
    /// which sleeps between retries, runs on a thread of its own, whose
    /// handle is returned so a daemon about to exit can join it off the
    /// reactor. Callable from async code: nothing here sleeps.
    pub(crate) fn shutdown(&self) -> Option<std::thread::JoinHandle<()>> {
        let b = lock(&self.browser).take()?;
        b.kill();
        // The exit watcher removes the profile too, if the runtime lives
        // long enough; this covers a daemon that exits right away. A dying
        // renderer may still write for a moment: retry briefly (≤ 100 ms in
        // all; Windows ≤ 1 s, see `PROFILE_RM_TRIES`). A profile this misses
        // is swept at the next start ([`sweep_stale_profiles_at_start`]).
        let profile = b.profile.clone();
        std::thread::Builder::new()
            .name("browser-profile-rm".into())
            .stack_size(64 * 1024)
            .spawn(move || {
                remove_profile(&profile, if cfg!(windows) { PROFILE_RM_TRIES } else { 5 });
            })
            .ok()
    }
}

/// Where profiles go: `own` (a test's folder, made here) or the
/// process-wide runtime dir. Blocking: it creates the folder.
fn profile_root(own: Option<&Path>) -> PathBuf {
    match own {
        Some(dir) => {
            let _ = std::fs::create_dir_all(dir);
            dir.to_path_buf()
        }
        None => chimaera_core::runtime_dir(),
    }
}

/// Profiles at most one start sweep reads entries for.
const PROFILE_SWEEP_MAX_ENTRIES: usize = 4096;

impl Chromium {
    /// Remove the `browser-*` profiles earlier daemons left where this
    /// engine puts its own: Windows refuses to delete a file a dying browser
    /// still holds, so a daemon that exits inside its removal retries (or
    /// crashes) leaves its profile behind, and no OS scrubs that folder there
    /// (Unix runtime dirs are node-local tmp the OS or the night scrub
    /// clears, so Unix does nothing). Awaited at daemon start, before
    /// anything can launch this daemon's browser; a profile another daemon's
    /// live browser uses is left alone (see [`sweep_stale_profiles`]).
    pub(crate) async fn sweep_stale_profiles_at_start(&self) {
        if !cfg!(windows) {
            return;
        }
        let root = self.profile_root_later();
        let swept = tokio::task::spawn_blocking(move || sweep_stale_profiles(&root())).await;
        match swept {
            Ok(0) => {}
            Ok(removed) => tracing::info!(removed, "agent browser: removed stale browser profiles"),
            Err(error) => tracing::warn!(%error, "agent browser: the profile sweep failed"),
        }
    }
}

/// Remove every profile folder [`make_profile`] names under `root` that no
/// running browser holds; returns how many went. A live Chrome or Edge on
/// Windows keeps the profile's `lockfile` open without delete sharing, so a
/// profile whose lockfile can't be removed is in use and stays whole.
///
/// The lockfile is the only liveness test, and a headless browser may not
/// take one (nor every browser a plugin provides). What makes that safe is
/// that the folder is the runtime dir of one state home, which one daemon
/// runs from at a time: it is swept at that daemon's start, before its own
/// browser exists, so no other live browser should be there. Two daemons on
/// one state home (or one `CHIMAERA_RUNTIME_DIR`) would break that, and the
/// second one's start could take the first one's profile out from under it.
fn sweep_stale_profiles(root: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(root) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.take(PROFILE_SWEEP_MAX_ENTRIES).flatten() {
        let name = entry.file_name();
        if !name.to_str().is_some_and(is_profile_name) {
            continue;
        }
        // `file_type` doesn't follow a link: a link named like a profile
        // is not ours to follow.
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let dir = entry.path();
        match std::fs::remove_file(dir.join("lockfile")) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => continue,
            _ => {}
        }
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => removed += 1,
            Err(error) => {
                tracing::debug!(%error, path = %dir.display(), "stale browser profile left in place");
            }
        }
    }
    removed
}

/// `browser-` and 16 lower-case hex digits: the names [`make_profile`] makes.
fn is_profile_name(name: &str) -> bool {
    name.strip_prefix("browser-").is_some_and(|hex| {
        hex.len() == 16
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

// --- discovery -------------------------------------------------------------------

/// The browser to launch: `setting` (`browser.path`), else PATH, else (macOS)
/// an app bundle, else (Windows) a Chrome or Edge install. Errors are
/// model-facing and name the fix.
fn find_browser(
    setting: Option<&str>,
    path_var: &std::ffi::OsStr,
    home: Option<&Path>,
) -> Result<PathBuf, String> {
    if let Some(raw) = setting {
        #[cfg(unix)]
        let candidate = {
            let expanded = match (raw.strip_prefix("~/"), home) {
                (Some(rest), Some(home)) => home.join(rest),
                _ => PathBuf::from(raw),
            };
            if !raw.contains('/') {
                std::env::split_paths(path_var)
                    .map(|d| d.join(raw))
                    .find(|p| chimaera_core::paths::is_executable(p))
            } else {
                resolve_app_bundle(&expanded).filter(|p| chimaera_core::paths::is_executable(p))
            }
        };
        // A bare name is looked up on PATH, a path checked as given; both
        // with PATHEXT, so `msedge` finds `msedge.exe`.
        #[cfg(windows)]
        let candidate = {
            let expanded = chimaera_core::paths::expand_tilde_with(raw, home);
            chimaera_core::paths::find_on_path(&expanded.to_string_lossy(), Some(path_var))
        };
        return candidate.ok_or_else(|| {
            format!(
                "The browser.path setting is `{raw}`, but no executable is there. Point it at a \
                 Chrome or Chromium executable on this host, or clear it to use a system install."
            )
        });
    }
    for dir in std::env::split_paths(path_var) {
        for name in PATH_NAMES {
            let p = dir.join(name);
            if chimaera_core::paths::is_executable(&p) {
                return Ok(p);
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        let mut roots = vec![PathBuf::from("/Applications")];
        if let Some(home) = home {
            roots.push(home.join("Applications"));
        }
        for root in roots {
            for bundle in MAC_BUNDLES {
                let p = root.join(bundle);
                if chimaera_core::paths::is_executable(&p) {
                    return Ok(p);
                }
            }
        }
    }
    #[cfg(windows)]
    if let Some(p) = win_install_candidates(&win_install_roots())
        .into_iter()
        .find(|p| chimaera_core::paths::is_executable(p))
    {
        return Ok(p);
    }
    let host = hostname::get()
        .map(|h| h.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "this host".to_string());
    #[cfg(windows)]
    return Err(format!(
        "No Chrome, Edge or Chromium on {host}: looked for {} on PATH and in their install \
         folders under Program Files and %LOCALAPPDATA%.",
        PATH_NAMES.join(", "),
    ));
    #[cfg(unix)]
    Err(format!(
        "No Chrome or Chromium on {host}: looked for {} on PATH{}.",
        PATH_NAMES.join(", "),
        if cfg!(target_os = "macos") {
            " and in /Applications"
        } else {
            ""
        }
    ))
}

/// Program Files (both views on a 64-bit system) and `%LOCALAPPDATA%`, the
/// roots Chrome, Chromium and Edge install under.
#[cfg(windows)]
fn win_install_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    for var in [
        "ProgramFiles",
        "ProgramW6432",
        "ProgramFiles(x86)",
        "LOCALAPPDATA",
    ] {
        if let Some(dir) = std::env::var_os(var).filter(|v| !v.is_empty()) {
            let dir = PathBuf::from(dir);
            if !roots.contains(&dir) {
                roots.push(dir);
            }
        }
    }
    roots
}

/// Every install path under `roots`, browser by browser: a Chrome anywhere
/// before an Edge anywhere.
#[cfg(windows)]
fn win_install_candidates(roots: &[PathBuf]) -> Vec<PathBuf> {
    WIN_INSTALLS
        .iter()
        .flat_map(|rel| roots.iter().map(move |root| root.join(rel)))
        .collect()
}

/// A `.app` bundle path → its main executable; anything else unchanged.
#[cfg(unix)]
fn resolve_app_bundle(p: &Path) -> Option<PathBuf> {
    if p.extension().is_some_and(|e| e == "app") && p.is_dir() {
        let macos = p.join("Contents/MacOS");
        let stem = p.file_stem()?.to_string_lossy().into_owned();
        let named = macos.join(&stem);
        if named.is_file() {
            return Some(named);
        }
        return std::fs::read_dir(&macos)
            .ok()?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .find(|p| p.is_file());
    }
    Some(p.to_path_buf())
}

/// Refuses a profile parent on a network filesystem: Chrome's profile is a
/// set of SQLite databases, and SQLite on NFS/Lustre/GPFS corrupts or hangs.
#[cfg(target_os = "linux")]
fn profile_fs_ok(dir: &Path) -> Result<(), String> {
    let Ok(st) = rustix::fs::statfs(dir) else {
        return Ok(());
    };
    let magic = (st.f_type as u64) & 0xffff_ffff;
    match network_fs_name(magic) {
        None => Ok(()),
        Some(name) => Err(format!(
            "The browser profile would live in {} on {name}, a network filesystem; its \
             databases are unsafe there. Point CHIMAERA_RUNTIME_DIR or XDG_RUNTIME_DIR at a \
             node-local directory (for example /tmp or the job's local scratch) and restart \
             the daemon.",
            dir.display()
        )),
    }
}

#[cfg(not(target_os = "linux"))]
fn profile_fs_ok(_dir: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn network_fs_name(magic: u64) -> Option<&'static str> {
    Some(match magic {
        0x6969 => "NFS",
        0x0BD0_0BD0 => "Lustre",
        0x4750_4653 => "GPFS",
        0xFF53_4D42 => "CIFS",
        0xFE53_4D42 => "SMB",
        0x1983_0326 => "BeeGFS",
        0x00C3_6400 => "CephFS",
        0xAAD7_AAEA => "PanFS",
        _ => return None,
    })
}

// --- the browser process -------------------------------------------------------

struct Browser {
    conn: Arc<Conn>,
    /// The browser's pid (on Unix also its process group).
    pid: u32,
    /// The browser and every process it started.
    tree: Option<Arc<ProcessTree>>,
    profile: PathBuf,
    /// False once the process exited or the pipe closed.
    alive: Arc<AtomicBool>,
    exited: watch::Receiver<bool>,
    stderr: Arc<Mutex<VecDeque<u8>>>,
    /// By page key.
    pages: Mutex<HashMap<String, Arc<Page>>>,
    /// Where the reader routes events; the browser-level target state.
    router: Arc<Router>,
    /// The launch's own about:blank tab(s), closed once a page exists.
    initial: Mutex<Vec<String>>,
}

impl Browser {
    /// Launch `exe` with a fresh profile under the folder `root` resolves
    /// (off the reactor: resolving creates it).
    async fn launch(
        exe: &Path,
        root: impl FnOnce() -> PathBuf + Send + 'static,
    ) -> Result<Arc<Browser>, BrowserError> {
        let profile = tokio::task::spawn_blocking(move || make_profile(&root()))
            .await
            .map_err(|e| BrowserError::Engine(format!("profile setup failed: {e}")))?
            .map_err(BrowserError::Engine)?;
        match Self::spawn(exe, &profile).await {
            Ok(b) => Ok(b),
            Err(e) => {
                let p = profile.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    remove_profile(&p, if cfg!(windows) { PROFILE_RM_TRIES } else { 1 })
                })
                .await;
                Err(e)
            }
        }
    }

    async fn spawn(exe: &Path, profile: &Path) -> Result<Arc<Browser>, BrowserError> {
        // Off the reactor: process creation can stall (Windows Defender scans
        // the image at `CreateProcessW`). A launch abandoned meanwhile drops
        // `Started`, which ends the browser (kill on drop, or the job).
        let Started {
            mut child,
            tree,
            reader,
            writer,
        } = {
            let exe = exe.to_path_buf();
            let args = launch_args(profile);
            tokio::task::spawn_blocking(move || start_with_pipe(&exe, args))
                .await
                .map_err(|e| BrowserError::Engine(format!("browser start failed: {e}")))??
        };
        let pid = child.id().unwrap_or(0);
        let tree = tree.map(Arc::new);

        let alive = Arc::new(AtomicBool::new(true));
        let (exited_tx, exited) = watch::channel(false);

        let stderr = Arc::new(Mutex::new(VecDeque::with_capacity(STDERR_TAIL)));
        if let Some(mut err) = child.stderr.take() {
            let tail = Arc::clone(&stderr);
            let mut exited = exited.clone();
            tokio::spawn(async move {
                // Ends at EOF, or a moment after the browser exits (its last
                // words read): another process that inherited the write end
                // (Windows, see `windows`) would otherwise keep the pipe, and
                // this task, open for good.
                let after_exit = async {
                    let _ = exited.wait_for(|e| *e).await;
                    tokio::time::sleep(STDERR_AFTER_EXIT).await;
                };
                tokio::pin!(after_exit);
                let mut chunk = [0u8; 4096];
                loop {
                    let n = tokio::select! {
                        read = err.read(&mut chunk) => match read {
                            Ok(n) if n > 0 => n,
                            _ => break,
                        },
                        () = &mut after_exit => break,
                    };
                    let mut t = lock(&tail);
                    t.extend(&chunk[..n]);
                    let over = t.len().saturating_sub(STDERR_TAIL);
                    t.drain(..over);
                }
            });
        }

        let (to_popups, popups_rx) = mpsc::channel(POPUP_QUEUE);
        let router = Arc::new(Router {
            conn: OnceLock::new(),
            sessions: Mutex::new(HashMap::new()),
            attached: Mutex::new(HashMap::new()),
            attached_tx: watch::channel(0).0,
            popups: Mutex::new(HashMap::new()),
            to_popups,
        });
        let conn = {
            let route = Arc::clone(&router);
            let on_close = Arc::clone(&router);
            let alive = Arc::clone(&alive);
            Conn::start(
                reader,
                writer,
                move |ev| route.on_event(ev),
                move |_why| {
                    alive.store(false, Ordering::Release);
                    let all: Vec<Arc<PageShared>> =
                        lock(&on_close.sessions).values().cloned().collect();
                    for shared in all {
                        shared.update(|st| st.detached = true);
                    }
                },
            )
        };
        let _ = router.conn.set(Arc::downgrade(&conn));
        {
            let alive = Arc::clone(&alive);
            let profile = profile.to_path_buf();
            let tree = tree.clone();
            let conn = Arc::downgrade(&conn);
            tokio::spawn(async move {
                let status = child.wait().await;
                alive.store(false, Ordering::Release);
                // The exit, not the pipe's EOF, ends the connection: a
                // process that inherited the browser's pipe ends (Windows,
                // see `windows`) keeps the pipe open after the browser is
                // gone, and the reader, the writer and the `Conn` with them.
                if let Some(conn) = conn.upgrade() {
                    conn.shutdown("the browser exited".to_string());
                }
                // Renderers left behind by a crashed browser. The group id
                // can't be reused while any member lives, and a job holds
                // only what started in it, so this reaches only leftovers
                // (or nothing).
                if let Some(tree) = &tree {
                    tree.kill();
                }
                let _ = exited_tx.send(true);
                tracing::info!(?status, "agent browser: headless browser exited");
                if cfg!(windows) {
                    // A thread of its own: it may wait out a slow teardown
                    // (`PROFILE_RM_PATIENCE`), too long to hold a blocking-pool
                    // thread for; nothing waits on it.
                    let spawned = std::thread::Builder::new()
                        .name("browser-profile-rm".into())
                        .stack_size(64 * 1024)
                        .spawn(move || remove_profile_patiently(&profile, PROFILE_RM_PATIENCE));
                    if let Err(error) = spawned {
                        tracing::warn!(%error, "agent browser: couldn't start the profile removal");
                    }
                } else {
                    let _ = tokio::task::spawn_blocking(move || remove_profile(&profile, 1)).await;
                }
            });
        }
        tokio::spawn(popup_task(Arc::downgrade(&router), popups_rx));
        let browser = Arc::new(Browser {
            conn,
            pid,
            tree,
            profile: profile.to_path_buf(),
            alive,
            exited,
            stderr,
            pages: Mutex::new(HashMap::new()),
            router,
            initial: Mutex::new(Vec::new()),
        });

        if let Err(e) = browser
            .conn
            .call("Browser.getVersion", json!({}), None, LAUNCH)
            .await
        {
            // Give a crashing browser a moment to finish its stderr.
            let mut exited = browser.exited.clone();
            let _ = tokio::time::timeout(Duration::from_secs(2), exited.wait_for(|e| *e)).await;
            browser.kill();
            let tail = browser.stderr_tail();
            tracing::warn!(error = %e, stderr = %tail, "agent browser: startup failed");
            return Err(BrowserError::Engine(explain_startup(exe, &tail, &e)));
        }
        let _ = browser
            .conn
            .call(
                "Browser.setDownloadBehavior",
                json!({"behavior": "deny"}),
                None,
                CALL,
            )
            .await;
        // Every new page target starts paused and attached to us: our own
        // (claimed by `create_page`, gated before it runs) and any popup
        // (closed unread, see `Router`). Without this a popup would be an
        // ungated page nobody reaps.
        if let Err(e) = browser
            .conn
            .call(
                "Target.setAutoAttach",
                json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true,
                       "filter": [{"type": "page"}]}),
                None,
                CALL,
            )
            .await
        {
            browser.kill();
            return Err(BrowserError::Engine(format!(
                "The headless browser ({}) is too old for Chimaera: Target.setAutoAttach failed \
                 ({e}). Use a current Chrome, Chromium or chrome-headless-shell.",
                exe.display()
            )));
        }
        if let Ok(targets) = browser
            .conn
            .call("Target.getTargets", json!({}), None, CALL)
            .await
        {
            let ids = targets["targetInfos"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|t| t["type"] == "page")
                .filter_map(|t| t["targetId"].as_str().map(str::to_string))
                .collect();
            *lock(&browser.initial) = ids;
        }
        tracing::info!(exe = %exe.display(), pid = browser.pid, "agent browser: headless browser started");
        Ok(browser)
    }

    fn stderr_tail(&self) -> String {
        let t = lock(&self.stderr);
        let (a, b) = t.as_slices();
        let mut bytes = Vec::with_capacity(a.len() + b.len());
        bytes.extend_from_slice(a);
        bytes.extend_from_slice(b);
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// Kill the whole tree, now (SIGKILL to the group; the job terminated).
    fn kill(&self) {
        if let Some(tree) = self.tree.as_ref().filter(|_| !*self.exited.borrow()) {
            tree.kill();
        }
        self.alive.store(false, Ordering::Release);
    }

    /// Ask the browser to quit, then kill the tree if it hasn't.
    async fn close(&self) {
        let _ = self
            .conn
            .call("Browser.close", json!({}), None, Duration::from_secs(3))
            .await;
        let mut exited = self.exited.clone();
        if tokio::time::timeout(Duration::from_secs(3), exited.wait_for(|e| *e))
            .await
            .is_err()
        {
            self.kill();
        }
    }

    async fn create_page(
        &self,
        state: &Arc<AppState>,
        width: u32,
        height: u32,
    ) -> Result<Arc<Page>, BrowserError> {
        let created = self
            .conn
            .call(
                "Target.createTarget",
                // The viewport is set by emulation: Chrome takes a size here
                // only for new windows.
                json!({"url": "about:blank"}),
                None,
                CALL,
            )
            .await
            .map_err(engine)?;
        let target_id = created["targetId"]
            .as_str()
            .ok_or_else(|| BrowserError::Engine("createTarget gave no targetId".into()))?
            .to_string();
        let attached = match self.claim(&target_id).await {
            Ok(session) => self.attach(state, &target_id, session, width, height).await,
            Err(e) => Err(e),
        };
        match attached {
            Ok(pg) => {
                let initial = std::mem::take(&mut *lock(&self.initial));
                for id in initial {
                    self.conn
                        .fire("Target.closeTarget", json!({"targetId": id}), None);
                }
                Ok(pg)
            }
            Err(e) => {
                self.conn
                    .fire("Target.closeTarget", json!({"targetId": target_id}), None);
                Err(e)
            }
        }
    }

    /// The session the browser auto-attached for our new target (its event
    /// may come before or after `createTarget`'s answer).
    async fn claim(&self, target_id: &str) -> Result<String, BrowserError> {
        let mut rx = self.router.attached_tx.subscribe();
        let deadline = Instant::now() + CALL;
        loop {
            let got = lock(&self.router.attached).remove(target_id);
            if let Some(session) = got {
                return Ok(session);
            }
            let woke = tokio::time::timeout_at(deadline.into(), rx.changed()).await;
            if !matches!(woke, Ok(Ok(()))) {
                return Err(BrowserError::Engine(
                    "The headless browser never attached the new page.".to_string(),
                ));
            }
        }
    }

    /// Wires up a claimed (still paused) target, then lets it run.
    async fn attach(
        &self,
        state: &Arc<AppState>,
        target_id: &str,
        session: String,
        width: u32,
        height: u32,
    ) -> Result<Arc<Page>, BrowserError> {
        let (to_task, rx) = mpsc::channel(FETCH_QUEUE);
        let shared = Arc::new(PageShared::new(target_id.to_string(), to_task));
        lock(&self.router.sessions).insert(session.clone(), Arc::clone(&shared));
        let task = tokio::spawn(page_task(
            Arc::clone(&self.conn),
            session.clone(),
            Arc::clone(&shared),
            Arc::downgrade(state),
            rx,
        ));
        let pg = Arc::new(Page {
            target_id: target_id.to_string(),
            session: session.clone(),
            shared,
            op: tokio::sync::Mutex::new(()),
            last_used: Mutex::new(Instant::now()),
            mouse: Mutex::new((0.0, 0.0)),
            task,
        });
        let setup = [
            ("Page.enable", json!({})),
            // targetCrashed / detached.
            ("Inspector.enable", json!({})),
            ("Runtime.enable", json!({})),
            (
                "Network.enable",
                // We never read bodies: keep the renderer's buffers small.
                json!({"maxTotalBufferSize": 2_000_000, "maxResourceBufferSize": 1_000_000}),
            ),
            (
                // Every document, main frame and subframes: the allowlist.
                "Fetch.enable",
                json!({"patterns": [{"urlPattern": "*", "resourceType": "Document", "requestStage": "Request"}]}),
            ),
        ];
        for (method, params) in setup {
            if let Err(e) = self.conn.call(method, params, Some(&session), CALL).await {
                lock(&self.router.sessions).remove(&session);
                return Err(engine(e));
            }
        }
        if let Err(e) = pg.set_viewport(&self.conn, width, height).await {
            lock(&self.router.sessions).remove(&session);
            return Err(e);
        }
        if let Err(e) = self
            .conn
            .call(
                "Runtime.runIfWaitingForDebugger",
                json!({}),
                Some(&session),
                CALL,
            )
            .await
        {
            lock(&self.router.sessions).remove(&session);
            return Err(engine(e));
        }
        Ok(pg)
    }

    async fn close_page(&self, key: &str, pg: &Page) {
        let _ = self
            .conn
            .call(
                "Target.closeTarget",
                json!({"targetId": pg.target_id}),
                None,
                Duration::from_secs(5),
            )
            .await;
        self.drop_page(key);
    }

    fn drop_page(&self, key: &str) {
        let removed = lock(&self.pages).remove(key);
        if let Some(pg) = removed {
            lock(&self.router.sessions).remove(&pg.session);
        }
    }
}

fn launch_args(profile: &Path) -> Vec<String> {
    let mut args: Vec<String> = [
        "--headless=new",
        "--remote-debugging-pipe",
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-background-networking",
        "--disable-sync",
        "--disable-component-update",
        "--disable-default-apps",
        "--disable-extensions",
        "--mute-audio",
        "--hide-scrollbars",
        // Never touch the user's keychain or keyring for the throwaway
        // profile (macOS would prompt).
        "--password-store=basic",
        "--use-mock-keychain",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    args.push(format!("--user-data-dir={}", profile.display()));
    args.push("about:blank".to_string());
    args
}

/// The browser's end of the DevTools pipe as we hold it: what it writes, what
/// it reads.
#[cfg(unix)]
type PipeIn = tokio::net::unix::pipe::Receiver;
#[cfg(unix)]
type PipeOut = tokio::net::unix::pipe::Sender;
#[cfg(unix)]
type Child = tokio::process::Child;
#[cfg(windows)]
use windows::{Child, PipeIn, PipeOut};

/// The started browser, its tree, and our ends of the DevTools pipe.
struct Started {
    child: Child,
    /// `None` only when Unix can't name the group (no pid).
    tree: Option<ProcessTree>,
    reader: PipeIn,
    writer: PipeOut,
}

/// What a failed launch tells the model: a pipe that couldn't be made, or
/// an executable that didn't start (`what` = `"spawn"`).
fn start_error(exe: &Path, what: &str, e: std::io::Error) -> BrowserError {
    if what == "spawn" {
        return BrowserError::Engine(format!(
            "Couldn't start {} ({e}). Check that browser.path points at a working Chrome or \
             Chromium executable.",
            exe.display()
        ));
    }
    BrowserError::Engine(format!(
        "Couldn't start the headless browser ({what}: {e})."
    ))
}

/// Start the browser in a process group of its own with the DevTools pipe
/// on its fds 3 and 4, and our ends of that pipe.
#[cfg(unix)]
fn start_with_pipe(exe: &Path, args: Vec<String>) -> Result<Started, BrowserError> {
    let mut cmd = tokio::process::Command::from(chimaera_core::proc::command(exe));
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let io = |what: &str, e: std::io::Error| start_error(exe, what, e);
    // fd 3 in the child reads what we write; fd 4 in the child writes
    // what we read.
    let (child_in, our_out) = cloexec_pipe().map_err(|e| io("pipe", e))?;
    let (our_in, child_out) = cloexec_pipe().map_err(|e| io("pipe", e))?;
    chimaera_core::proc::TreePolicy::default().prepare(cmd.as_std_mut());
    let (r, w) = (child_in.as_raw_fd(), child_out.as_raw_fd());
    // SAFETY: only async-signal-safe libc calls between fork and exec.
    // Both fds are first copied above 10 so the dup2 onto 3 and 4 can't
    // clobber one another; dup2 clears close-on-exec on 3 and 4 only.
    unsafe {
        cmd.pre_exec(move || {
            use nix::libc;
            let a = libc::fcntl(r, libc::F_DUPFD_CLOEXEC, 10);
            let b = libc::fcntl(w, libc::F_DUPFD_CLOEXEC, 10);
            if a < 0 || b < 0 || libc::dup2(a, 3) < 0 || libc::dup2(b, 4) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = cmd.spawn().map_err(|e| io("spawn", e))?;
    drop(child_in);
    drop(child_out);
    let reader = PipeIn::from_owned_fd(our_in).map_err(|e| io("pipe", e))?;
    let writer = PipeOut::from_owned_fd(our_out).map_err(|e| io("pipe", e))?;
    let tree = child
        .id()
        .and_then(|pid| chimaera_core::proc::TreePolicy::default().take(pid).ok());
    Ok(Started {
        child,
        tree,
        reader,
        writer,
    })
}

/// Start the browser in a kill-on-close job with the DevTools pipe on two
/// inherited handles, and our ends of that pipe ([`windows`]).
#[cfg(windows)]
fn start_with_pipe(exe: &Path, args: Vec<String>) -> Result<Started, BrowserError> {
    let s = windows::start(exe, &args).map_err(|(what, e)| start_error(exe, what, e))?;
    Ok(Started {
        child: s.child,
        tree: Some(s.tree),
        reader: s.reader,
        writer: s.writer,
    })
}

/// Profile removals on Windows, which refuses to delete a file a process
/// still has open, where a caller waits for the result (a failed launch,
/// the daemon's exit): up to 1 s, 20 ms apart. The exit watcher's removal
/// keeps going far longer ([`PROFILE_RM_PATIENCE`]); what both miss goes at
/// the next start's sweep.
const PROFILE_RM_TRIES: u32 = 50;

/// How long the removal after a browser's exit keeps trying on Windows. The
/// job's process count and the exit code drop the moment a process is
/// terminated, but Windows closes its files only once it has torn the
/// process down, which took up to a minute on a loaded host (renderers and
/// the GPU process last); a delete fails until then.
const PROFILE_RM_PATIENCE: Duration = Duration::from_secs(120);

/// Remove a profile dir, retrying with backoff (20 ms doubling to 2 s)
/// while something still holds a file in it, for `budget` at most. Blocks:
/// run it on a thread of its own.
fn remove_profile_patiently(dir: &Path, budget: Duration) {
    let start = Instant::now();
    let mut pause = Duration::from_millis(20);
    loop {
        match std::fs::remove_dir_all(dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                if start.elapsed() + pause > budget {
                    tracing::info!(
                        error = %e,
                        path = %dir.display(),
                        "agent browser: profile left for the next start's sweep"
                    );
                    return;
                }
                std::thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_secs(2));
            }
            _ => return,
        }
    }
}

/// Remove a profile dir, `tries` times at most, 20 ms apart.
fn remove_profile(dir: &Path, tries: u32) {
    for i in 0..tries {
        match std::fs::remove_dir_all(dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound && i + 1 < tries => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => return,
        }
    }
}

/// A fresh 0700 profile dir under `base` (the node-local runtime dir).
fn make_profile(base: &Path) -> Result<PathBuf, String> {
    use std::hash::{BuildHasher, Hasher};
    profile_fs_ok(base)?;
    for _ in 0..8 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
        );
        h.write_u32(std::process::id());
        let dir = base.join(format!("browser-{:016x}", h.finish()));
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        match builder.create(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(format!(
                    "Couldn't create the browser profile under {}: {e}",
                    base.display()
                ))
            }
        }
    }
    Err("Couldn't pick a free browser profile name.".to_string())
}

#[cfg(unix)]
fn cloexec_pipe() -> std::io::Result<(OwnedFd, OwnedFd)> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        nix::unistd::pipe2(nix::fcntl::OFlag::O_CLOEXEC).map_err(std::io::Error::from)
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        use nix::fcntl::{fcntl, FcntlArg, FdFlag};
        let (r, w) = nix::unistd::pipe().map_err(std::io::Error::from)?;
        for fd in [&r, &w] {
            fcntl(fd, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC)).map_err(std::io::Error::from)?;
        }
        Ok((r, w))
    }
}

/// A startup failure, explained from the browser's stderr: the known
/// causes and their fixes, never a silent workaround (no `--no-sandbox`).
fn explain_startup(exe: &Path, stderr: &str, err: &CdpError) -> String {
    let lower = stderr.to_ascii_lowercase();
    let mut out = format!("The headless browser ({}) didn't start", exe.display());
    match err {
        CdpError::Timeout => out.push_str(&format!(" within {} s.", LAUNCH.as_secs())),
        _ => out.push_str(": it exited."),
    }
    if lower.contains("running as root without --no-sandbox") {
        out.push_str(
            " The daemon runs as root, and Chromium won't start its sandbox as root. Run \
             Chimaera as a normal user (Chimaera does not turn the sandbox off).",
        );
    } else if lower.contains("no usable sandbox")
        || lower.contains("setuid sandbox")
        || lower.contains("user namespace")
        || lower.contains("clone(clone_newuser")
    {
        out.push_str(
            " Chromium couldn't set up its sandbox: this host allows neither unprivileged user \
             namespaces nor a setuid chrome-sandbox helper. Ask the administrators to enable \
             user namespaces (user.max_user_namespaces / kernel.unprivileged_userns_clone), or \
             install a Chrome build whose chrome-sandbox is setuid root. Chimaera does not turn \
             the sandbox off.",
        );
    } else if lower.contains("/dev/shm") || lower.contains("shared memory") {
        out.push_str(
            " Chromium couldn't use shared memory: /dev/shm is missing or too small on this \
             host (common in containers). Give the container a larger /dev/shm (for example \
             --shm-size=1g) or ask the administrators to mount one.",
        );
    } else if let Some(lib) = missing_library(stderr) {
        out.push_str(&format!(
            " A shared library it needs is missing: {lib}. Ask the user to install it (or load \
             the module that provides it)"
        ));
        let headless_shell = exe
            .file_name()
            .is_some_and(|n| n == "chrome-headless-shell");
        out.push_str(if headless_shell {
            "; `ldd` on the browser lists every library it can't find."
        } else {
            ", or to use chrome-headless-shell, which needs fewer system libraries, by pointing \
             browser.path at it."
        });
    } else if lower.contains("cannot open display") || lower.contains("missing x server") {
        out.push_str(
            " It tried to open a display: this browser build may not support --headless=new. \
             Use a current Chrome, Chromium or chrome-headless-shell.",
        );
    }
    let tail = last_lines(stderr, 6, 1200);
    if !tail.is_empty() {
        out.push_str("\nIts last output:\n");
        out.push_str(&tail);
    }
    out
}

fn missing_library(stderr: &str) -> Option<String> {
    let at = stderr.find("error while loading shared libraries: ")?;
    let rest = &stderr[at + "error while loading shared libraries: ".len()..];
    let lib = rest.split([':', '\n']).next()?.trim();
    (!lib.is_empty()).then(|| lib.to_string())
}

fn last_lines(s: &str, n: usize, max: usize) -> String {
    let lines: Vec<&str> = s.lines().filter(|l| !l.trim().is_empty()).collect();
    let start = lines.len().saturating_sub(n);
    let joined = lines[start..].join("\n");
    let skip = joined.len().saturating_sub(max);
    let mut cut = skip;
    while !joined.is_char_boundary(cut) {
        cut += 1;
    }
    joined[cut..].to_string()
}

fn engine(e: CdpError) -> BrowserError {
    match e {
        CdpError::Gone(why) => BrowserError::Gone(format!(
            "The headless browser exited ({why}); this page is gone. Call browser_navigate to \
             start a new page."
        )),
        CdpError::Timeout => {
            BrowserError::Timeout("The headless browser didn't answer in time.".to_string())
        }
        CdpError::Protocol { message, .. } => {
            BrowserError::Engine(format!("The headless browser refused: {message}"))
        }
    }
}

// --- one page --------------------------------------------------------------------

struct Page {
    target_id: String,
    session: String,
    shared: Arc<PageShared>,
    /// One action at a time per page.
    op: tokio::sync::Mutex<()>,
    last_used: Mutex<Instant>,
    /// Where the mouse is (drags and moves start here).
    mouse: Mutex<(f64, f64)>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Page {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Counters before an input action, to tell what it started.
#[derive(Clone, Copy)]
struct Mark {
    nav: u64,
    load: u64,
    blocked: u64,
    popup: u64,
}

impl Page {
    fn touch(&self) {
        *lock(&self.last_used) = Instant::now();
    }

    fn idle_for(&self) -> Duration {
        lock(&self.last_used).elapsed()
    }

    fn alive(&self, browser: &Browser) -> Result<(), BrowserError> {
        if !browser.alive.load(Ordering::Acquire) {
            return Err(BrowserError::Gone(
                "The headless browser exited; this page is gone. Call browser_navigate to start \
                 a new page."
                    .to_string(),
            ));
        }
        let st = lock(&self.shared.st);
        if st.crashed {
            return Err(BrowserError::Gone(
                "The page crashed (its renderer died). Call browser_navigate to start a new page."
                    .to_string(),
            ));
        }
        if st.detached {
            return Err(BrowserError::Gone(
                "The page was closed. Call browser_navigate to start a new page.".to_string(),
            ));
        }
        Ok(())
    }

    async fn call(&self, conn: &Conn, method: &str, params: Value) -> Result<Value, BrowserError> {
        conn.call(method, params, Some(&self.session), CALL)
            .await
            .map_err(engine)
    }

    async fn set_viewport(&self, conn: &Conn, width: u32, height: u32) -> Result<(), BrowserError> {
        self.call(
            conn,
            "Emulation.setDeviceMetricsOverride",
            json!({"width": width, "height": height, "deviceScaleFactor": 1, "mobile": false}),
        )
        .await
        .map(|_| ())
    }

    fn mark(&self) -> Mark {
        let st = lock(&self.shared.st);
        Mark {
            nav: st.nav_seq,
            load: st.load_seq,
            blocked: st.blocked_seq,
            popup: st.popup_seq,
        }
    }

    // -- navigation --

    async fn navigate(&self, conn: &Conn, url: &str) -> Result<ActionOut, BrowserError> {
        let mark = self.mark();
        let deadline = Instant::now() + LOAD;
        let answer = conn
            .call(
                "Page.navigate",
                json!({"url": url}),
                Some(&self.session),
                LOAD,
            )
            .await;
        let answer = match answer {
            Ok(a) => a,
            Err(CdpError::Timeout) => Value::Null,
            Err(e) => return Err(engine(e)),
        };
        if let Some(err) = answer["errorText"].as_str().filter(|s| !s.is_empty()) {
            if let Some(why) = self.blocked_since(mark) {
                return Err(BrowserError::Refused(why));
            }
            return Err(BrowserError::Page(nav_error(url, err)));
        }
        self.settle(conn, mark, deadline).await
    }

    async fn history(&self, conn: &Conn, op: HistoryOp) -> Result<ActionOut, BrowserError> {
        let mark = self.mark();
        let deadline = Instant::now() + LOAD;
        match op {
            HistoryOp::Reload => {
                self.call(conn, "Page.reload", json!({})).await?;
            }
            HistoryOp::Stop => {
                self.call(conn, "Page.stopLoading", json!({})).await?;
                return self.page_value(conn, false).await;
            }
            HistoryOp::Back | HistoryOp::Forward => {
                let h = self
                    .call(conn, "Page.getNavigationHistory", json!({}))
                    .await?;
                let current = h["currentIndex"].as_i64().unwrap_or(0);
                let want = if op == HistoryOp::Back {
                    current - 1
                } else {
                    current + 1
                };
                let entry = h["entries"]
                    .as_array()
                    .and_then(|e| usize::try_from(want).ok().and_then(|i| e.get(i)));
                let Some(id) = entry.and_then(|e| e["id"].as_i64()) else {
                    return Err(BrowserError::Page(format!(
                        "There is no page to go {} to.",
                        if op == HistoryOp::Back {
                            "back"
                        } else {
                            "forward"
                        }
                    )));
                };
                self.call(conn, "Page.navigateToHistoryEntry", json!({"entryId": id}))
                    .await?;
            }
        }
        self.settle(conn, mark, deadline).await
    }

    /// Waits until a navigation since `mark` committed and the main frame
    /// stopped loading (or it was blocked, or the page died), then answers
    /// the page's URL, title and status.
    async fn settle(
        &self,
        conn: &Conn,
        mark: Mark,
        deadline: Instant,
    ) -> Result<ActionOut, BrowserError> {
        let settled = self
            .shared
            .wait(deadline, |st| {
                st.crashed
                    || st.detached
                    || st.blocked_seq > mark.blocked
                    || (st.nav_seq > mark.nav && !st.loading)
            })
            .await;
        if let Some(why) = self.blocked_since(mark) {
            return Err(BrowserError::Refused(why));
        }
        {
            let st = lock(&self.shared.st);
            if st.crashed {
                return Err(BrowserError::Gone(
                    "The page crashed while loading. Call browser_navigate to start a new page."
                        .to_string(),
                ));
            }
        }
        self.page_value(conn, !settled).await
    }

    /// The block reported since `mark` (marking it reported).
    fn blocked_since(&self, mark: Mark) -> Option<String> {
        let mut st = lock(&self.shared.st);
        if st.blocked_seq > mark.blocked {
            st.blocked_reported = st.blocked_seq;
            return st.blocked.clone();
        }
        None
    }

    async fn page_value(&self, conn: &Conn, loading: bool) -> Result<ActionOut, BrowserError> {
        let (mut url, status) = {
            let st = lock(&self.shared.st);
            (st.url.clone(), st.doc_status)
        };
        let mut title = String::new();
        if let Ok(info) = conn
            .call(
                "Target.getTargetInfo",
                json!({"targetId": self.target_id}),
                None,
                CALL,
            )
            .await
        {
            title = info["targetInfo"]["title"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            if url.is_empty() {
                url = info["targetInfo"]["url"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
            }
        }
        if title == url {
            title.clear();
        }
        let mut out = json!({"url": url, "title": title, "status": status});
        if loading {
            out["loading"] = Value::Bool(true);
        }
        if let Some(note) = lock(&self.shared.st).take_notes() {
            out["blocked"] = Value::String(note);
        }
        Ok(ActionOut::Value(out))
    }

    /// After a click/key/text: if it started a navigation or a popup, wait
    /// for that to settle so the next read sees the new page; report what
    /// was blocked (a navigation off the allowlist, a popup).
    async fn after_input(&self, mark: Mark) -> Result<ActionOut, BrowserError> {
        let nav_started = |st: &PageState| st.load_seq > mark.load || st.nav_seq > mark.nav;
        let started = self
            .shared
            .wait(Instant::now() + NAV_START_GRACE, |st| {
                nav_started(st)
                    || st.blocked_seq > mark.blocked
                    || st.popups_pending > 0
                    || st.popup_seq > mark.popup
            })
            .await;
        if started {
            self.shared
                .wait(Instant::now() + NAV_SETTLE, |st| {
                    st.crashed
                        || st.detached
                        || ((st.blocked_seq > mark.blocked || !nav_started(st) || !st.loading)
                            && st.popups_pending == 0)
                })
                .await;
        }
        let note = lock(&self.shared.st).take_notes();
        Ok(match note {
            Some(why) => ActionOut::Value(json!({"blocked": why})),
            None => ActionOut::Done,
        })
    }

    // -- eval --

    async fn eval(
        &self,
        conn: &Conn,
        world: World,
        body: &str,
        args: &Value,
        timeout_ms: u64,
    ) -> Result<Value, BrowserError> {
        let expression = eval_expression(body, args)?;
        let timeout = Duration::from_millis(timeout_ms.clamp(100, 120_000));
        for attempt in 0..2 {
            let mut params = json!({
                "expression": expression,
                "awaitPromise": true,
                "returnByValue": true,
            });
            if world == World::Isolated {
                params["contextId"] = json!(self.isolated_context(conn).await?);
            }
            let answer = conn
                .call(
                    "Runtime.evaluate",
                    params,
                    Some(&self.session),
                    timeout + Duration::from_secs(2),
                )
                .await;
            match answer {
                Ok(a) => return eval_result(&a),
                Err(CdpError::Timeout) => {
                    return Err(BrowserError::Timeout(format!(
                        "The script didn't finish within {} ms.",
                        timeout.as_millis()
                    )))
                }
                Err(CdpError::Protocol { message, .. })
                    if message.contains("context") || message.contains("Context") =>
                {
                    // The page navigated under us: the isolated world went
                    // with the old document. Make a new one, once.
                    lock(&self.shared.st).isolated_ctx = None;
                    if attempt == 0 && world == World::Isolated {
                        continue;
                    }
                    return Err(BrowserError::Page(
                        "The page navigated while the script ran; try again.".to_string(),
                    ));
                }
                Err(e) => return Err(engine(e)),
            }
        }
        unreachable!("the loop returns")
    }

    async fn isolated_context(&self, conn: &Conn) -> Result<i64, BrowserError> {
        if let Some(id) = lock(&self.shared.st).isolated_ctx {
            return Ok(id);
        }
        let made = self
            .call(
                conn,
                "Page.createIsolatedWorld",
                json!({"frameId": self.target_id, "worldName": WORLD, "grantUniveralAccess": false}),
            )
            .await?;
        let id = made["executionContextId"]
            .as_i64()
            .ok_or_else(|| BrowserError::Engine("createIsolatedWorld gave no context".into()))?;
        lock(&self.shared.st).isolated_ctx = Some(id);
        Ok(id)
    }

    // -- input --

    async fn mouse(
        &self,
        conn: &Conn,
        kind: &str,
        x: f64,
        y: f64,
        extra: Value,
    ) -> Result<(), BrowserError> {
        let mut params = json!({"type": kind, "x": x, "y": y});
        if let (Some(p), Some(e)) = (params.as_object_mut(), extra.as_object()) {
            p.extend(e.clone());
        }
        self.call(conn, "Input.dispatchMouseEvent", params).await?;
        *lock(&self.mouse) = (x, y);
        Ok(())
    }

    async fn mouse_move(
        &self,
        conn: &Conn,
        x: f64,
        y: f64,
        buttons: u8,
    ) -> Result<(), BrowserError> {
        let extra = if buttons > 0 {
            json!({"button": "left", "buttons": buttons})
        } else {
            json!({})
        };
        self.mouse(conn, "mouseMoved", x, y, extra).await
    }

    async fn click(
        &self,
        conn: &Conn,
        x: f64,
        y: f64,
        clicks: u8,
        modifiers: &[Modifier],
    ) -> Result<(), BrowserError> {
        let m = modifier_bits(modifiers);
        self.mouse(conn, "mouseMoved", x, y, json!({"modifiers": m}))
            .await?;
        for n in 1..=clicks {
            let extra = json!({"button": "left", "buttons": 1, "clickCount": n, "modifiers": m});
            self.mouse(conn, "mousePressed", x, y, extra).await?;
            let extra = json!({"button": "left", "buttons": 0, "clickCount": n, "modifiers": m});
            self.mouse(conn, "mouseReleased", x, y, extra).await?;
        }
        Ok(())
    }

    async fn drag(
        &self,
        conn: &Conn,
        from: (f64, f64),
        to: (f64, f64),
        steps: u16,
    ) -> Result<(), BrowserError> {
        let steps = steps.clamp(1, 200);
        self.mouse_move(conn, from.0, from.1, 0).await?;
        self.mouse(
            conn,
            "mousePressed",
            from.0,
            from.1,
            json!({"button": "left", "buttons": 1, "clickCount": 1}),
        )
        .await?;
        for i in 1..=steps {
            let t = f64::from(i) / f64::from(steps);
            let (x, y) = (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
            tokio::time::sleep(Duration::from_millis(16)).await;
            self.mouse_move(conn, x, y, 1).await?;
        }
        self.mouse(
            conn,
            "mouseReleased",
            to.0,
            to.1,
            json!({"button": "left", "buttons": 0, "clickCount": 1}),
        )
        .await
    }

    async fn scroll(
        &self,
        conn: &Conn,
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
    ) -> Result<(), BrowserError> {
        self.mouse(
            conn,
            "mouseWheel",
            x,
            y,
            json!({"deltaX": dx, "deltaY": dy}),
        )
        .await
    }

    async fn key(
        &self,
        conn: &Conn,
        key: &str,
        modifiers: &[Modifier],
    ) -> Result<(), BrowserError> {
        let def = key_def(key, modifiers.contains(&Modifier::Shift)).ok_or_else(|| {
            BrowserError::Page(format!(
                "Unknown key `{key}`: use one character or Enter, Tab, Escape, Backspace, \
                 Delete, ArrowUp, ArrowDown, ArrowLeft, ArrowRight, Home, End, PageUp, PageDown, \
                 Space, Insert or F1–F12."
            ))
        })?;
        for params in key_events(&def, modifiers) {
            self.call(conn, "Input.dispatchKeyEvent", params).await?;
        }
        Ok(())
    }

    async fn text(&self, conn: &Conn, text: &str, per_key: bool) -> Result<(), BrowserError> {
        if !per_key {
            self.call(conn, "Input.insertText", json!({"text": text}))
                .await?;
            return Ok(());
        }
        if text.chars().count() > PER_KEY_MAX {
            return Err(BrowserError::Refused(format!(
                "That's over {PER_KEY_MAX} characters to type key by key; send it without \
                 per_key (inserted at once)."
            )));
        }
        for ch in text.chars() {
            let named = match ch {
                '\n' | '\r' => Some("Enter"),
                '\t' => Some("Tab"),
                _ => None,
            };
            let def = match named {
                Some(n) => key_def(n, false),
                None if ch.is_ascii() && !ch.is_ascii_control() => key_def(&ch.to_string(), false),
                None => None,
            };
            match def {
                Some(def) => {
                    for params in key_events(&def, &[]) {
                        self.call(conn, "Input.dispatchKeyEvent", params).await?;
                    }
                }
                None => {
                    self.call(conn, "Input.insertText", json!({"text": ch.to_string()}))
                        .await?;
                }
            }
        }
        Ok(())
    }

    // -- screenshot --

    async fn screenshot(
        &self,
        conn: &Conn,
        clip: Option<Rect>,
        full_page: bool,
        max_width: u32,
        format: ImageFormat,
        quality: Option<u8>,
    ) -> Result<ActionOut, BrowserError> {
        let m = self.call(conn, "Page.getLayoutMetrics", json!({})).await?;
        let vv = if m["cssVisualViewport"].is_object() {
            &m["cssVisualViewport"]
        } else {
            &m["visualViewport"]
        };
        let content = if m["cssContentSize"].is_object() {
            &m["cssContentSize"]
        } else {
            &m["contentSize"]
        };
        let num = |v: &Value| v.as_f64().unwrap_or(0.0);
        let (page_x, page_y) = (num(&vv["pageX"]), num(&vv["pageY"]));
        let (vw, vh) = (num(&vv["clientWidth"]), num(&vv["clientHeight"]));
        let (x, y, w, h, beyond) = if full_page {
            let w = num(&content["width"]).max(vw);
            let h = num(&content["height"]).max(vh);
            (0.0, 0.0, w, h, true)
        } else if let Some(r) = clip {
            let beyond = r.x < 0.0 || r.y < 0.0 || r.x + r.width > vw || r.y + r.height > vh;
            (
                (page_x + r.x).max(0.0),
                (page_y + r.y).max(0.0),
                r.width,
                r.height,
                beyond,
            )
        } else {
            (page_x, page_y, vw, vh, false)
        };
        let (w, h) = (w.clamp(1.0, SHOT_MAX_SIDE), h.clamp(1.0, SHOT_MAX_SIDE));
        let scale = if max_width > 0 && w > f64::from(max_width) {
            f64::from(max_width) / w
        } else {
            1.0
        };
        let mut params = json!({
            "format": "png",
            "clip": {"x": x, "y": y, "width": w, "height": h, "scale": scale},
            "captureBeyondViewport": beyond,
            "fromSurface": true,
        });
        if format == ImageFormat::Jpeg {
            params["format"] = json!("jpeg");
            params["quality"] = json!(quality.unwrap_or(80).clamp(1, 100));
        }
        let shot = conn
            .call(
                "Page.captureScreenshot",
                params,
                Some(&self.session),
                Duration::from_secs(30),
            )
            .await
            .map_err(engine)?;
        let b64 = shot["data"]
            .as_str()
            .ok_or_else(|| BrowserError::Engine("captureScreenshot gave no data".into()))?
            .to_string();
        let (width, height) = image_size(&b64, format)
            .unwrap_or(((w * scale).round() as u32, (h * scale).round() as u32));
        Ok(ActionOut::Png { b64, width, height })
    }

    fn rings(&self, console_since: u64, network_since: u64) -> RingsOut {
        let st = lock(&self.shared.st);
        RingsOut {
            console: st.console.since(console_since),
            network: st.network.since(network_since),
            inflight: u32::try_from(st.requests.len()).unwrap_or(u32::MAX),
            console_next: st.console.next,
            network_next: st.network.next,
        }
    }
}

fn nav_error(url: &str, err: &str) -> String {
    let hint = if err.contains("ERR_CONNECTION_REFUSED") {
        " (nothing is listening there: is the server running, and on that port?)"
    } else if err.contains("ERR_NAME_NOT_RESOLVED") {
        " (the host name doesn't resolve from the daemon's host)"
    } else if err.contains("ERR_ABORTED") {
        " (the navigation was cancelled, for example by a download or another navigation)"
    } else {
        ""
    };
    format!("Couldn't load {url}: {err}{hint}.")
}

/// Wraps an async function body so CDP awaits it with `args` bound as
/// named parameters (as `callAsyncJavaScript` does on the app engine) and
/// returns its value as a JSON string.
fn eval_expression(body: &str, args: &Value) -> Result<String, BrowserError> {
    let empty = serde_json::Map::new();
    let map = match args {
        Value::Null => &empty,
        Value::Object(m) => m,
        _ => {
            return Err(BrowserError::Engine(
                "eval args must be a JSON object".to_string(),
            ))
        }
    };
    let mut names = Vec::with_capacity(map.len());
    let mut values = Vec::with_capacity(map.len());
    for (k, v) in map {
        if !is_js_identifier(k) {
            return Err(BrowserError::Engine(format!(
                "eval arg name `{k}` is not a JavaScript identifier"
            )));
        }
        names.push(k.as_str());
        values.push(serde_json::to_string(v).unwrap_or_else(|_| "null".into()));
    }
    // `args` is the whole object too, unless a key takes that name (the app
    // engine's wrapper binds it the same way; the core's bodies read it).
    if !map.contains_key("args") {
        names.push("args");
        values.push(serde_json::to_string(map).unwrap_or_else(|_| "{}".into()));
    }
    Ok(format!(
        "(async function({}) {{\n{body}\n}}).call(globalThis{}{}).then((v) => {{ \
         const s = JSON.stringify(v === undefined ? null : v); return s === undefined ? 'null' : s; }})",
        names.join(", "),
        if values.is_empty() { "" } else { ", " },
        values.join(", "),
    ))
}

fn is_js_identifier(s: &str) -> bool {
    const RESERVED: [&str; 12] = [
        "this",
        "arguments",
        "await",
        "yield",
        "let",
        "var",
        "const",
        "function",
        "return",
        "class",
        "new",
        "delete",
    ];
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_' || first == '$')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
        && !RESERVED.contains(&s)
}

fn eval_result(answer: &Value) -> Result<Value, BrowserError> {
    if let Some(ex) = answer.get("exceptionDetails") {
        let text = ex["exception"]["description"]
            .as_str()
            .or_else(|| ex["exception"]["value"].as_str())
            .or_else(|| ex["text"].as_str())
            .unwrap_or("unknown error");
        return Err(BrowserError::Page(format!(
            "The script threw: {}",
            cap(text, 2048)
        )));
    }
    let s = answer["result"]["value"].as_str().unwrap_or("null");
    if s.len() > EVAL_RESULT_MAX {
        return Err(BrowserError::Page(format!(
            "The script's result is over {} MB of JSON; return less.",
            EVAL_RESULT_MAX / (1024 * 1024)
        )));
    }
    serde_json::from_str(s)
        .map_err(|e| BrowserError::Engine(format!("unreadable script result: {e}")))
}

/// CDP's modifier bitmask: Alt 1, Ctrl 2, Meta 4, Shift 8.
fn modifier_bits(mods: &[Modifier]) -> u8 {
    mods.iter().fold(0, |acc, m| {
        acc | match m {
            Modifier::Alt => 1,
            Modifier::Ctrl => 2,
            Modifier::Meta => 4,
            Modifier::Shift => 8,
        }
    })
}

#[derive(Debug, PartialEq)]
struct KeyDef {
    key: String,
    code: String,
    key_code: u32,
    text: Option<String>,
}

/// A named key or one character → its DOM key, code, Windows key code and
/// the text it types (US layout). `shift` upper-cases a letter.
fn key_def(key: &str, shift: bool) -> Option<KeyDef> {
    let named = |key: &str, code: &str, key_code: u32, text: Option<&str>| KeyDef {
        key: key.to_string(),
        code: code.to_string(),
        key_code,
        text: text.map(str::to_string),
    };
    let def = match key {
        "Enter" => named("Enter", "Enter", 13, Some("\r")),
        "Tab" => named("Tab", "Tab", 9, None),
        "Escape" => named("Escape", "Escape", 27, None),
        "Backspace" => named("Backspace", "Backspace", 8, None),
        "Delete" => named("Delete", "Delete", 46, None),
        "Insert" => named("Insert", "Insert", 45, None),
        "ArrowUp" => named("ArrowUp", "ArrowUp", 38, None),
        "ArrowDown" => named("ArrowDown", "ArrowDown", 40, None),
        "ArrowLeft" => named("ArrowLeft", "ArrowLeft", 37, None),
        "ArrowRight" => named("ArrowRight", "ArrowRight", 39, None),
        "Home" => named("Home", "Home", 36, None),
        "End" => named("End", "End", 35, None),
        "PageUp" => named("PageUp", "PageUp", 33, None),
        "PageDown" => named("PageDown", "PageDown", 34, None),
        "Space" | " " => named(" ", "Space", 32, Some(" ")),
        _ => {
            if let Some(n) = key
                .strip_prefix('F')
                .and_then(|n| n.parse::<u32>().ok())
                .filter(|n| (1..=12).contains(n))
            {
                return Some(named(key, key, 111 + n, None));
            }
            let mut chars = key.chars();
            let ch = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            let ch = if shift && ch.is_ascii_lowercase() {
                ch.to_ascii_uppercase()
            } else {
                ch
            };
            let (code, key_code) = char_code(ch);
            KeyDef {
                key: ch.to_string(),
                code,
                key_code,
                text: Some(ch.to_string()),
            }
        }
    };
    Some(def)
}

/// The physical key a character sits on (US layout); unknown → ("", 0),
/// which still types through the event's `text`.
fn char_code(ch: char) -> (String, u32) {
    if ch.is_ascii_alphabetic() {
        let up = ch.to_ascii_uppercase();
        return (format!("Key{up}"), up as u32);
    }
    if ch.is_ascii_digit() {
        return (format!("Digit{ch}"), ch as u32);
    }
    let (code, kc) = match ch {
        ')' => ("Digit0", 48),
        '!' => ("Digit1", 49),
        '@' => ("Digit2", 50),
        '#' => ("Digit3", 51),
        '$' => ("Digit4", 52),
        '%' => ("Digit5", 53),
        '^' => ("Digit6", 54),
        '&' => ("Digit7", 55),
        '*' => ("Digit8", 56),
        '(' => ("Digit9", 57),
        ';' | ':' => ("Semicolon", 186),
        '=' | '+' => ("Equal", 187),
        ',' | '<' => ("Comma", 188),
        '-' | '_' => ("Minus", 189),
        '.' | '>' => ("Period", 190),
        '/' | '?' => ("Slash", 191),
        '`' | '~' => ("Backquote", 192),
        '[' | '{' => ("BracketLeft", 219),
        '\\' | '|' => ("Backslash", 220),
        ']' | '}' => ("BracketRight", 221),
        '\'' | '"' => ("Quote", 222),
        _ => ("", 0),
    };
    (code.to_string(), kc)
}

/// keyDown (with text when it types and no command modifier is held) and
/// keyUp.
fn key_events(def: &KeyDef, modifiers: &[Modifier]) -> Vec<Value> {
    let bits = modifier_bits(modifiers);
    let command = modifiers
        .iter()
        .any(|m| matches!(m, Modifier::Ctrl | Modifier::Meta | Modifier::Alt));
    let text = def.text.as_deref().filter(|_| !command);
    let mut down = json!({
        "type": if text.is_some() { "keyDown" } else { "rawKeyDown" },
        "modifiers": bits,
        "key": def.key,
        "code": def.code,
        "windowsVirtualKeyCode": def.key_code,
    });
    if let Some(t) = text {
        down["text"] = json!(t);
        down["unmodifiedText"] = json!(t);
    }
    // Headless Chrome on macOS doesn't map ⌘-shortcuts to editing commands
    // by itself.
    if cfg!(target_os = "macos") && modifiers.contains(&Modifier::Meta) {
        let cmd = match def.key.to_ascii_lowercase().as_str() {
            "a" => Some("selectAll"),
            "c" => Some("copy"),
            "x" => Some("cut"),
            "v" => Some("paste"),
            "z" if modifiers.contains(&Modifier::Shift) => Some("redo"),
            "z" => Some("undo"),
            _ => None,
        };
        if let Some(c) = cmd {
            down["commands"] = json!([c]);
        }
    }
    let up = json!({
        "type": "keyUp",
        "modifiers": bits,
        "key": def.key,
        "code": def.code,
        "windowsVirtualKeyCode": def.key_code,
    });
    vec![down, up]
}

/// The encoded image's real size (PNG's IHDR, JPEG's SOF), from its
/// first bytes only.
fn image_size(b64: &str, format: ImageFormat) -> Option<(u32, u32)> {
    match format {
        ImageFormat::Png => png_size(b64),
        ImageFormat::Jpeg => jpeg_size(b64),
    }
}

/// Width and height from a base64 JPEG's start-of-frame marker. Decodes
/// at most the first 48 KB; Chrome's SOF comes right after the tables.
fn jpeg_size(b64: &str) -> Option<(u32, u32)> {
    let take = b64.len().min(64 * 1024) / 4 * 4;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64.get(..take)?)
        .ok()?;
    if bytes.get(..2)? != [0xFF, 0xD8] {
        return None;
    }
    let mut i = 2;
    while i + 4 <= bytes.len() {
        if bytes[i] != 0xFF {
            return None;
        }
        let marker = bytes[i + 1];
        if marker == 0xFF {
            i += 1; // fill byte
            continue;
        }
        let len = usize::from(u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]));
        let sof = (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC);
        if sof {
            let f = bytes.get(i + 5..i + 9)?;
            let h = u32::from(u16::from_be_bytes([f[0], f[1]]));
            let w = u32::from(u16::from_be_bytes([f[2], f[3]]));
            return Some((w, h));
        }
        i += 2 + len;
    }
    None
}

/// Width and height from a base64 PNG's IHDR, decoding only its header.
fn png_size(b64: &str) -> Option<(u32, u32)> {
    let head = base64::engine::general_purpose::STANDARD
        .decode(b64.get(..32)?)
        .ok()?;
    if head.len() < 24 || &head[..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let w = u32::from_be_bytes(head[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(head[20..24].try_into().ok()?);
    Some((w, h))
}

// --- page state, fed by CDP events -------------------------------------------------

struct Ring<T> {
    items: VecDeque<T>,
    /// The id the next entry gets.
    next: u64,
}

impl<T> Default for Ring<T> {
    fn default() -> Self {
        Ring {
            items: VecDeque::with_capacity(16),
            next: 1,
        }
    }
}

trait HasId {
    fn id(&self) -> u64;
}
impl HasId for ConsoleEntry {
    fn id(&self) -> u64 {
        self.id
    }
}
impl HasId for NetworkEntry {
    fn id(&self) -> u64 {
        self.id
    }
}

impl<T: Clone + HasId> Ring<T> {
    fn push(&mut self, make: impl FnOnce(u64) -> T) {
        let id = self.next;
        self.next += 1;
        if self.items.len() >= RING {
            self.items.pop_front();
        }
        self.items.push_back(make(id));
    }

    fn since(&self, since: u64) -> Vec<T> {
        self.items
            .iter()
            .filter(|e| e.id() >= since)
            .cloned()
            .collect()
    }
}

struct Req {
    method: String,
    url: String,
    /// CDP's monotonic seconds.
    start: f64,
    /// Wall clock, ms since the epoch.
    at: f64,
    status: Option<u16>,
    document: bool,
    /// Already in the ring (failed status): don't add it again as slow.
    logged: bool,
}

#[derive(Default)]
struct PageState {
    console: Ring<ConsoleEntry>,
    network: Ring<NetworkEntry>,
    requests: HashMap<String, Req>,
    /// Main-frame commits, same-document ones included.
    nav_seq: u64,
    /// Main-frame loads started.
    load_seq: u64,
    loading: bool,
    url: String,
    /// The main document's HTTP status.
    doc_status: Option<u16>,
    isolated_ctx: Option<i64>,
    /// Main-frame documents refused by the allowlist, and the last reason.
    blocked_seq: u64,
    blocked_reported: u64,
    blocked: Option<String>,
    /// Popups this page opened: still being closed, closed, and the last
    /// one's note.
    popups_pending: u32,
    popup_seq: u64,
    popup_reported: u64,
    popup: Option<String>,
    crashed: bool,
    detached: bool,
}

impl PageState {
    /// What was blocked since the last result said so (a navigation off
    /// the allowlist, a popup), marking it said.
    fn take_notes(&mut self) -> Option<String> {
        let mut notes = Vec::new();
        if self.blocked_seq > self.blocked_reported {
            self.blocked_reported = self.blocked_seq;
            notes.extend(self.blocked.clone());
        }
        if self.popup_seq > self.popup_reported {
            self.popup_reported = self.popup_seq;
            notes.extend(self.popup.clone());
        }
        (!notes.is_empty()).then(|| notes.join(" "))
    }
}

struct PageShared {
    target_id: String,
    st: Mutex<PageState>,
    /// Bumped on every change a waiter may care about.
    changed: watch::Sender<u64>,
    /// Fetch pauses, decided by `page_task` (bounded: a full queue fails
    /// the request rather than growing).
    to_task: mpsc::Sender<Event>,
    /// A plugin's headless page (`plugins::web_headless`): the one path
    /// prefix its main frame may load, its own `/web/{grant}/`. A window's
    /// plugin page can't navigate away (its guard, the app's policy), so
    /// neither may this one.
    pinned: Mutex<Option<String>>,
}

impl PageShared {
    fn new(target_id: String, to_task: mpsc::Sender<Event>) -> Self {
        PageShared {
            target_id,
            st: Mutex::new(PageState::default()),
            changed: watch::channel(0).0,
            to_task,
            pinned: Mutex::new(None),
        }
    }

    fn update(&self, f: impl FnOnce(&mut PageState)) {
        f(&mut lock(&self.st));
        self.changed.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// Waits until `pred` holds (true) or `deadline` passes (false).
    async fn wait(&self, deadline: Instant, pred: impl Fn(&PageState) -> bool) -> bool {
        let mut rx = self.changed.subscribe();
        loop {
            let ok = {
                let st = lock(&self.st);
                pred(&st)
            };
            if ok {
                return true;
            }
            let woke = tokio::time::timeout_at(deadline.into(), rx.changed()).await;
            if !matches!(woke, Ok(Ok(()))) {
                let st = lock(&self.st);
                return pred(&st);
            }
        }
    }

    fn is_main(&self, frame: &Value) -> bool {
        frame.as_str() == Some(self.target_id.as_str())
    }

    /// One event for this page. Runs on the CDP reader task: no waiting
    /// (`conn` only fires).
    fn on_event(&self, ev: Event, conn: Option<&Conn>) {
        let p = &ev.params;
        match ev.method.as_str() {
            "Fetch.requestPaused" => {
                let request_id = p["requestId"].as_str().unwrap_or_default().to_string();
                let session = ev.session.clone();
                if let Err(e) = self.to_task.try_send(ev) {
                    // Never leave a request paused: refuse it.
                    let ev = e.into_inner();
                    let url = ev.params["request"]["url"].as_str().unwrap_or_default();
                    self.note_blocked_frame("GET", url, "too many page loads at once");
                    if let Some(conn) = conn {
                        conn.fire(
                            "Fetch.failRequest",
                            json!({"requestId": request_id, "errorReason": "BlockedByClient"}),
                            session.as_deref(),
                        );
                    }
                }
            }
            "Page.javascriptDialogOpening" => {
                let kind = p["type"].as_str().unwrap_or("alert").to_string();
                let message = p["message"].as_str().unwrap_or_default();
                // Nobody can answer a dialog in a headless page, and an open
                // one stalls every script: accept alerts and leave-page
                // prompts, dismiss confirm/prompt.
                let accept = matches!(kind.as_str(), "alert" | "beforeunload");
                let text = format!(
                    "[{kind} dialog, {}] {message}",
                    if accept { "accepted" } else { "dismissed" }
                );
                self.update(|st| {
                    st.console.push(|id| ConsoleEntry {
                        id,
                        level: "warn".to_string(),
                        text: cap(&text, TEXT_MAX),
                        at: now_ms(),
                    })
                });
                if let Some(conn) = conn {
                    conn.fire(
                        "Page.handleJavaScriptDialog",
                        json!({"accept": accept}),
                        ev.session.as_deref(),
                    );
                }
            }
            "Runtime.consoleAPICalled" => {
                let Some(level) = console_level(p["type"].as_str().unwrap_or("log")) else {
                    return;
                };
                let text = p["args"]
                    .as_array()
                    .map(|a| a.iter().map(remote_text).collect::<Vec<_>>().join(" "))
                    .unwrap_or_default();
                let at = p["timestamp"].as_f64().unwrap_or_else(now_ms);
                self.update(|st| {
                    st.console.push(|id| ConsoleEntry {
                        id,
                        level: level.to_string(),
                        text: cap(&text, TEXT_MAX),
                        at,
                    })
                });
            }
            "Runtime.exceptionThrown" => {
                let d = &p["exceptionDetails"];
                let mut text = d["exception"]["description"]
                    .as_str()
                    .or_else(|| d["text"].as_str())
                    .unwrap_or("Uncaught error")
                    .to_string();
                if let Some(url) = d["url"].as_str().filter(|u| !u.is_empty()) {
                    if !text.contains(url) {
                        let line = d["lineNumber"].as_i64().unwrap_or(0) + 1;
                        text.push_str(&format!(" ({url}:{line})"));
                    }
                }
                let at = p["timestamp"].as_f64().unwrap_or_else(now_ms);
                self.update(|st| {
                    st.console.push(|id| ConsoleEntry {
                        id,
                        level: "exception".to_string(),
                        text: cap(&text, TEXT_MAX),
                        at,
                    })
                });
            }
            "Runtime.executionContextCreated" => {
                let c = &p["context"];
                let aux = &c["auxData"];
                if self.is_main(&aux["frameId"]) && aux["isDefault"] == false && c["name"] == WORLD
                {
                    let id = c["id"].as_i64();
                    self.update(|st| st.isolated_ctx = id);
                }
            }
            "Runtime.executionContextDestroyed" => {
                let gone = p["executionContextId"].as_i64();
                self.update(|st| {
                    if st.isolated_ctx == gone {
                        st.isolated_ctx = None;
                    }
                });
            }
            "Runtime.executionContextsCleared" => self.update(|st| st.isolated_ctx = None),
            "Page.frameNavigated" => {
                let f = &p["frame"];
                if f.get("parentId").is_none_or(Value::is_null) {
                    let url = format!(
                        "{}{}",
                        f["url"].as_str().unwrap_or_default(),
                        f["urlFragment"].as_str().unwrap_or_default()
                    );
                    self.update(|st| {
                        st.url = url;
                        st.nav_seq += 1;
                    });
                }
            }
            "Page.navigatedWithinDocument" if self.is_main(&p["frameId"]) => {
                let url = p["url"].as_str().unwrap_or_default().to_string();
                self.update(|st| {
                    st.url = url;
                    st.nav_seq += 1;
                });
            }
            "Page.frameStartedLoading" if self.is_main(&p["frameId"]) => self.update(|st| {
                st.loading = true;
                st.load_seq += 1;
            }),
            "Page.frameStoppedLoading" if self.is_main(&p["frameId"]) => {
                self.update(|st| st.loading = false)
            }
            "Inspector.targetCrashed" => self.update(|st| st.crashed = true),
            "Inspector.detached" => self.update(|st| st.detached = true),
            "Network.requestWillBeSent" => self.on_request(p),
            "Network.responseReceived" => {
                let id = p["requestId"].as_str().unwrap_or_default();
                let status = p["response"]["status"]
                    .as_u64()
                    .or_else(|| p["response"]["status"].as_f64().map(|f| f as u64))
                    .and_then(|s| u16::try_from(s).ok());
                let ts = p["timestamp"].as_f64().unwrap_or(0.0);
                let main_doc = p["type"] == "Document" && self.is_main(&p["frameId"]);
                self.update(|st| {
                    if main_doc {
                        st.doc_status = status;
                    }
                    let Some(req) = st.requests.get_mut(id) else {
                        return;
                    };
                    req.status = status;
                    if status.is_some_and(|s| s >= 400) && !req.logged {
                        req.logged = true;
                        let entry = net_entry(req, status, None, ts);
                        st.network.push(|id| NetworkEntry { id, ..entry });
                    }
                });
            }
            "Network.loadingFinished" => {
                let id = p["requestId"].as_str().unwrap_or_default();
                let ts = p["timestamp"].as_f64().unwrap_or(0.0);
                self.update(|st| {
                    let Some(req) = st.requests.remove(id) else {
                        return;
                    };
                    if !req.logged && (ts - req.start) * 1000.0 >= 1000.0 {
                        let entry = net_entry(&req, req.status, None, ts);
                        st.network.push(|id| NetworkEntry { id, ..entry });
                    }
                });
            }
            "Network.loadingFailed" => {
                let id = p["requestId"].as_str().unwrap_or_default();
                let ts = p["timestamp"].as_f64().unwrap_or(0.0);
                let error = p["errorText"].as_str().unwrap_or("failed").to_string();
                let canceled = p["canceled"].as_bool().unwrap_or(false);
                self.update(|st| {
                    let Some(req) = st.requests.remove(id) else {
                        return;
                    };
                    // A cancelled request is a navigation away, not a
                    // failure; a document we blocked is already logged.
                    if canceled || (req.document && error.contains("BLOCKED_BY_CLIENT")) {
                        return;
                    }
                    let entry = net_entry(&req, req.status, Some(error), ts);
                    st.network.push(|id| NetworkEntry { id, ..entry });
                });
            }
            _ => {}
        }
    }

    fn on_request(&self, p: &Value) {
        let id = p["requestId"].as_str().unwrap_or_default().to_string();
        let url = p["request"]["url"].as_str().unwrap_or_default();
        if url.starts_with("data:") || url.starts_with("blob:") {
            return;
        }
        // The browser fetches `/favicon.ico` by itself, for every page: a
        // 404 or a sandboxed file page's blocked icon is not the page's
        // failure, so it never reaches the record.
        if is_browser_favicon(p) {
            return;
        }
        let method = p["request"]["method"].as_str().unwrap_or("GET").to_string();
        let ts = p["timestamp"].as_f64().unwrap_or(0.0);
        let at = p["wallTime"]
            .as_f64()
            .map(|s| s * 1000.0)
            .unwrap_or_else(now_ms);
        let document = p["type"] == "Document";
        let main_doc = document && self.is_main(&p["frameId"]);
        // A subframe's document may finish in its own (out-of-process)
        // target, which never reports back here: tracking it would hold the
        // in-flight count up forever. Its allowlist verdict is in the ring.
        if document && !main_doc {
            return;
        }
        let redirect = p["redirectResponse"]["status"]
            .as_u64()
            .and_then(|s| u16::try_from(s).ok());
        let url = url.to_string();
        self.update(|st| {
            if main_doc && redirect.is_none() {
                st.doc_status = None;
            }
            // A redirect reuses the request id: the hop ended with its
            // redirect status; keep timing the request from its start.
            if let Some(req) = st.requests.get_mut(&id) {
                req.url = url;
                req.status = redirect;
                return;
            }
            if st.requests.len() < MAX_REQUESTS {
                st.requests.insert(
                    id,
                    Req {
                        method,
                        url,
                        start: ts,
                        at,
                        status: None,
                        document,
                        logged: false,
                    },
                );
            }
        });
    }

    /// A main-frame document refused by the allowlist.
    fn note_blocked(&self, method: &str, url: &str, why: &str) {
        let text = format!("Blocked a navigation to {url}: {why}");
        let error = format!("blocked: {why}");
        self.update(|st| {
            st.blocked_seq += 1;
            st.blocked = Some(text);
            st.network.push(|id| NetworkEntry {
                id,
                method: method.to_string(),
                url: cap(url, URL_MAX),
                status: None,
                error: Some(cap(&error, ERROR_MAX)),
                ms: None,
                at: now_ms(),
            });
        });
    }

    /// A subframe document refused by the allowlist: in the network ring
    /// only (the page itself didn't navigate).
    fn note_blocked_frame(&self, method: &str, url: &str, why: &str) {
        let error = format!("blocked: {why}");
        self.update(|st| {
            st.network.push(|id| NetworkEntry {
                id,
                method: method.to_string(),
                url: cap(url, URL_MAX),
                status: None,
                error: Some(cap(&error, ERROR_MAX)),
                ms: None,
                at: now_ms(),
            });
        });
    }

    /// A popup this page opened was closed (its first document's URL, if
    /// it asked for one).
    fn note_popup(&self, url: Option<&str>) {
        let text = match url.filter(|u| !u.is_empty()) {
            Some(u) => format!(
                "A popup to {} was blocked; use browser_navigate to open it.",
                cap(u, URL_MAX)
            ),
            None => "A popup window was blocked.".to_string(),
        };
        self.update(|st| {
            st.popups_pending = st.popups_pending.saturating_sub(1);
            st.popup_seq += 1;
            st.popup = Some(text);
        });
    }
}

fn net_entry(req: &Req, status: Option<u16>, error: Option<String>, ts: f64) -> NetworkEntry {
    let ms = (ts > 0.0 && req.start > 0.0).then(|| ((ts - req.start) * 1000.0).max(0.0).round());
    NetworkEntry {
        id: 0,
        method: req.method.clone(),
        url: cap(&req.url, URL_MAX),
        status,
        error: error.map(|e| cap(&e, ERROR_MAX)),
        ms,
        at: req.at,
    }
}

fn console_level(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "log"
        | "dir"
        | "dirxml"
        | "table"
        | "trace"
        | "count"
        | "timeEnd"
        | "startGroup"
        | "startGroupCollapsed"
        | "profile"
        | "profileEnd" => "log",
        "info" => "info",
        "warning" => "warn",
        "error" | "assert" => "error",
        "debug" => "debug",
        // clear, endGroup: no message.
        _ => return None,
    })
}

/// A console argument as text: primitives as themselves, objects from
/// their preview when CDP sent one.
fn remote_text(v: &Value) -> String {
    match v["type"].as_str().unwrap_or_default() {
        "string" => v["value"].as_str().unwrap_or_default().to_string(),
        "undefined" => "undefined".to_string(),
        "number" | "boolean" | "bigint" => v
            .get("unserializableValue")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| v.get("value").map(Value::to_string))
            .or_else(|| v["description"].as_str().map(str::to_string))
            .unwrap_or_default(),
        "object" if v["subtype"] == "null" => "null".to_string(),
        _ => {
            if let Some(props) = v["preview"]["properties"].as_array() {
                let array = v["subtype"] == "array";
                let parts: Vec<String> = props
                    .iter()
                    .map(|p| {
                        let val = p["value"].as_str().unwrap_or_default();
                        let val = if p["type"] == "string" {
                            format!("{val:?}")
                        } else {
                            val.to_string()
                        };
                        if array {
                            val
                        } else {
                            format!("{}: {val}", p["name"].as_str().unwrap_or_default())
                        }
                    })
                    .collect();
                let more = if v["preview"]["overflow"] == true {
                    ", …"
                } else {
                    ""
                };
                if array {
                    format!("[{}{more}]", parts.join(", "))
                } else {
                    format!("{{{}{more}}}", parts.join(", "))
                }
            } else {
                v["description"]
                    .as_str()
                    .or_else(|| v["className"].as_str())
                    .unwrap_or("[object]")
                    .to_string()
            }
        }
    }
}

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

/// At most `max` bytes, cut at a char boundary, marked with an ellipsis.
fn cap(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max.saturating_sub(3);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

/// Where the CDP reader sends every event, and the browser-level target
/// state: our pages by session, auto-attached page targets not yet claimed
/// by `create_page`, and popups being closed.
struct Router {
    conn: OnceLock<Weak<Conn>>,
    /// Our pages, by CDP session id.
    sessions: Mutex<HashMap<String, Arc<PageShared>>>,
    /// Target id → session id of auto-attached page targets nobody has
    /// claimed yet (bounded by [`MAX_UNCLAIMED`]).
    attached: Mutex<HashMap<String, String>>,
    attached_tx: watch::Sender<u64>,
    /// Popups being closed, by session id.
    popups: Mutex<HashMap<String, Popup>>,
    to_popups: mpsc::Sender<PopupJob>,
}

struct Popup {
    target_id: String,
    opener: String,
}

struct PopupJob {
    session: String,
    target_id: String,
    /// `None`: a page target without an opener, closed if nobody claims it.
    opener: Option<String>,
}

impl Router {
    fn conn(&self) -> Option<Arc<Conn>> {
        self.conn.get().and_then(Weak::upgrade)
    }

    fn page_by_target(&self, target_id: &str) -> Option<Arc<PageShared>> {
        lock(&self.sessions)
            .values()
            .find(|s| s.target_id == target_id)
            .cloned()
    }

    /// Runs on the CDP reader task: no waiting, only fires.
    fn on_event(&self, ev: Event) {
        let conn = self.conn();
        if let Some(s) = ev.session.as_deref() {
            let shared = lock(&self.sessions).get(s).cloned();
            if let Some(shared) = shared {
                shared.on_event(ev, conn.as_deref());
                return;
            }
            if ev.method == "Fetch.requestPaused" {
                // A popup's first document: refuse it unsent, close the
                // popup, and tell its opener where it was going.
                let popup = lock(&self.popups).remove(s);
                if let Some(popup) = popup {
                    if let Some(conn) = conn.as_deref() {
                        conn.fire(
                            "Fetch.failRequest",
                            json!({"requestId": ev.params["requestId"], "errorReason": "BlockedByClient"}),
                            Some(s),
                        );
                        conn.fire(
                            "Target.closeTarget",
                            json!({"targetId": popup.target_id}),
                            None,
                        );
                    }
                    if let Some(opener) = self.page_by_target(&popup.opener) {
                        opener.note_popup(ev.params["request"]["url"].as_str());
                    }
                }
            }
            return;
        }
        let p = &ev.params;
        match ev.method.as_str() {
            "Target.attachedToTarget" => {
                let session = p["sessionId"].as_str().unwrap_or_default().to_string();
                let info = &p["targetInfo"];
                let target_id = info["targetId"].as_str().unwrap_or_default().to_string();
                // Tabs that existed before auto-attach was on run already.
                if p["waitingForDebugger"] != true || session.is_empty() {
                    return;
                }
                if info["type"] != "page" {
                    if let Some(conn) = conn.as_deref() {
                        conn.fire("Runtime.runIfWaitingForDebugger", json!({}), Some(&session));
                        conn.fire(
                            "Target.detachFromTarget",
                            json!({"sessionId": session}),
                            None,
                        );
                    }
                    return;
                }
                let opener = info["openerId"]
                    .as_str()
                    .filter(|o| !o.is_empty())
                    .map(str::to_string);
                match &opener {
                    Some(o) => {
                        if let Some(page) = self.page_by_target(o) {
                            page.update(|st| st.popups_pending += 1);
                        }
                        lock(&self.popups).insert(
                            session.clone(),
                            Popup {
                                target_id: target_id.clone(),
                                opener: o.clone(),
                            },
                        );
                    }
                    None => {
                        let mut attached = lock(&self.attached);
                        if attached.len() < MAX_UNCLAIMED {
                            attached.insert(target_id.clone(), session.clone());
                        }
                        drop(attached);
                        self.attached_tx.send_modify(|n| *n = n.wrapping_add(1));
                    }
                }
                let job = PopupJob {
                    session,
                    target_id,
                    opener,
                };
                if let Err(e) = self.to_popups.try_send(job) {
                    // Too many at once: close it unread (it never ran).
                    let job = e.into_inner();
                    if job.opener.is_some() {
                        let popup = lock(&self.popups).remove(&job.session);
                        if let Some(page) = popup.and_then(|p| self.page_by_target(&p.opener)) {
                            page.note_popup(None);
                        }
                        if let Some(conn) = conn.as_deref() {
                            conn.fire(
                                "Target.closeTarget",
                                json!({"targetId": job.target_id}),
                                None,
                            );
                        }
                    }
                }
            }
            "Target.detachedFromTarget" => {
                let Some(s) = p["sessionId"].as_str() else {
                    return;
                };
                let shared = lock(&self.sessions).get(s).cloned();
                if let Some(shared) = shared {
                    shared.update(|st| st.detached = true);
                }
                let popup = lock(&self.popups).remove(s);
                if let Some(page) = popup.and_then(|p| self.page_by_target(&p.opener)) {
                    page.note_popup(None);
                }
                lock(&self.attached).retain(|_, v| v != s);
            }
            _ => {}
        }
    }
}

/// Closes popups and unclaimed page targets, a few at a time.
async fn popup_task(router: Weak<Router>, mut rx: mpsc::Receiver<PopupJob>) {
    let mut jobs = tokio::task::JoinSet::new();
    while let Some(job) = rx.recv().await {
        while jobs.try_join_next().is_some() {}
        while jobs.len() >= POPUP_CONCURRENCY {
            jobs.join_next().await;
        }
        let Some(router) = router.upgrade() else {
            return;
        };
        jobs.spawn(close_popup(router, job));
    }
}

async fn close_popup(router: Arc<Router>, job: PopupJob) {
    let Some(conn) = router.conn() else {
        return;
    };
    if job.opener.is_none() {
        // Ours, unless nobody claims it: a window opened without an opener
        // (it is still paused, so it never sent anything).
        tokio::time::sleep(UNCLAIMED_GRACE).await;
        let unclaimed = lock(&router.attached).remove(&job.target_id).is_some();
        if unclaimed {
            conn.fire(
                "Target.closeTarget",
                json!({"targetId": job.target_id}),
                None,
            );
        }
        return;
    }
    // Hold the popup's first document so its URL is known and nothing is
    // sent; the router refuses it and closes the popup when it comes.
    let held = conn
        .call(
            "Fetch.enable",
            json!({"patterns": [{"urlPattern": "*", "resourceType": "Document", "requestStage": "Request"}]}),
            Some(&job.session),
            Duration::from_secs(5),
        )
        .await
        .is_ok();
    if held {
        conn.fire(
            "Runtime.runIfWaitingForDebugger",
            json!({}),
            Some(&job.session),
        );
        tokio::time::sleep(POPUP_WAIT).await;
    }
    // Still here: it never asked for a document (an empty window), or the
    // hold failed.
    let popup = lock(&router.popups).remove(&job.session);
    if let Some(popup) = popup {
        conn.fire(
            "Target.closeTarget",
            json!({"targetId": popup.target_id}),
            None,
        );
        if let Some(page) = router.page_by_target(&popup.opener) {
            page.note_popup(None);
        }
    }
}

/// Decides a page's Fetch pauses (the allowlist, for every document the
/// page loads), several at once, for the page's life.
async fn page_task(
    conn: Arc<Conn>,
    session: String,
    shared: Arc<PageShared>,
    state: Weak<AppState>,
    mut rx: mpsc::Receiver<Event>,
) {
    let mut jobs = tokio::task::JoinSet::new();
    while let Some(ev) = rx.recv().await {
        while jobs.try_join_next().is_some() {}
        while jobs.len() >= FETCH_CONCURRENCY {
            jobs.join_next().await;
        }
        jobs.spawn(decide(
            Arc::clone(&conn),
            session.clone(),
            Arc::clone(&shared),
            state.clone(),
            ev,
        ));
    }
}

/// One paused document request: continue it, or fail it with
/// `BlockedByClient` and say why.
async fn decide(
    conn: Arc<Conn>,
    session: String,
    shared: Arc<PageShared>,
    state: Weak<AppState>,
    ev: Event,
) {
    let p = &ev.params;
    let Some(request_id) = p["requestId"].as_str() else {
        return;
    };
    let url = p["request"]["url"].as_str().unwrap_or_default();
    let method = p["request"]["method"].as_str().unwrap_or("GET");
    let pinned = lock(&shared.pinned).clone();
    let verdict = match pinned {
        Some(prefix) if shared.is_main(&p["frameId"]) && !url_path(url).starts_with(&prefix) => {
            Err("a plugin's page stays on its own page".to_string())
        }
        _ if local_document(url) => Ok(()),
        _ => allow_document(&state, url).await,
    };
    let (cmd, params) = match verdict {
        Ok(()) => ("Fetch.continueRequest", json!({"requestId": request_id})),
        Err(why) => {
            if shared.is_main(&p["frameId"]) {
                tracing::info!(%url, %why, "agent browser: blocked a main-frame navigation");
                shared.note_blocked(method, url, &why);
            } else {
                tracing::info!(%url, %why, "agent browser: blocked a subframe document");
                shared.note_blocked_frame(method, url, &why);
            }
            (
                "Fetch.failRequest",
                json!({"requestId": request_id, "errorReason": "BlockedByClient"}),
            )
        }
    };
    let _ = conn
        .call(cmd, params, Some(&session), Duration::from_secs(5))
        .await;
}

/// Documents that never leave the browser (srcdoc is `about:srcdoc`).
fn local_document(url: &str) -> bool {
    let lower = url.get(..6).unwrap_or(url).to_ascii_lowercase();
    lower.starts_with("about:") || lower.starts_with("data:") || lower.starts_with("blob:")
}

/// The allowlist for a document: `Err` is why it was refused.
async fn allow_document(state: &Weak<AppState>, url: &str) -> Result<(), String> {
    let Some((host, port)) = http_target(url) else {
        return Err("only http and https pages can be opened".to_string());
    };
    let Some(state) = state.upgrade() else {
        return Err("the daemon is shutting down".to_string());
    };
    let host = proxy::normalize_host(&host).to_ascii_lowercase();
    match tokio::time::timeout(
        Duration::from_secs(10),
        proxy::check_target(&state, &host, port),
    )
    .await
    {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(proxy::Refusal::ConfirmRequired)) => Err(format!(
            "{host}:{port} is outside the allowlist (loopback, this host, or a node one of your \
             running jobs is on). Ask the user to open it in a browser pane instead."
        )),
        // A ticketed file (`file_page`): the one daemon path a page may load.
        Ok(Err(proxy::Refusal::Daemon)) if super::file_page::is_raw_path(url_path(url)) => Ok(()),
        // A plugin's page under its grant (the headless host,
        // `plugins::web_headless`): the grant is the capability.
        Ok(Err(proxy::Refusal::Daemon)) if crate::plugins::web::is_page_path(url_path(url)) => {
            Ok(())
        }
        Ok(Err(proxy::Refusal::Daemon)) => Err(format!(
            "{host}:{port} is the Chimaera daemon itself, which the agent browser never opens."
        )),
        Ok(Err(proxy::Refusal::Invalid)) => Err(format!("`{host}` is not a valid host.")),
        Err(_) => Err("couldn't check the target against the allowlist in time".to_string()),
    }
}

/// A `Network.requestWillBeSent` for the icon the browser asks for on its
/// own (initiator `other`, not a document), not one the page linked.
fn is_browser_favicon(p: &Value) -> bool {
    p["initiator"]["type"] == "other"
        && p["type"] != "Document"
        && url_path(p["request"]["url"].as_str().unwrap_or_default())
            .split(['?', '#'])
            .next()
            == Some("/favicon.ico")
}

/// The path (+ query) of an absolute URL; `/` when it has none.
fn url_path(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.find(['/', '?', '#']).map_or("/", |at| &rest[at..])
}

/// `http(s)://[user@]host[:port]/…` → (host, port).
fn http_target(url: &str) -> Option<(String, u16)> {
    let (scheme, rest) = url.split_once("://")?;
    let default = match scheme.to_ascii_lowercase().as_str() {
        "http" => 80,
        "https" => 443,
        _ => return None,
    };
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
        let (h, after) = v6.split_once(']')?;
        let port = after.strip_prefix(':');
        (h.to_string(), port)
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), Some(p)),
            None => (authority.to_string(), None),
        }
    };
    let port = match port {
        None | Some("") => default,
        Some(p) => p.parse().ok()?,
    };
    (!host.is_empty()).then_some((host, port))
}

// A real browser, launched the POSIX way (see `start_with_pipe`).
#[cfg(test)]
mod live_tests;
#[cfg(test)]
mod tests;
#[cfg(windows)]
mod windows;
