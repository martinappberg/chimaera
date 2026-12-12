//! Opening UI windows, the live-tunnel health monitor, and reopening the
//! persisted window set at launch. One central monitor owns liveness
//! transitions; successful connect flights publish endpoint identity too.
//! Windows and the home screen only listen, so there is no per-window probe
//! stampede.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

use super::connect::{do_connect, emit_host_status, with_hosts, HostStatus};
use super::{
    app_navigation_allowed, authorize_daemon_origin, daemon_navigation_allowed, is_srcdoc_frame,
    lock, Shell, WindowScope,
};
use crate::windows::WindowRecord;

static WINDOW_SEQ: AtomicU64 = AtomicU64::new(0);
/// One timeout is weak evidence on an SSH/ProxyJump/HPC path. Three
/// consecutive authenticated misses still detect a dead forward promptly,
/// while a scheduler or network hiccup does not tear down a usable tunnel.
const HEALTH_FAILURES_BEFORE_DOWN: u8 = 3;
/// The monitor's tick: a `tokio::time::interval` — every due tunnel is
/// probed once per tick, and a tick that falls while the previous round is
/// still draining is delayed, not queued, so the wall-clock period is
/// max(HEALTH_TICK, slowest probe): a down host's probe burns its full 2 s
/// timeout inside the tick. Cadences below are tick COUNTS, never a
/// wall-clock promise.
const HEALTH_TICK: Duration = Duration::from_secs(3);
/// Once a tunnel is confirmed down, each further miss doubles its probe
/// interval up to this many ticks. A dead host — a browser-only machine, a
/// dismissed reconnect, a cluster in maintenance — otherwise costs a failed
/// 2 s authenticated probe every tick, indefinitely.
const HEALTH_BACKOFF_CAP_TICKS: u32 = 10;
/// Compute-job keys cap lower: a job window whose reconnect banner was
/// dismissed has the monitor as its ONLY recovery signal.
const HEALTH_BACKOFF_CAP_COMPUTE_TICKS: u32 = 2;

/// Per-tunnel probe confidence. `down` and the backoff interval are pure
/// functions of the consecutive-miss count; the only other state is the
/// skip countdown.
#[derive(Default)]
struct HealthConfidence {
    consecutive_failures: u8,
    /// Ticks still to skip before this tunnel is probed again.
    skip_ticks: u32,
}

impl HealthConfidence {
    fn down(&self) -> bool {
        self.consecutive_failures >= HEALTH_FAILURES_BEFORE_DOWN
    }

    /// Ticks between probes: every tick until confirmed down, then doubling
    /// per further miss (1, 2, 4, 8, …) up to `cap`.
    fn interval_ticks(&self, cap: u32) -> u32 {
        let past_down = self
            .consecutive_failures
            .saturating_sub(HEALTH_FAILURES_BEFORE_DOWN);
        1u32.checked_shl(u32::from(past_down))
            .unwrap_or(u32::MAX)
            .min(cap.max(1))
    }

    /// Claim this tick's probe slot: `true` = probe now; otherwise the tick
    /// is consumed counting the backoff down.
    fn take_probe_slot(&mut self) -> bool {
        if self.skip_ticks == 0 {
            return true;
        }
        self.skip_ticks -= 1;
        false
    }

    /// `Some(true)` = recovered, `Some(false)` = confirmed down, `None` = no
    /// externally visible transition. A newly installed tunnel starts from a
    /// proven-good baseline: `open_proven_tunnel` authenticated it before the
    /// shell inserted it. Any success returns the cadence to every tick; a
    /// miss on an already-down tunnel backs the next probe off (`cap` ticks
    /// at most).
    fn sample(&mut self, up: bool, cap: u32) -> Option<bool> {
        if up {
            let was_down = self.down();
            *self = Self::default();
            return was_down.then_some(true);
        }
        let was_down = self.down();
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        if was_down {
            // Still dead: probe less often. The confirming miss itself keeps
            // the every-tick cadence, so the first gap while down is one tick.
            self.skip_ticks = self.interval_ticks(cap) - 1;
            return None;
        }
        self.down().then_some(false)
    }

    /// A connect flight performed its own authenticated proof and published
    /// the recovery edge, so monitoring starts a fresh confidence window —
    /// every-tick cadence included — without emitting a duplicate `connected`.
    fn reset_after_external_proof(&mut self) {
        *self = Self::default();
    }
}

struct TunnelEndpoint {
    key: String,
    port: u16,
    token: String,
    is_compute: bool,
    /// The login node a pool alias's tunnel is pinned to: a recovery's
    /// `connected` carries it like every other, so the row never loses it.
    node: Option<String>,
}

/// Open a UI window on a daemon: local (`record.alias` None) or a connected
/// remote's tunnel. `record.ws` scopes the window to a workspace; None lands
/// on the home screen. The record's stable id rides the hash as `win=` — the
/// SPA keys its daemon-side view state on it, so reopening this record IS
/// reopening this window — and its geometry (when present: a restore)
/// replaces the default placement.
/// WebView2 runs its browser keys before the page sees them (wry leaves them
/// on, and tauri has no switch): Ctrl+R, Ctrl+Shift+R, Shift+F5 and Ctrl+F5
/// reloaded the window past the workbench's unsaved-work gate, Ctrl+P opened
/// a print preview of the workbench, Alt+Left/Right navigated it. Off, they
/// reach the page as keys, which the workbench handles or ignores (it claims
/// F5 and Ctrl+F itself), as pane views already do (`native_view/win.rs`).
/// WebView2's own DevTools keys go with them.
#[cfg(windows)]
fn browser_keys_to_page(window: &tauri::WebviewWindow) {
    let result = window.with_webview(|webview| {
        use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings3;
        use windows_core::Interface;
        // SAFETY: COM calls on the web view's own thread (`with_webview`
        // runs this on the main thread), on interfaces it just handed out.
        let set = unsafe {
            webview
                .controller()
                .CoreWebView2()
                .and_then(|core| core.Settings())
                .and_then(|settings| settings.cast::<ICoreWebView2Settings3>())
                .and_then(|settings| settings.SetAreBrowserAcceleratorKeysEnabled(false))
        };
        if let Err(error) = set {
            tracing::warn!(%error, "WebView2's browser keys stay on in this window");
        }
    });
    if let Err(error) = result {
        tracing::warn!(%error, "WebView2's browser keys stay on: no web view");
    }
}

pub fn open_ui_window(
    app: &AppHandle,
    port: u16,
    token: &str,
    record: &WindowRecord,
) -> tauri::Result<()> {
    // Detachedness is the record's property, routed here so EVERY reopen
    // path — launch restore, a remote reconnect's window reopening, recover —
    // resurrects a torn-off solo window as detached instead of as a plain,
    // raise-eligible workbench that only becomes solo once the SPA notices.
    if record.detached {
        return open_detached_ui_window(app, port, token, record);
    }
    let home_hub = record.alias.is_none() && record.ws.is_none() && record.compute.is_none();
    let appearance = lock(&app.state::<Shell>().appearance).get(record.alias.as_deref());
    let url = daemon_window_url(
        port,
        token,
        &record.id,
        record.ws.as_deref(),
        record.alias.as_deref(),
        if home_hub {
            WindowUrlKind::HomeHub
        } else {
            WindowUrlKind::Workbench
        },
        appearance.as_ref(),
    )?;
    let title = match &record.alias {
        Some(alias) => format!("{alias} — chimaera"),
        None => "chimaera".to_string(),
    };
    let scope = WindowScope::new(record.alias.clone(), record.ws.clone(), record.id.clone());
    open_shell_window(app, url.as_str(), &title, record, scope)
}

/// Open a DETACHED solo window (a pane torn out of another window). Same
/// wiring as `open_ui_window` — the record's id points at the pre-seeded
/// `dt:1` view-state blob; never a home hub (it always carries a workspace) —
/// but the registered scope is flagged detached so focus-existing raises
/// never mistake it for the real workspace window, and the URL carries `dt=1`
/// so the SPA knows it is a solo window BEFORE its blob loads (no mirror
/// fallback, no re-assert window).
pub(super) fn open_detached_ui_window(
    app: &AppHandle,
    port: u16,
    token: &str,
    record: &WindowRecord,
) -> tauri::Result<()> {
    let appearance = lock(&app.state::<Shell>().appearance).get(record.alias.as_deref());
    let url = daemon_window_url(
        port,
        token,
        &record.id,
        record.ws.as_deref(),
        record.alias.as_deref(),
        WindowUrlKind::Detached,
        appearance.as_ref(),
    )?;
    let title = match &record.alias {
        Some(alias) => format!("{alias} — chimaera"),
        None => "chimaera".to_string(),
    };
    let scope =
        WindowScope::new_detached(record.alias.clone(), record.ws.clone(), record.id.clone());
    open_shell_window(app, url.as_str(), &title, record, scope)
}

/// What the window at a daemon URL IS — the three modes are mutually
/// exclusive: the unused Home launcher carries `hub=1` across local↔remote
/// navigation so each origin clears stale route state, and a torn-off solo
/// window carries `dt=1` so the SPA knows it is detached BEFORE its layout
/// blob loads.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum WindowUrlKind {
    Workbench,
    HomeHub,
    Detached,
}

/// One daemon-served window URL.
pub(super) fn daemon_window_url(
    port: u16,
    token: &str,
    stable_id: &str,
    ws: Option<&str>,
    alias: Option<&str>,
    kind: WindowUrlKind,
    appearance: Option<&crate::appearance::AppearanceBootstrap>,
) -> tauri::Result<tauri::Url> {
    let mut hash = format!("token={}", urlencoding::encode(token));
    hash.push_str(&format!("&win={}", urlencoding::encode(stable_id)));
    if let Some(ws) = ws {
        hash.push_str(&format!("&ws={}", urlencoding::encode(ws)));
    }
    if let Some(alias) = alias {
        hash.push_str(&format!("&host={}", urlencoding::encode(alias)));
    }
    // This shell's pane views and frame guard take app origins.
    hash.push_str("&ao=1");
    match kind {
        WindowUrlKind::Workbench => {}
        WindowUrlKind::HomeHub => hash.push_str("&hub=1"),
        WindowUrlKind::Detached => hash.push_str("&dt=1"),
    }
    if let Some(appearance) = appearance {
        hash.push_str("&appearance=");
        hash.push_str(&urlencoding::encode(&appearance.json()));
    }
    format!("http://127.0.0.1:{port}/#{hash}")
        .parse()
        .map_err(tauri::Error::InvalidUrl)
}

/// Open a window on a compute-node daemon (Mode 2). Same shell wiring as
/// `open_ui_window`, but the URL is the ComputeTunnel's own (token + host +
/// job + node already ride its hash; only `win=` is added here) and the
/// tracked scope alias is the composite `"{alias}#job{id}"` so focus-existing
/// never confuses a job window with the login host's. Its askpass identity is
/// recorded separately as the login alias; it is never inferred by parsing
/// that composite key.
pub(super) fn open_compute_window(
    app: &AppHandle,
    url: &str,
    title: &str,
    record: &WindowRecord,
    scope_alias: &str,
) -> tauri::Result<()> {
    // `ao=1`: this shell's pane views and frame guard take app origins.
    let mut url = format!("{url}&win={}&ao=1", urlencoding::encode(&record.id));
    let appearance = lock(&app.state::<Shell>().appearance).get(record.alias.as_deref());
    if let Some(appearance) = appearance {
        url.push_str("&appearance=");
        url.push_str(&urlencoding::encode(&appearance.json()));
    }
    let login_alias = record
        .alias
        .clone()
        .expect("compute windows always carry their login alias");
    let scope = WindowScope::new_compute(
        scope_alias.to_string(),
        login_alias,
        record.ws.clone(),
        record.id.clone(),
    );
    open_shell_window(app, &url, title, record, scope)
}

pub(super) fn open_shell_window(
    app: &AppHandle,
    url: &str,
    title: &str,
    record: &WindowRecord,
    window_scope: WindowScope,
) -> tauri::Result<()> {
    let url: tauri::Url = url.parse().expect("daemon url is always valid");
    let port = url
        .port()
        .expect("daemon URLs always carry an explicit loopback port");
    let label = format!("win-{}", WINDOW_SEQ.fetch_add(1, Ordering::Relaxed));
    authorize_daemon_origin(app, &label, port)?;
    let navigation_app = app.clone();
    let navigation_label = label.clone();
    let page_load_app = app.clone();
    let page_load_label = label.clone();
    let mut builder = WebviewWindowBuilder::new(app, label.clone(), WebviewUrl::External(url))
        .on_navigation(move |url| {
            // The guard sees subframes too: the browser pane's frame on an
            // app origin of this window's daemon is let through (the frame's
            // sandbox keeps it from moving the window itself).
            is_srcdoc_frame(url)
                || daemon_navigation_allowed(&navigation_app, &navigation_label, url)
                || app_navigation_allowed(&navigation_app, &navigation_label, url)
        })
        .on_page_load(move |window, payload| {
            super::native_view::owner_page_load(&page_load_app, &page_load_label, payload.event());
            super::title_bar::page_load(&window, payload.event());
            if !matches!(payload.event(), tauri::webview::PageLoadEvent::Started)
                || !daemon_navigation_allowed(&page_load_app, &page_load_label, payload.url())
            {
                return;
            }
            let Some(shell) = page_load_app.try_state::<Shell>() else {
                return;
            };
            let mut windows = lock(&shell.windows);
            if let Some(scope) = windows.get_mut(&page_load_label) {
                scope.complete_home_navigation();
            }
        })
        .title(title)
        // Tauri's own drag-drop handler intercepts OS file drops and suppresses
        // the webview's DOM drop events. The workbench handles drops itself in
        // the web UI (upload to the session's owning host, then reference the
        // path) — one code path for browser and native shell, correct for local
        // AND tunneled-remote windows by construction (a bare local path means
        // nothing on a remote host). Disabling it hands HTML5 dnd back to the UI.
        .disable_drag_drop_handler()
        .min_inner_size(680.0, 440.0);
    // The workbench already carries its workspace identity in the rail and
    // pane tabs, so a separate title row only repeats context and steals
    // vertical room. On macOS keep the native traffic lights, but let them
    // overlay the webview and keep the dynamic title as OS metadata only.
    // App.svelte provides the custom drag region Overlay requires.
    #[cfg(target_os = "macos")]
    {
        builder = builder
            .title_bar_style(tauri::TitleBarStyle::Overlay)
            .hidden_title(true);
    }
    builder = super::title_bar::style(app, builder, window_scope.appearance_alias());
    let inner_size = match (record.width, record.height) {
        (Some(w), Some(h)) => (w, h),
        _ => (1280.0, 840.0),
    };
    builder = builder.inner_size(inner_size.0, inner_size.1);
    if let (Some(x), Some(y)) = (record.x, record.y) {
        builder = builder.position(x, y);
    }
    // Register the immutable host scope before the webview can execute a
    // command. `build()` starts navigation, so inserting afterward leaves a
    // short startup race where `list_askpass` rejects a legitimate window and
    // the only visible authentication prompt is missed.
    if let Some(shell) = app.try_state::<Shell>() {
        // The scope already carries both the window identity and its separate
        // immutable askpass authorization. Register it before navigation can
        // execute a native command.
        lock(&shell.windows).insert(label.clone(), window_scope);
    }
    let window = match builder.build() {
        Ok(window) => window,
        Err(error) => {
            if let Some(shell) = app.try_state::<Shell>() {
                lock(&shell.allowed_daemon_ports).remove(&label);
                lock(&shell.windows).remove(&label);
            }
            return Err(error);
        }
    };
    // The slides' and documents' print buttons call `print()` in a frame.
    #[cfg(target_os = "macos")]
    super::print_frame::install(&window);
    super::title_bar::install(&window);
    // Where a file dropped on the page lives (`dropped_paths`).
    #[cfg(windows)]
    super::webview_drop::install(&window);
    #[cfg(windows)]
    browser_keys_to_page(&window);
    // The "agents waiting" badge on its taskbar button, now and whenever
    // Explorer recreates the button.
    #[cfg(windows)]
    crate::notify::taskbar::install(&window);
    // Persist the new window so the next launch reopens it. Startup manages
    // Shell before opening any window, so every daemon window registered
    // above has an authoritative scope before its first native command.
    if let Some(shell) = app.try_state::<Shell>() {
        lock(&shell.registry).upsert(record.clone());
    }
    // After the upsert, which would undo the frame this records.
    #[cfg(windows)]
    place_on_screen(app, &window, record, inner_size);
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = window;
    // A new window changes the tray's open-windows list.
    crate::tray::rebuild(app);
    Ok(())
}

/// Put a just-built window where it was, fitted onto one monitor's work
/// area, then maximize it if it was maximized when last seen. Windows puts
/// a window where its frame says even when that is taller than the screen,
/// under the taskbar, or on a monitor that is gone (tao falls back to the
/// system's default position, at the saved size); macOS and the Linux window
/// managers constrain a new window themselves. Fitting first makes the
/// fitted frame the one an un-maximize returns to. Fitted by the visible
/// frame, not the outer one, which carries invisible resize borders past a
/// snapped window's edges.
///
/// In order:
/// - the saved physical position, when tao's reading of the logical one
///   landed elsewhere (it converts at the first scale whose monitor contains
///   the result, so on mixed scales it can pick the wrong monitor) and the
///   frame there would touch a present monitor (`on_a_work_area`); else
///   tao's placement stands and the fit handles it;
/// - `inner_size` (logical) again: the window is created before the app
///   menu is attached, so the menu bar took its height out of the size, and
///   a saved window came back one menu bar shorter at every launch;
/// - the fit, onto the monitor a maximized window was last on when that
///   monitor is still there (`restore_areas`): move to the fitted position,
///   measure again, and size only from that second measure
///   (`settle_after_move`), since a move onto a monitor of another scale
///   rescales the window in between.
///
/// These moves happen on a visible window for now: when a new window is
/// shown is another change's.
///
/// The placed frame and state go to the registry here, not through the
/// Moved/Resized handler: the windows launch restore opens during setup get
/// no window events for these moves (seen live: the record kept the unfitted
/// frame).
#[cfg(windows)]
fn place_on_screen(
    app: &AppHandle,
    window: &tauri::WebviewWindow,
    record: &WindowRecord,
    inner_size: (f64, f64),
) {
    use crate::windows::{fit_to_work_area, on_a_work_area, restore_areas, settle_after_move};
    // Bounded: a pass that finds the frame fitted stops, and the second
    // only re-checks the first.
    const FIT_PASSES: usize = 2;
    let all_areas = work_areas(window);
    let tao_placed = window.outer_position().ok();
    // Whether the window moved since it was last measured: a failed
    // measure after a move must not leave it wherever that move put it.
    let mut unmeasured_move = false;
    if let (Some(x), Some(y), Some(now)) = (record.physical_x, record.physical_y, measure(window)) {
        let at = crate::windows::ScreenRect {
            x: x + (now.visible.x - now.outer.x),
            y: y + (now.visible.y - now.outer.y),
            ..now.visible
        };
        if (now.outer.x, now.outer.y) != (x, y) && on_a_work_area(at, &all_areas) {
            let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
            unmeasured_move = true;
        }
    }
    // After the move: a logical size converts at the monitor it is now on.
    let _ = window.set_size(tauri::LogicalSize::new(inner_size.0, inner_size.1));
    let areas = restore_areas(
        &all_areas,
        record.maximized.then_some(record.maximized_on).flatten(),
    );
    for _ in 0..FIT_PASSES {
        let Some(before) = measure(window) else {
            if unmeasured_move {
                put_somewhere_visible(window, &all_areas, tao_placed);
            }
            break;
        };
        let Some(fit) = fit_to_work_area(before.visible, &areas) else {
            break;
        };
        // Position only: `fit`'s size is in the pixels of the monitor the
        // window is leaving.
        let _ = window.set_position(tauri::PhysicalPosition::new(
            fit.x - (before.visible.x - before.outer.x),
            fit.y - (before.visible.y - before.outer.y),
        ));
        let Some(after) = measure(window) else {
            put_somewhere_visible(window, &all_areas, tao_placed);
            break;
        };
        let Some(settled) = settle_after_move(before.visible, after.visible, &areas) else {
            break;
        };
        // Only the visible frame's size changes: the bars and borders keep
        // theirs, as measured on the monitor the window is now on. Shrink
        // first, in place: the position is already on the area, so that
        // only pulls the frame in, and the move after it stays on the area.
        if (settled.width, settled.height) != (after.visible.width, after.visible.height) {
            let width = after.inner_width + settled.width - after.visible.width;
            let height = after.inner_height + settled.height - after.visible.height;
            let _ = window.set_size(tauri::PhysicalSize::new(
                u32::try_from(width.max(1)).unwrap_or(1),
                u32::try_from(height.max(1)).unwrap_or(1),
            ));
        }
        let _ = window.set_position(tauri::PhysicalPosition::new(
            settled.x - (after.visible.x - after.outer.x),
            settled.y - (after.visible.y - after.outer.y),
        ));
        unmeasured_move = true;
    }
    // Read back before maximizing: these getters queue behind the moves
    // above (off the main thread too), so this is the normal frame placed.
    if let Some(shell) = app.try_state::<Shell>() {
        super::record_frame(
            &shell,
            &record.id,
            &window.as_ref().window(),
            super::Recorded {
                frame: true,
                maximized: record.maximized,
                full_screen: record.fullscreen,
            },
        );
    }
    if record.maximized {
        let _ = window.maximize();
    }
    // Last, so leaving full screen returns to the placed (and maximized)
    // window: tao saves the placement it enters full screen from.
    if record.fullscreen {
        let _ = window.set_fullscreen(true);
    }
}

/// A window that moved and then could not be measured goes where it is
/// certainly seen: the primary monitor's work-area origin, else where tao
/// put it.
#[cfg(windows)]
fn put_somewhere_visible(
    window: &tauri::WebviewWindow,
    areas: &[crate::windows::ScreenRect],
    tao_placed: Option<tauri::PhysicalPosition<i32>>,
) {
    let target = areas
        .first()
        .map(|primary| tauri::PhysicalPosition::new(primary.x, primary.y))
        .or(tao_placed);
    if let Some(target) = target {
        let _ = window.set_position(target);
    }
}

/// Every monitor's work area (the screen minus the taskbar), physical
/// pixels, the primary monitor's first: where a frame on no present monitor
/// goes.
#[cfg(windows)]
fn work_areas(window: &tauri::WebviewWindow) -> Vec<crate::windows::ScreenRect> {
    let area_of = |monitor: &tauri::Monitor| {
        let area = monitor.work_area();
        crate::windows::ScreenRect {
            x: area.position.x,
            y: area.position.y,
            width: i32::try_from(area.size.width).unwrap_or(i32::MAX),
            height: i32::try_from(area.size.height).unwrap_or(i32::MAX),
        }
    };
    let mut areas: Vec<_> = window
        .primary_monitor()
        .ok()
        .flatten()
        .iter()
        .map(area_of)
        .collect();
    for monitor in window.available_monitors().unwrap_or_default() {
        let area = area_of(&monitor);
        if !areas.contains(&area) {
            areas.push(area);
        }
    }
    areas
}

/// A window's frame as it stands, physical pixels.
#[cfg(windows)]
struct Measured {
    outer: crate::windows::ScreenRect,
    visible: crate::windows::ScreenRect,
    inner_width: i32,
    inner_height: i32,
}

#[cfg(windows)]
fn measure(window: &tauri::WebviewWindow) -> Option<Measured> {
    // The getters first: they queue behind any move asked for before, so
    // the drawn frame read after them is the moved one.
    let pos = window.outer_position().ok()?;
    let size = window.outer_size().ok()?;
    let inner = window.inner_size().ok()?;
    let outer = crate::windows::ScreenRect {
        x: pos.x,
        y: pos.y,
        width: i32::try_from(size.width).ok()?,
        height: i32::try_from(size.height).ok()?,
    };
    Some(Measured {
        outer,
        visible: visible_frame(window).unwrap_or(outer),
        inner_width: i32::try_from(inner.width).ok()?,
        inner_height: i32::try_from(inner.height).ok()?,
    })
}

/// The window's frame as drawn (DWM's extended frame bounds), in physical
/// pixels; `None` when DWM cannot say.
#[cfg(windows)]
fn visible_frame(window: &tauri::WebviewWindow) -> Option<crate::windows::ScreenRect> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
    let hwnd = window.hwnd().ok()?.0 as windows_sys::Win32::Foundation::HWND;
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: a RECT-sized out buffer for a RECT attribute of a live window
    // this process owns.
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            (&mut rect as *mut RECT).cast(),
            std::mem::size_of::<RECT>() as u32,
        )
    };
    (hr == 0 && rect.right > rect.left && rect.bottom > rect.top).then_some(
        crate::windows::ScreenRect {
            x: rect.left,
            y: rect.top,
            width: rect.right - rect.left,
            height: rect.bottom - rect.top,
        },
    )
}

/// Watch live tunnels and broadcast confirmed `host-status` up↔down
/// transitions. The probes are concurrent across hosts (one slow cluster
/// cannot delay every other host) and hysteretic (one timeout is suspect, not
/// down). A probe is an authenticated end-to-end HTTP health check on the
/// loopback port, with no extra ssh child: a bare TCP connect keeps reporting
/// "up" after laptop sleep when ssh's local listener survives its dead
/// connection. A confirmed-down tunnel backs off (doubling per miss up to
/// `HEALTH_BACKOFF_CAP_TICKS` ticks) so a dead host does not cost a failed
/// 2 s probe every tick forever; any success, a replacing connect flight, or
/// an external proof restores the every-tick cadence. A `down` edge also
/// files the alias as a wedge suspect for the next connect flight.
pub(super) fn spawn_health_monitor(handle: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tracing::debug!("ssh health monitor started");
        let mut confidence: HashMap<String, HealthConfidence> = HashMap::new();
        let mut ticks = tokio::time::interval(HEALTH_TICK);
        // A round that drains longer than the tick must not be followed by a
        // burst of catch-up ticks: the period is max(tick, slowest probe).
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticks.tick().await;
            // No managed Shell means the app is tearing down — stop the loop.
            let Some(shell) = handle.try_state::<Shell>() else {
                break;
            };
            // Snapshot under the locks, then drop them before probing
            // sockets. Compute tunnels ride the same loop under their
            // composite key ("alias#job{id}") — a job window listens on
            // that key, NEVER on the login alias (listening on the alias
            // made every login-tunnel blip re-home job windows onto the
            // login daemon — found live). Their `token` field stays None on
            // the wire. Every probe is authed with its tunnel's own token:
            // identity, not just liveness, because a stale relay or unrelated
            // loopback server can answer on a recycled port.
            let mut snap: Vec<TunnelEndpoint> = {
                let tunnels = shell.tunnels.lock().await;
                tunnels
                    .iter()
                    .map(|(key, tunnel)| TunnelEndpoint {
                        key: key.clone(),
                        port: tunnel.local_port,
                        token: tunnel.manifest.token.clone(),
                        is_compute: false,
                        node: tunnel.route.node().map(str::to_string),
                    })
                    .collect()
            };
            {
                let compute = shell.compute_tunnels.lock().await;
                snap.extend(compute.iter().map(|(key, tunnel)| TunnelEndpoint {
                    key: key.clone(),
                    port: tunnel.local_port,
                    token: tunnel.token.clone(),
                    is_compute: true,
                    node: None,
                }));
            }
            tracing::trace!(tunnels = snap.len(), "ssh health monitor snapshot");
            // Keys gone from the maps were disconnected by the user; forget
            // them without emitting a spurious `down`.
            let current_keys: HashSet<String> =
                snap.iter().map(|endpoint| endpoint.key.clone()).collect();
            confidence.retain(|key, _| current_keys.contains(key));
            let unhealthy = {
                let mut unhealthy = lock(&shell.unhealthy_tunnels);
                unhealthy.retain(|key| current_keys.contains(key));
                unhealthy.clone()
            };
            // A successful connect flight clears `unhealthy_tunnels` after
            // its own authenticated proof. Reset this monitor's old down
            // edge too, including when the healed tunnel reused the same
            // port/token; otherwise a second outage could never emit down.
            for (key, health) in &mut confidence {
                if health.down() && !unhealthy.contains(key) {
                    health.reset_after_external_proof();
                }
            }

            // Every host gets the same observation time regardless of how
            // many other hosts are saved or how slowly one of them answers.
            // A confirmed-down tunnel is probed on its backed-off cadence
            // only; everything that IS due still runs concurrently.
            let mut probes = tokio::task::JoinSet::new();
            for endpoint in snap {
                if !confidence
                    .entry(endpoint.key.clone())
                    .or_default()
                    .take_probe_slot()
                {
                    continue;
                }
                probes.spawn(async move {
                    let up =
                        chimaera_remote::http_alive_authed(endpoint.port, &endpoint.token).await;
                    (endpoint, up)
                });
            }
            while let Some(result) = probes.join_next().await {
                let Ok((endpoint, up)) = result else {
                    continue;
                };
                // A connect flight may have replaced this endpoint while its
                // probe was in flight. Never let an old port/token mark the
                // new tunnel down (or recovered).
                if !endpoint_is_current(&shell, &endpoint).await {
                    confidence.remove(&endpoint.key);
                    continue;
                }
                let cap = if endpoint.is_compute {
                    HEALTH_BACKOFF_CAP_COMPUTE_TICKS
                } else {
                    HEALTH_BACKOFF_CAP_TICKS
                };
                let transition = confidence
                    .entry(endpoint.key.clone())
                    .or_default()
                    .sample(up, cap);
                tracing::trace!(
                    alias = %endpoint.key,
                    port = endpoint.port,
                    up,
                    ?transition,
                    "ssh health sample"
                );
                let Some(recovered) = transition else {
                    continue;
                };
                if recovered {
                    lock(&shell.unhealthy_tunnels).remove(&endpoint.key);
                    // A probe answered through this master: no wedge there.
                    lock(&shell.wedge_suspects).remove(&endpoint.key);
                } else {
                    lock(&shell.unhealthy_tunnels).insert(endpoint.key.clone());
                    // The verdict the next connect flight's wedge check keys
                    // on; outlives the tunnel (see `Shell::wedge_suspects`).
                    // Compute keys ride the login alias's master, so only
                    // the alias itself is a suspect.
                    if !endpoint.is_compute {
                        lock(&shell.wedge_suspects).insert(endpoint.key.clone());
                    }
                }
                emit_host_status(
                    &handle,
                    HostStatus {
                        alias: endpoint.key,
                        status: if recovered { "connected" } else { "down" },
                        local_port: Some(endpoint.port),
                        token: (recovered && !endpoint.is_compute).then_some(endpoint.token),
                        error: None,
                        reason: (!recovered).then(|| {
                            "Several authenticated health checks failed. Already-loaded views \
                             stay visible while remote actions reconnect."
                                .to_string()
                        }),
                        build: None,
                        node: endpoint.node.filter(|_| recovered),
                    },
                );
            }
        }
    });
}

async fn endpoint_is_current(shell: &Shell, endpoint: &TunnelEndpoint) -> bool {
    if endpoint.is_compute {
        let tunnels = shell.compute_tunnels.lock().await;
        tunnels.get(&endpoint.key).is_some_and(|tunnel| {
            tunnel.local_port == endpoint.port && tunnel.token == endpoint.token
        })
    } else {
        let tunnels = shell.tunnels.lock().await;
        tunnels.get(&endpoint.key).is_some_and(|tunnel| {
            tunnel.local_port == endpoint.port && tunnel.manifest.token == endpoint.token
        })
    }
}

/// Reopen the persisted window set: local-daemon windows immediately;
/// remote windows as their host tunnels come up (one connect per alias, in
/// the background — an unreachable host must not hold up launch). A local
/// home window is registered before those connects start whenever no restored
/// home can receive their startup askpass prompts.
pub(super) fn restore_windows(
    handle: &AppHandle,
    port: u16,
    token: &str,
    reconnect: Vec<String>,
) -> tauri::Result<()> {
    let records = {
        let shell = handle.state::<Shell>();
        let records = lock(&shell.registry).list();
        records
    };
    let (records, duplicate_home_ids) = dedupe_local_homes(records);
    if !duplicate_home_ids.is_empty() {
        let shell = handle.state::<Shell>();
        let mut registry = lock(&shell.registry);
        for id in duplicate_home_ids {
            registry.remove(&id);
        }
    }
    let mut opened = false;
    let mut home_opened = false;
    let mut remote_aliases = Vec::new();
    for record in &records {
        // A compute window was a view onto a walltime-bounded job tunnel that
        // did not survive the restart — walltime death is honest, and the
        // home-screen card is the reconnect path. Purge the record so
        // windows.json doesn't accumulate dead jobs across quits.
        if record.compute.is_some() {
            let shell = handle.state::<Shell>();
            lock(&shell.registry).remove(&record.id);
            continue;
        }
        match &record.alias {
            None => match open_ui_window(handle, port, token, record) {
                Ok(()) => {
                    opened = true;
                    home_opened |= record.ws.is_none();
                }
                Err(e) => tracing::warn!("could not reopen window {}: {e}", record.id),
            },
            Some(alias) => {
                if !remote_aliases.contains(alias) {
                    remote_aliases.push(alias.clone());
                }
            }
        }
    }

    // Register the safe cross-host askpass surface before spawning any ssh.
    // A local workspace is already visible, but deliberately cannot observe
    // another host's prompt; treating it as the startup fallback strands a
    // password/2FA connect until the 180-second askpass timeout.
    if needs_startup_home(
        opened,
        home_opened,
        !remote_aliases.is_empty() || !reconnect.is_empty(),
    ) {
        open_ui_window(handle, port, token, &WindowRecord::new(None, None))?;
        tracing::info!("startup home window open on 127.0.0.1:{port}");
    }

    if remote_aliases.is_empty() && reconnect.is_empty() {
        return Ok(());
    }
    let handle = handle.clone();
    tauri::async_runtime::spawn(async move {
        // A host the user forgot must not come back: a connect would dial it
        // and re-add it to hosts.json. An unreadable hosts.json forgets
        // nothing (the records wait for the next launch).
        let known = with_hosts(|hosts| {
            Ok(hosts
                .list()
                .into_iter()
                .map(|entry| entry.alias)
                .collect::<HashSet<String>>())
        })
        .await
        .map_err(|e| tracing::warn!("could not read hosts.json to restore windows: {e}"))
        .ok();
        // An intent alone cannot authorize dialing an unknown or forgotten host.
        if let Some(saved) = &known {
            for alias in reconnect {
                if saved.contains(&alias) && !remote_aliases.contains(&alias) {
                    remote_aliases.push(alias);
                }
            }
        }
        let (restore, forgotten) = restorable_aliases(remote_aliases, known.as_ref());
        for alias in forgotten {
            tracing::info!("not restoring windows of {alias}: it is no longer a saved host");
            forget_host_windows(&handle, &alias);
        }
        for alias in restore {
            let handle = handle.clone();
            tauri::async_runtime::spawn(async move {
                // Window reopening rides the connect itself (`reopen_windows`
                // in `run_flight`), and the records survive failure: the
                // windows come back with the first connect that lands — a
                // home-screen click, a window's reconnect, or the next launch.
                if let Err(e) = do_connect(&handle, alias.clone(), false).await {
                    tracing::warn!("could not reconnect {alias} to restore windows: {e}");
                }
            });
        }
    });
    Ok(())
}

/// Split the hosts a restore would connect into (still saved, forgotten).
/// `known` None = hosts.json could not be read: restore them all.
fn restorable_aliases(
    aliases: Vec<String>,
    known: Option<&HashSet<String>>,
) -> (Vec<String>, Vec<String>) {
    aliases
        .into_iter()
        .partition(|alias| known.is_none_or(|known| known.contains(alias)))
}

/// Drop every persisted window record of `alias` (its job windows included):
/// the user removed the host, so neither a launch nor a later connect may
/// reopen them.
pub(super) fn forget_host_windows(app: &AppHandle, alias: &str) {
    let Some(shell) = app.try_state::<Shell>() else {
        return;
    };
    let mut registry = lock(&shell.registry);
    let ids: Vec<String> = registry
        .list()
        .into_iter()
        .filter(|record| record.alias.as_deref() == Some(alias))
        .map(|record| record.id)
        .collect();
    for id in ids {
        registry.remove(&id);
    }
}

/// Older builds allowed File → New Window to persist several local Home
/// records. Keep the oldest stable identity and retire the rest before
/// restoring, while leaving remote host pages and workspace windows alone.
fn dedupe_local_homes(records: Vec<WindowRecord>) -> (Vec<WindowRecord>, Vec<String>) {
    let mut saw_home = false;
    let mut kept = Vec::with_capacity(records.len());
    let mut duplicates = Vec::new();
    for record in records {
        let local_home = record.compute.is_none() && record.alias.is_none() && record.ws.is_none();
        if local_home && std::mem::replace(&mut saw_home, true) {
            duplicates.push(record.id);
        } else {
            kept.push(record);
        }
    }
    (kept, duplicates)
}

fn needs_startup_home(opened: bool, home_opened: bool, has_remote: bool) -> bool {
    !opened || (has_remote && !home_opened)
}

#[cfg(test)]
mod tests {
    use super::{
        dedupe_local_homes, needs_startup_home, restorable_aliases, HealthConfidence,
        HEALTH_BACKOFF_CAP_COMPUTE_TICKS, HEALTH_BACKOFF_CAP_TICKS, HEALTH_FAILURES_BEFORE_DOWN,
    };
    use crate::windows::WindowRecord;

    #[test]
    fn backoff_interval_is_a_pure_function_of_the_miss_count() {
        let mut health = HealthConfidence::default();
        let mut intervals = Vec::new();
        for _ in 0..9 {
            health.consecutive_failures += 1;
            intervals.push(health.interval_ticks(HEALTH_BACKOFF_CAP_TICKS));
        }
        assert_eq!(intervals, vec![1, 1, 1, 2, 4, 8, 10, 10, 10]);
        health.consecutive_failures = u8::MAX;
        assert_eq!(
            health.interval_ticks(HEALTH_BACKOFF_CAP_TICKS),
            HEALTH_BACKOFF_CAP_TICKS,
            "a saturated count never overflows the shift"
        );
        assert_eq!(health.interval_ticks(HEALTH_BACKOFF_CAP_COMPUTE_TICKS), 2);
        assert_eq!(
            health.interval_ticks(0),
            1,
            "a zero cap can never stall the cadence"
        );
    }

    #[test]
    fn compute_keys_back_off_no_further_than_two_ticks() {
        let mut health = HealthConfidence::default();
        for _ in 0..HEALTH_FAILURES_BEFORE_DOWN + 4 {
            health.sample(false, HEALTH_BACKOFF_CAP_COMPUTE_TICKS);
        }
        assert_eq!(ticks_skipped(&mut health) + 1, 2);
    }

    /// Ticks the monitor skips before this tunnel is probed again
    /// (`take_probe_slot` is called once per tick).
    fn ticks_skipped(health: &mut HealthConfidence) -> u32 {
        let mut skipped = 0;
        while !health.take_probe_slot() {
            skipped += 1;
            assert!(
                skipped <= HEALTH_BACKOFF_CAP_TICKS,
                "backoff must stay capped"
            );
        }
        skipped
    }

    #[test]
    fn suspect_tunnels_are_probed_every_tick_until_confirmed_down() {
        let mut health = HealthConfidence::default();
        for _ in 0..HEALTH_FAILURES_BEFORE_DOWN - 1 {
            assert!(health.take_probe_slot());
            assert_eq!(health.sample(false, HEALTH_BACKOFF_CAP_TICKS), None);
            assert_eq!(ticks_skipped(&mut health), 0, "suspicion never backs off");
        }
    }

    #[test]
    fn down_tunnel_backs_off_and_any_success_restores_every_tick() {
        let mut health = HealthConfidence::default();
        for _ in 0..HEALTH_FAILURES_BEFORE_DOWN {
            assert!(health.take_probe_slot());
            health.sample(false, HEALTH_BACKOFF_CAP_TICKS);
        }
        // The confirming miss keeps the every-tick cadence; each further miss
        // doubles the gap (in ticks) up to the cap.
        assert_eq!(ticks_skipped(&mut health), 0);
        let mut gaps = Vec::new();
        for _ in 0..6 {
            assert_eq!(
                health.sample(false, HEALTH_BACKOFF_CAP_TICKS),
                None,
                "down is one transition"
            );
            gaps.push(ticks_skipped(&mut health) + 1);
        }
        assert_eq!(gaps, vec![2, 4, 8, 10, 10, 10]);
        assert_eq!(health.sample(true, HEALTH_BACKOFF_CAP_TICKS), Some(true));
        assert!(health.take_probe_slot());
        assert_eq!(health.sample(false, HEALTH_BACKOFF_CAP_TICKS), None);
        assert!(
            health.take_probe_slot(),
            "one miss after recovery is suspicion, not backoff"
        );
    }

    #[test]
    fn external_proof_restores_every_tick_cadence() {
        let mut health = HealthConfidence::default();
        for _ in 0..HEALTH_FAILURES_BEFORE_DOWN + 3 {
            health.sample(false, HEALTH_BACKOFF_CAP_TICKS);
            ticks_skipped(&mut health);
        }
        assert_eq!(health.sample(false, HEALTH_BACKOFF_CAP_TICKS), None);
        assert!(
            !health.take_probe_slot(),
            "deep in backoff: the next tick skips"
        );
        health.reset_after_external_proof();
        assert!(health.take_probe_slot());
    }

    #[test]
    fn startup_home_precedes_remote_auth_when_no_home_was_restored() {
        assert!(needs_startup_home(false, false, false));
        assert!(!needs_startup_home(true, false, false));
        assert!(needs_startup_home(true, false, true));
        assert!(!needs_startup_home(true, true, true));
    }

    #[test]
    fn one_health_miss_never_drops_a_tunnel() {
        let mut health = HealthConfidence::default();
        for _ in 0..HEALTH_FAILURES_BEFORE_DOWN - 1 {
            assert_eq!(health.sample(false, HEALTH_BACKOFF_CAP_TICKS), None);
        }
        assert_eq!(
            health.sample(true, HEALTH_BACKOFF_CAP_TICKS),
            None,
            "a success clears suspicion"
        );
        assert_eq!(
            health.sample(false, HEALTH_BACKOFF_CAP_TICKS),
            None,
            "the failure count must reset"
        );
    }

    #[test]
    fn health_requires_consecutive_failures_and_emits_each_edge_once() {
        let mut health = HealthConfidence::default();
        for _ in 1..HEALTH_FAILURES_BEFORE_DOWN {
            assert_eq!(health.sample(false, HEALTH_BACKOFF_CAP_TICKS), None);
        }
        assert_eq!(health.sample(false, HEALTH_BACKOFF_CAP_TICKS), Some(false));
        assert_eq!(
            health.sample(false, HEALTH_BACKOFF_CAP_TICKS),
            None,
            "down is one transition"
        );
        assert_eq!(health.sample(true, HEALTH_BACKOFF_CAP_TICKS), Some(true));
        assert_eq!(
            health.sample(true, HEALTH_BACKOFF_CAP_TICKS),
            None,
            "recovery is one transition"
        );
    }

    #[test]
    fn proven_reconnect_arms_a_second_down_edge() {
        let mut health = HealthConfidence::default();
        for expected in [None, None, Some(false)] {
            assert_eq!(health.sample(false, HEALTH_BACKOFF_CAP_TICKS), expected);
        }
        health.reset_after_external_proof();
        for expected in [None, None, Some(false)] {
            assert_eq!(health.sample(false, HEALTH_BACKOFF_CAP_TICKS), expected);
        }
    }

    #[test]
    fn restore_skips_hosts_the_user_removed_unless_hosts_json_is_unreadable() {
        let aliases = vec!["kept".to_string(), "removed".to_string()];
        let known = std::collections::HashSet::from(["kept".to_string()]);
        assert_eq!(
            restorable_aliases(aliases.clone(), Some(&known)),
            (vec!["kept".to_string()], vec!["removed".to_string()])
        );
        assert_eq!(restorable_aliases(aliases.clone(), None), (aliases, vec![]));
    }

    #[test]
    fn restore_keeps_one_local_home_without_collapsing_host_pages() {
        let first = WindowRecord::new(None, None);
        let duplicate = WindowRecord::new(None, None);
        let remote = WindowRecord::new(Some("cluster".into()), None);
        let workspace = WindowRecord::new(None, Some("ws-1".into()));
        let first_id = first.id.clone();
        let duplicate_id = duplicate.id.clone();
        let remote_id = remote.id.clone();

        let (kept, duplicates) = dedupe_local_homes(vec![first, remote, duplicate, workspace]);

        assert_eq!(duplicates, vec![duplicate_id]);
        assert!(kept.iter().any(|record| record.id == first_id));
        assert!(kept.iter().any(|record| record.id == remote_id));
        assert_eq!(kept.len(), 3);
    }
}
