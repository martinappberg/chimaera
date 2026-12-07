//! Windows pane views: a WebView2 controller the shell creates itself, in a
//! child window of its owner's top-level window, laid over the pane's rect.
//!
//! Not a Tauri child web view, for the reason `mac.rs` gives: a window stops
//! being a "webview window" to Tauri once it holds a second Tauri web view,
//! and every `deliver_to`, prompt and window lookup would miss it. A plain
//! child window with a controller of the shell's own is invisible to Tauri.
//! The controller comes from the owner's own WebView2 environment (one
//! browser process and profile per app, as wry made it), and Chromium gives
//! its page a renderer process of its own.
//!
//! Hosting. Each view is two windows: a clip box (`ChimaeraPaneView`, a
//! child of the owner's top-level window, above wry's own container) and,
//! inside it, the controller's window at the pane's rect. The box is the
//! part of the rect still on screen (`super::clip_box`), so an embed card
//! half scrolled out of its transcript is cropped while its page keeps its
//! place. Rects arrive in CSS px of the owner's page and become physical px
//! through the owner controller's own scale (rasterization scale × zoom), so
//! a monitor change is followed (`WM_DPICHANGED` lays every view of that
//! window out again) and a window move is passed on
//! (`NotifyParentWindowPositionChanged`).
//!
//! The bridge. WebView2 has no content worlds of its own, but its DevTools
//! protocol does: the bridge (`chimaera_core::PANE_BRIDGE_JS`) is a
//! `Page.addScriptToEvaluateOnNewDocument` script in the isolated world
//! `chimaera`, and its way back is a `Runtime.addBinding` function exposed
//! only to contexts of that name. The page's own scripts share the DOM with
//! it and nothing else: they can't see the binding, the bridge's listeners
//! or its `__chimaeraPaneView` object, so they can't forge a chord, a link,
//! a selection or a page send. The shell calls `region`/`chip` with
//! `Runtime.evaluate` in that world, an agent's evals run in a second world
//! (`chimaera-agent`) that holds nothing of the shell's, and nothing here
//! uses `chrome.webview` (the page's world has it; no handler listens).
//!
//! Policy. `NavigationStarting` runs `super::main_frame_policy` for the main
//! frame, `FrameNavigationStarting` the agent's subframe rule, and
//! `NewWindowRequested` never makes a window. A renderer that exits is
//! reloaded, twice a minute at most, then left down with a `crashed` event.
//!
//! Focus. A click gives the view the keyboard, as any child window. The
//! shell hands it back to the owner's page when the focused view hides or
//! closes (a dialog or the palette over it): the page can't take it itself.
//!
//! Every WebView2 and window call is on the main thread: views live in a
//! main-thread registry, reached through `run_on_main_thread`, and the async
//! commands wait on a oneshot for a completion handler's answer. A window
//! procedure can run inside any of those calls, so the registry is never
//! borrowed across one (`with_pane`, `with_pane_mut` hand out copies).
//!
//! Agent driving (`native_view_drive`, `agent.rs`) is DevTools input on the
//! view's own page: trusted to the page, no real pointer or keyboard, no
//! focus taken from the user. The take-over ledger and the quiet window are
//! `mac.rs`'s.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

mod agent;
pub(super) use agent::drive as agent_drive;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Manager, Webview};
use tokio::sync::oneshot;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2, ICoreWebView2Controller, ICoreWebView2Controller3, ICoreWebView2Controller4,
    ICoreWebView2Environment, ICoreWebView2NavigationStartingEventArgs,
    ICoreWebView2PermissionRequestedEventArgs3, ICoreWebView2Settings3, ICoreWebView2Settings4,
    ICoreWebView2Settings5, ICoreWebView2Settings6, ICoreWebView2_10, ICoreWebView2_18,
    ICoreWebView2_4, ICoreWebView2_5, COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC,
    COREWEBVIEW2_PERMISSION_KIND, COREWEBVIEW2_PERMISSION_STATE_DENY,
    COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
};
use webview2_com::{
    take_pwstr, BasicAuthenticationRequestedEventHandler,
    CallDevToolsProtocolMethodCompletedHandler, ClientCertificateRequestedEventHandler,
    CreateCoreWebView2ControllerCompletedHandler, DevToolsProtocolEventReceivedEventHandler,
    DownloadStartingEventHandler, FocusChangedEventHandler, LaunchingExternalUriSchemeEventHandler,
    NavigationStartingEventHandler, NewWindowRequestedEventHandler,
    PermissionRequestedEventHandler, ProcessFailedEventHandler,
};
use windows::core::{w, Interface, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::MapWindowPoints;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetParent, GetWindow, RegisterClassExW,
    SetWindowPos, ShowWindow, GW_CHILD, HWND_TOP, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE,
    WINDOW_EX_STYLE, WM_DPICHANGED, WM_ERASEBKGND, WM_MOVE, WM_MOVING, WM_NCDESTROY, WM_SETFOCUS,
    WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS,
};

use super::drive::{Injections, InputKind};
use super::{NavAction, Policy, ShowAs, ViewRect};

/// The isolated world the bridge lives in (with its binding).
const WORLD: &str = "chimaera";
/// The agent's own isolated world for evals: nothing of the shell's in it
/// (no binding, no bridge object), so an agent's script can't speak as the
/// bridge.
const AGENT_WORLD: &str = "chimaera-agent";
/// The binding the bridge posts through, in `WORLD` only.
const BINDING: &str = "__chimaeraPanePost";
/// The name the bridge looks its handler up by (`webkit.messageHandlers`,
/// a plain object the injected preamble makes in the bridge's own world).
const HANDLER: &str = "chimaeraPaneView";
/// A message larger than this is dropped.
const MESSAGE_MAX: usize = 256 * 1024;

static APP: OnceLock<AppHandle> = OnceLock::new();

/// A view whose renderer dies this many times within `CRASH_WINDOW` is left
/// down (and the page told) instead of reloaded again.
const CRASH_LIMIT: usize = 2;
const CRASH_WINDOW: Duration = Duration::from_secs(60);

/// Where a script call runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Realm {
    /// The bridge's world: only the shell's own fixed scripts, never an
    /// agent's.
    Bridge,
    /// The agent's world (`AGENT_WORLD`).
    Agent,
    Page,
}

/// A view's controller and page, once WebView2 has made them.
#[derive(Clone)]
struct Live {
    controller: ICoreWebView2Controller,
    webview: ICoreWebView2,
}

/// One view, its windows, and what the bridge and WebView2 told the shell
/// about it.
struct Pane {
    /// The owner's top-level window (the clip box's parent).
    window: HWND,
    /// The owner's own controller: its scale, and where focus goes back.
    owner: ICoreWebView2Controller,
    /// The clip box.
    host: HWND,
    /// `None` until the controller exists (it is made asynchronously).
    live: Option<Live>,
    /// The pane's rect and its scroller's visible part, CSS px of the owner.
    rect: ViewRect,
    clip: Option<ViewRect>,
    shown: bool,
    /// The wheel over it goes to the owner page (an embed card nobody has
    /// clicked into yet).
    passive: bool,
    /// What to load once the controller exists.
    pending: Option<tauri::Url>,
    /// The keyboard is in this view.
    focused: bool,
    /// The last link the user clicked (trusted, reported by the bridge).
    link: Option<(String, Instant)>,
    /// When its renderer died, newest last, within `CRASH_WINDOW`.
    crashes: Vec<Instant>,
    /// An agent's own view: every focus/link/chord/selection report is the
    /// agent's.
    agent: bool,
    /// The page-world recorder is wanted for its loads.
    instrumented: bool,
    /// The recorder's script id, once installed.
    recorder: Option<String>,
    /// Draw the agent cursor for injected pointer input, in this style.
    cursor: Option<agent::CursorStyle>,
    /// Injected input waiting for the bridge's report (take-over).
    injections: Injections,
    /// Reports that an injected action causes are dropped until then.
    quiet_until: Option<Instant>,
    /// The page behaves as focused for injected input (set once).
    focus_emulated: bool,
    /// The main frame's DevTools id, once asked.
    frame: Option<String>,
    /// An agent drove it (not its own view, which always draws): it keeps
    /// drawing while its pane is hidden until then, `AWAKE_FOR` after the
    /// agent's last action. WebView2 answers neither input nor a capture
    /// for a view that does not draw, and a press delivered late (once it
    /// shows again) would read as the user's.
    awake_until: Option<Instant>,
    /// A `rest` is on its way (one timer per view, not one per action).
    resting: bool,
    /// Captures of it under way while it sleeps (hidden, not awake): it
    /// draws until the last one ends.
    capturing: u32,
}

impl Pane {
    fn agent_active(&self, now: Instant) -> bool {
        self.agent || self.quiet_until.is_some_and(|t| now < t)
    }

    /// An agent's own view, or one an agent drove a moment ago.
    fn awake(&self, now: Instant) -> bool {
        self.agent || self.awake_until.is_some_and(|t| now < t)
    }
}

/// How long a pane an agent drove keeps drawing while hidden after the
/// agent's last action. An agent's actions come seconds apart; a pane it
/// has left alone goes back to costing nothing.
const AWAKE_FOR: Duration = Duration::from_secs(30);

thread_local! {
    /// Main thread only: child label → its view.
    static PANES: RefCell<HashMap<String, Pane>> = RefCell::new(HashMap::new());
    /// The clip box's window class is registered.
    static CLASS: Cell<bool> = const { Cell::new(false) };
}

fn with_pane<T>(label: &str, f: impl FnOnce(&Pane) -> T) -> Option<T> {
    PANES.with(|panes| panes.try_borrow().ok()?.get(label).map(f))
}

/// Keep `f` free of window and WebView2 calls: a window procedure they run
/// would find the registry borrowed.
fn with_pane_mut<T>(label: &str, f: impl FnOnce(&mut Pane) -> T) -> Option<T> {
    PANES.with(|panes| panes.try_borrow_mut().ok()?.get_mut(label).map(f))
}

fn live(label: &str) -> Option<Live> {
    with_pane(label, |pane| pane.live.clone()).flatten()
}

// --- geometry -----------------------------------------------------------------------

/// A CSS px edge in physical px.
fn px(v: f64, scale: f64) -> i32 {
    (v * scale).round() as i32
}

/// `rect` in physical px of a parent whose own page starts at `origin`.
/// Edges are rounded one by one, so neighbours stay flush at any scale.
fn px_rect(rect: ViewRect, scale: f64, origin: (i32, i32)) -> RECT {
    let (x, y, w, h) = rect.parts();
    RECT {
        left: origin.0 + px(x, scale),
        top: origin.1 + px(y, scale),
        right: origin.0 + px(x + w, scale),
        bottom: origin.1 + px(y + h, scale),
    }
}

/// `shown` without the part in the page's title row, the top `row` CSS px:
/// the row draws the tabs and the window buttons, and a view is a window
/// above the page that would hide them (the caption buttons' window draws
/// nothing of its own). Whatever rect the page asks for.
fn below_row(shown: ViewRect, row: f64) -> Option<ViewRect> {
    let (x, y, width, height) = shown.parts();
    super::clip_box(
        shown,
        Some(ViewRect {
            x,
            y: row,
            width,
            height: (y + height - row).max(0.0),
        }),
    )
}

/// The clip box in its parent, and the page inside the box: `rect` cut to
/// `clip` and to below the title row (`row` CSS px; 0 while the page's bar
/// is hidden), the page at `rect`'s own place. `None` when nothing is
/// visible.
fn layout(
    rect: ViewRect,
    clip: Option<ViewRect>,
    row: f64,
    scale: f64,
    origin: (i32, i32),
) -> Option<(RECT, RECT)> {
    let shown = below_row(super::clip_box(rect, clip)?, row)?;
    let outer = px_rect(shown, scale, origin);
    let page = px_rect(rect, scale, origin);
    if outer.right - outer.left < 1 || outer.bottom - outer.top < 1 {
        return None;
    }
    let inner = RECT {
        left: page.left - outer.left,
        top: page.top - outer.top,
        right: (page.right - outer.left).max(page.left - outer.left + 1),
        bottom: (page.bottom - outer.top).max(page.top - outer.top + 1),
    };
    Some((outer, inner))
}

/// CSS px → physical px in the owner's page, and where that page starts in
/// its top-level window's client area.
fn owner_metrics(owner: &ICoreWebView2Controller, window: HWND) -> (f64, (i32, i32)) {
    // SAFETY: a live controller and window on the main thread; every out
    // parameter is a local.
    unsafe {
        let mut zoom = 1.0f64;
        let _ = owner.ZoomFactor(&mut zoom);
        let mut raster = 0.0f64;
        if let Ok(c3) = owner.cast::<ICoreWebView2Controller3>() {
            let _ = c3.RasterizationScale(&mut raster);
        }
        if !(raster.is_finite() && raster > 0.0) {
            raster = f64::from(GetDpiForWindow(window).max(96)) / 96.0;
        }
        if !(zoom.is_finite() && zoom > 0.0) {
            zoom = 1.0;
        }
        let mut bounds = RECT::default();
        let _ = owner.Bounds(&mut bounds);
        let mut at = [POINT {
            x: bounds.left,
            y: bounds.top,
        }];
        let mut container = HWND::default();
        if owner.ParentWindow(&mut container).is_ok() && !container.is_invalid() {
            MapWindowPoints(Some(container), Some(window), &mut at);
        }
        (raster * zoom, (at[0].x, at[0].y))
    }
}

/// What `apply` needs of a pane, copied out of the registry.
struct Placed {
    window: HWND,
    owner: ICoreWebView2Controller,
    host: HWND,
    live: Option<Live>,
    rect: ViewRect,
    clip: Option<ViewRect>,
    shown: bool,
    focused: bool,
    /// Keeps drawing while hidden: an agent's, or being captured.
    draws: bool,
}

fn placed(label: &str) -> Option<Placed> {
    with_pane(label, |pane| Placed {
        window: pane.window,
        owner: pane.owner.clone(),
        host: pane.host,
        live: pane.live.clone(),
        rect: pane.rect,
        clip: pane.clip,
        shown: pane.shown,
        focused: pane.focused,
        draws: pane.awake(Instant::now()) || pane.capturing > 0,
    })
}

/// Put view `label`'s windows where its pane says, or hide them.
fn apply(label: &str) {
    let Some(p) = placed(label) else { return };
    let caption = crate::shell::title_bar::caption_window(p.window.0 as isize);
    let boxes = if p.shown {
        let (scale, origin) = owner_metrics(&p.owner, p.window);
        // The row while the page's bar shows; a page with no caption window
        // (it failed) still draws its row.
        let row = match caption {
            Some((_, false)) => 0.0,
            _ => crate::shell::title_bar::TITLE_BAR_HEIGHT,
        };
        layout(p.rect, p.clip, row, scale, origin)
    } else {
        None
    };
    // SAFETY: live windows and controllers on the main thread; no registry
    // borrow is held (these calls run window procedures).
    unsafe {
        match boxes {
            Some((outer, inner)) => {
                if let Some(live) = &p.live {
                    let _ = live.controller.SetBounds(inner);
                    let _ = live.controller.SetIsVisible(true);
                }
                // Just below the caption buttons' window, the one sibling a
                // view must stay under (its corner's input is the buttons'),
                // above wry's container like any view; it re-raises itself
                // when the window resizes.
                let above = caption.map_or(HWND_TOP, |(sink, _)| HWND(sink as _));
                let _ = SetWindowPos(
                    p.host,
                    Some(above),
                    outer.left,
                    outer.top,
                    outer.right - outer.left,
                    outer.bottom - outer.top,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
            None => {
                let _ = ShowWindow(p.host, SW_HIDE);
                // A hidden pane stops drawing, as a background tab does,
                // unless an agent is driving it or a capture is under way.
                if let Some(live) = p.live.as_ref().filter(|_| !p.draws) {
                    let _ = live.controller.SetIsVisible(false);
                }
                if p.focused {
                    // The keyboard was in the view that just went: back to
                    // the owner's page (a dialog or the palette over it).
                    let _ = p
                        .owner
                        .MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
                }
            }
        }
    }
}

/// Lay every view in top-level window `window` out again. Main thread.
pub(super) fn relayout(window: isize) {
    for label in labels_in(HWND(window as _)) {
        let _ = catch_unwind(AssertUnwindSafe(|| apply(&label)));
    }
}

/// The labels of the views in top-level window `window`.
fn labels_in(window: HWND) -> Vec<String> {
    PANES.with(|panes| {
        panes
            .try_borrow()
            .map(|panes| {
                panes
                    .iter()
                    .filter(|(_, pane)| pane.window == window)
                    .map(|(label, _)| label.clone())
                    .collect()
            })
            .unwrap_or_default()
    })
}

// --- windows ------------------------------------------------------------------------

const SUBCLASS_ID: usize = 0x4348_4e56; // "CHNV"
/// After a DPI change, the views are placed a second time this much later.
const DPI_SETTLE: Duration = Duration::from_millis(300);

/// The clip box's window procedure: no background of its own (the page
/// paints all of it), and a focus it is given goes to the page inside.
unsafe extern "system" fn host_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_SETFOCUS => {
            if let Ok(child) = GetWindow(hwnd, GW_CHILD) {
                let _ = SetFocus(Some(child));
            }
        }
        WM_NCDESTROY => {
            // Gone (with its window, or in `close`): its view must not
            // destroy the handle again, which may be another window's by
            // then.
            let _ = catch_unwind(|| {
                PANES.with(|panes| {
                    if let Ok(mut panes) = panes.try_borrow_mut() {
                        for pane in panes.values_mut().filter(|pane| pane.host == hwnd) {
                            pane.host = HWND::default();
                        }
                    }
                });
            });
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// The owner's top-level window, watched for what its views must follow.
unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    match msg {
        WM_MOVE | WM_MOVING => {
            // A view's popups (a select's list, the IME) are placed from
            // where WebView2 last heard its window was.
            let _ = catch_unwind(|| {
                for label in labels_in(hwnd) {
                    if let Some(live) = live(&label) {
                        let _ = live.controller.NotifyParentWindowPositionChanged();
                    }
                }
            });
        }
        WM_DPICHANGED => {
            // The page's rects are CSS px and do not change with the scale,
            // so it sends nothing: place the views again. Not here: the
            // window takes its new size and scale in `DefSubclassProc`
            // below. Once this procedure has returned, and once more a
            // moment later (the owner's web view may take the new scale
            // after the window does).
            let window = hwnd.0 as isize;
            let _ = catch_unwind(|| {
                let again = move || {
                    for label in labels_in(HWND(window as _)) {
                        apply(&label);
                    }
                };
                later(Duration::ZERO, again);
                later(DPI_SETTLE, again);
            });
        }
        WM_NCDESTROY => {
            let _ = RemoveWindowSubclass(hwnd, Some(window_proc), SUBCLASS_ID);
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

/// A hidden clip box in `window`.
fn make_host(window: HWND) -> Result<HWND, String> {
    let class = w!("ChimaeraPaneView");
    // SAFETY: plain window-class registration and creation on the main
    // thread; the class's procedure is `host_proc` above.
    unsafe {
        let instance = GetModuleHandleW(PCWSTR::null())
            .map(|m| HINSTANCE(m.0))
            .map_err(|e| e.to_string())?;
        if !CLASS.with(|done| done.replace(true)) {
            RegisterClassExW(&WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(host_proc),
                hInstance: instance,
                lpszClassName: class,
                ..Default::default()
            });
        }
        let host = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            PCWSTR::null(),
            WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
            0,
            0,
            1,
            1,
            Some(window),
            None,
            Some(instance),
            None,
        )
        .map_err(|e| e.to_string())?;
        // Idempotent per (window, procedure, id).
        let _ = SetWindowSubclass(window, Some(window_proc), SUBCLASS_ID, 0);
        Ok(host)
    }
}

// --- DevTools protocol --------------------------------------------------------------

/// Call a DevTools method on `webview`; `done` gets its result object, or
/// the error as text. Main thread, for the shell's own small calls: the
/// answer is parsed here. A call WebView2 refuses outright drops `done`
/// unrun.
fn cdp_send(
    webview: &ICoreWebView2,
    method: &str,
    params: &Value,
    done: impl FnOnce(Result<Value, String>) + 'static,
) {
    cdp_send_raw(webview, method, params, move |answer| {
        done(answer.map(|text| serde_json::from_str(&text).unwrap_or(Value::Null)))
    });
}

/// `cdp_send`, with the answer as the text it came in: a screenshot is tens
/// of MB of it, which the UI thread hands on unparsed.
fn cdp_send_raw(
    webview: &ICoreWebView2,
    method: &str,
    params: &Value,
    done: impl FnOnce(Result<String, String>) + 'static,
) {
    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
        move |status: windows::core::Result<()>, answer: String| {
            let result = match status {
                Ok(()) => Ok(answer),
                Err(e) if answer.trim().is_empty() => Err(e.message()),
                Err(_) => Err(protocol_error(&answer)),
            };
            // A panic must not unwind into WebView2.
            let _ = catch_unwind(AssertUnwindSafe(|| done(result)));
            Ok(())
        },
    ));
    // SAFETY: a live web view on the main thread; the strings outlive the
    // call, which copies them.
    let sent = unsafe {
        webview.CallDevToolsProtocolMethod(
            &HSTRING::from(method),
            &HSTRING::from(params.to_string()),
            &handler,
        )
    };
    if let Err(e) = sent {
        tracing::debug!(method, error = %e, "pane view: DevTools call refused");
    }
}

/// The message of a DevTools error object, or the text as it came.
fn protocol_error(answer: &str) -> String {
    serde_json::from_str::<Value>(answer)
        .ok()
        .and_then(|v| v.get("message").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| answer.to_string())
}

/// Why a script or protocol call failed: the view is gone, or the page (or
/// the protocol) refused it.
#[derive(Debug)]
pub(super) enum JsFail {
    Gone(String),
    Script(String),
}

impl JsFail {
    pub(super) fn text(self) -> String {
        match self {
            JsFail::Gone(s) | JsFail::Script(s) => s,
        }
    }
}

/// Call a DevTools method on view `label` and wait for its answer, parsed
/// off the UI thread.
pub(super) async fn cdp(
    app: &AppHandle,
    label: &str,
    method: &'static str,
    params: Value,
) -> Result<Value, JsFail> {
    let text = cdp_text(app, label, method, params).await?;
    Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
}

/// `cdp`, with the answer as its text.
async fn cdp_text(
    app: &AppHandle,
    label: &str,
    method: &'static str,
    params: Value,
) -> Result<String, JsFail> {
    let (tx, rx) = oneshot::channel::<Result<String, JsFail>>();
    let label = label.to_string();
    app.run_on_main_thread(move || {
        let Some(live) = live(&label) else {
            let _ = tx.send(Err(JsFail::Gone("no such view".into())));
            return;
        };
        cdp_send_raw(&live.webview, method, &params, move |result| {
            let _ = tx.send(result.map_err(JsFail::Script));
        });
    })
    .map_err(|e| JsFail::Gone(e.to_string()))?;
    rx.await
        .map_err(|_| JsFail::Gone("the view closed".into()))?
}

/// The execution context of isolated world `world` in the view's main
/// frame, made if the document has none yet.
async fn world_context(app: &AppHandle, label: &str, world: &str) -> Result<i64, JsFail> {
    for fresh in [false, true] {
        let known = if fresh {
            None
        } else {
            with_pane(label, |pane| pane.frame.clone()).flatten()
        };
        let frame = match known {
            Some(frame) => frame,
            None => {
                let tree = cdp(app, label, "Page.getFrameTree", json!({})).await?;
                let Some(id) = tree["frameTree"]["frame"]["id"].as_str() else {
                    return Err(JsFail::Script("the page has no frame yet".into()));
                };
                let id = id.to_string();
                let keep = id.clone();
                let label = label.to_string();
                let _ = on_main(app, move || {
                    with_pane_mut(&label, |pane| pane.frame = Some(keep));
                    Ok(())
                })
                .await;
                id
            }
        };
        let made = cdp(
            app,
            label,
            "Page.createIsolatedWorld",
            json!({"frameId": frame, "worldName": world}),
        )
        .await;
        match made {
            Ok(answer) => {
                if let Some(id) = answer["executionContextId"].as_i64() {
                    return Ok(id);
                }
            }
            Err(JsFail::Gone(why)) => return Err(JsFail::Gone(why)),
            // A frame id from before the page was swapped: ask again once.
            Err(JsFail::Script(why)) if fresh => return Err(JsFail::Script(why)),
            Err(JsFail::Script(_)) => {}
        }
    }
    Err(JsFail::Script("the page has no script world yet".into()))
}

/// What a DevTools exception says: the error's own description (its message
/// and stack), or the protocol's text.
fn exception_text(details: &Value) -> String {
    details["exception"]["description"]
        .as_str()
        .or_else(|| details["exception"]["value"].as_str())
        .or_else(|| details["text"].as_str())
        .unwrap_or("the script failed")
        .to_string()
}

/// The expression that runs `source` (an async function body) with string
/// arguments. Each argument is a JSON string literal, which is a JavaScript
/// one: nothing of it is read as code.
fn call_expression(source: &str, args: &[(&'static str, String)]) -> String {
    let names: Vec<&str> = args.iter().map(|(k, _)| *k).collect();
    let values: Vec<String> = args
        .iter()
        .map(|(_, v)| Value::String(v.clone()).to_string())
        .collect();
    format!(
        "(async function ({}) {{\n{source}\n}})({})",
        names.join(", "),
        values.join(", ")
    )
}

/// Run `source` (an async function body) in view `label` and wait for its
/// answer (`Ok(None)` = it returned nothing, or something other than a
/// string).
pub(super) async fn js(
    app: &AppHandle,
    label: String,
    realm: Realm,
    source: String,
    args: Vec<(&'static str, String)>,
) -> Result<Option<String>, JsFail> {
    let mut params = json!({
        "expression": call_expression(&source, &args),
        "awaitPromise": true,
        "returnByValue": true,
    });
    match realm {
        Realm::Page => {}
        Realm::Bridge => params["contextId"] = world_context(app, &label, WORLD).await?.into(),
        Realm::Agent => params["contextId"] = world_context(app, &label, AGENT_WORLD).await?.into(),
    }
    let answer = cdp(app, &label, "Runtime.evaluate", params).await?;
    if let Some(details) = answer.get("exceptionDetails") {
        return Err(JsFail::Script(exception_text(details)));
    }
    Ok(answer["result"]["value"].as_str().map(str::to_string))
}

/// The source that calls `__chimaeraPaneView.<method>(JSON.parse(arg))`
/// and answers its JSON.
fn bridge_call(method: &str) -> String {
    format!(
        "const b = globalThis.__chimaeraPaneView;\
         if (b === undefined || typeof b.{method} !== 'function') return 'null';\
         return JSON.stringify(b.{method}(JSON.parse(arg)) ?? null);"
    )
}

/// A bridge call (rings, region, the pill) answers within this.
const CALL_TIMEOUT: Duration = Duration::from_secs(5);

/// Call `__chimaeraPaneView.<method>(arg)` in the bridge's world and answer
/// its JSON result (`null` when the bridge isn't there yet).
pub(super) async fn call(
    app: &AppHandle,
    label: String,
    method: &'static str,
    arg: Value,
) -> Result<Value, String> {
    let answer = tokio::time::timeout(
        CALL_TIMEOUT,
        js(
            app,
            label,
            Realm::Bridge,
            bridge_call(method),
            vec![("arg", arg.to_string())],
        ),
    )
    .await
    .map_err(|_| "the page didn't answer in time (busy, or still loading)".to_string())?
    .map_err(JsFail::text)?;
    match answer {
        Some(text) => Ok(serde_json::from_str(&text).unwrap_or(Value::Null)),
        None => Ok(Value::Null),
    }
}

/// Call a bridge method without waiting for it (the agent cursor, the
/// passive flag).
pub(super) fn fire(app: &AppHandle, label: &str, method: &'static str, arg: Value) {
    let app = app.clone();
    let label = label.to_string();
    tauri::async_runtime::spawn(async move {
        let _ = call(&app, label, method, arg).await;
    });
}

/// A capture answers within this (a full page is the slow case).
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(10);

/// An agent acts on view `label`: it draws while hidden too, until
/// `AWAKE_FOR` after this (`Pane::awake`). Main thread.
pub(super) fn wake(label: &str) {
    let now = Instant::now();
    let Some((asleep, arm)) = with_pane_mut(label, |pane| {
        let was = pane.awake(now) || pane.capturing > 0;
        pane.awake_until = Some(now + AWAKE_FOR);
        // An agent's own view gets its `rest` too: it may be the user's
        // pane (handed over) by the time the agent stops.
        let arm = !std::mem::replace(&mut pane.resting, true);
        (pane.live.clone().filter(|_| !was && !pane.shown), arm)
    }) else {
        return;
    };
    if let Some(live) = asleep {
        tracing::debug!(%label, "pane view: awake while hidden (an agent drives it)");
        // SAFETY: a live controller on the main thread, no registry borrow.
        let _ = unsafe { live.controller.SetIsVisible(true) };
    }
    if arm {
        let label = label.to_string();
        later(AWAKE_FOR, move || rest(&label));
    }
}

/// `AWAKE_FOR` after an agent's action on view `label`: back to sleep if it
/// is hidden and the agent sent nothing since, else look again when that
/// action's time is up. Main thread.
fn rest(label: &str) {
    let now = Instant::now();
    let Some((again, sleep)) = with_pane_mut(label, |pane| {
        pane.resting = false;
        match pane.awake_until {
            Some(until) if now < until => {
                pane.resting = true;
                (Some(until - now), None)
            }
            _ => {
                pane.awake_until = None;
                let sleeps = !pane.agent && !pane.shown && pane.capturing == 0;
                (None, pane.live.clone().filter(|_| sleeps))
            }
        }
    }) else {
        return;
    };
    if let Some(wait) = again {
        let label = label.to_string();
        later(wait, move || rest(&label));
    }
    if let Some(live) = sleep {
        tracing::debug!(%label, "pane view: asleep again (hidden, the agent left it)");
        // SAFETY: a live controller on the main thread, no registry borrow.
        let _ = unsafe { live.controller.SetIsVisible(false) };
    }
}

/// The agent let go of view `label` (its pane was unlinked): it sleeps with
/// its hidden pane again at once. A `rest` on its way finds nothing to do.
/// Main thread.
fn released(label: &str) {
    let sleep = with_pane_mut(label, |pane| {
        pane.awake_until = None;
        let sleeps = !pane.agent && !pane.shown && pane.capturing == 0;
        pane.live.clone().filter(|_| sleeps)
    })
    .flatten();
    if let Some(live) = sleep {
        // SAFETY: a live controller on the main thread, no registry borrow.
        let _ = unsafe { live.controller.SetIsVisible(false) };
    }
}

/// A capture of view `label` starts (`on`) or ends. A sleeping view
/// (hidden, not an agent's) draws while any capture of it is under way; the
/// answer to a start is whether this capture counts as one of those, and so
/// must be ended.
async fn capturing(app: &AppHandle, label: &str, on: bool) -> Result<bool, String> {
    let key = label.to_string();
    on_main(app, move || {
        let turn = with_pane_mut(&key, |pane| {
            let sleeping = !pane.shown && !pane.awake(Instant::now());
            if on {
                if !sleeping {
                    return (false, None);
                }
                pane.capturing += 1;
                (true, pane.live.clone())
            } else {
                pane.capturing = pane.capturing.saturating_sub(1);
                let rest = sleeping && pane.capturing == 0;
                (true, pane.live.clone().filter(|_| rest))
            }
        });
        let Some((counted, live)) = turn else {
            return Err("no such view".to_string());
        };
        if let Some(live) = live {
            // SAFETY: a live controller on the main thread, no registry
            // borrow.
            let _ = unsafe { live.controller.SetIsVisible(on) };
        }
        Ok(counted)
    })
    .await
}

/// `Page.captureScreenshot` on view `label`: the image, base64. A view
/// asleep with its hidden pane (a background tab, a menu over it) does not
/// draw, and a capture would wait for a frame that never comes: it draws for
/// the length of the capture, behind its hidden box.
pub(super) async fn capture(app: &AppHandle, label: &str, params: Value) -> Result<String, String> {
    const NOTHING: &str = "the view drew nothing";
    let counted = capturing(app, label, true).await?;
    let shot = tokio::time::timeout(
        CAPTURE_TIMEOUT,
        cdp_text(app, label, "Page.captureScreenshot", params),
    )
    .await;
    if counted {
        // Shown or woken meanwhile: it keeps drawing.
        let _ = capturing(app, label, false).await;
    }
    let text = shot
        .map_err(|_| NOTHING.to_string())?
        .map_err(JsFail::text)?;
    // Tens of MB for a full page: read off the async workers too, and the
    // image is moved out, never copied again.
    tauri::async_runtime::spawn_blocking(move || shot_data(&text))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| NOTHING.to_string())
}

/// The image of a `Page.captureScreenshot` answer.
fn shot_data(answer: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct Shot {
        data: String,
    }
    serde_json::from_str::<Shot>(answer)
        .ok()
        .map(|shot| shot.data)
}

/// Run `f` on the main thread and wait for its answer.
pub(super) async fn on_main<T: Send + 'static>(
    app: &AppHandle,
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = oneshot::channel::<Result<T, String>>();
    app.run_on_main_thread(move || {
        let result = catch_unwind(AssertUnwindSafe(f))
            .unwrap_or_else(|_| Err("the shell failed on that action".into()));
        let _ = tx.send(result);
    })
    .map_err(|e| e.to_string())?;
    rx.await.map_err(|_| "the view closed".to_string())?
}

/// Run `f` on the main thread after the callback under way has returned
/// (and `after` at the earliest). `run_on_main_thread` called on the main
/// thread runs its closure at once, which inside a WebView2 event or a
/// window procedure is the re-entry this avoids; called from another thread
/// it is queued, so this goes through the async runtime first.
fn later(after: Duration, f: impl FnOnce() + Send + 'static) {
    let Some(app) = APP.get().cloned() else {
        return;
    };
    tauri::async_runtime::spawn(async move {
        if !after.is_zero() {
            tokio::time::sleep(after).await;
        }
        let _ = app.run_on_main_thread(move || {
            let _ = catch_unwind(AssertUnwindSafe(f));
        });
    });
}

// --- the bridge and the recorder ----------------------------------------------------

/// The bridge for the `chimaera` world: main frame only, with the binding
/// dressed as the message handler the bridge looks for. `webkit` here is an
/// object of this world alone; the page's `window.webkit` is not touched.
fn bridge_source() -> String {
    format!(
        "if (window === window.top) {{\n\
         (() => {{\n\
           const post = globalThis.{BINDING};\n\
           if (typeof post !== 'function') return;\n\
           globalThis.webkit = {{ messageHandlers: {{ {HANDLER}: {{ postMessage: (text) => post(String(text)) }} }} }};\n\
         }})();\n\
         {}\n\
         }}",
        chimaera_core::PANE_BRIDGE_JS
    )
}

/// `window.print()` does nothing in a view, as in the macOS views: WebView2
/// would open its print preview over the page and hold the page's script
/// until someone closes it, which in a view off screen (an agent's) nobody
/// can. In the page's own world and the agent's (an eval there would call
/// the native one), every frame; a page that digs the native function back
/// out only stalls itself.
const NO_PRINT: &str = "try { Object.defineProperty(window, 'print', \
     { value: function print() {}, writable: true, configurable: true }); } catch (e) {}";

/// The page-world recorder, main frame only.
fn recorder_source() -> String {
    format!(
        "if (window === window.top) {{\n{}\n}}",
        chimaera_core::PANE_AGENT_JS
    )
}

/// Install the recorder in `webview`'s future loads; its script id is kept
/// so it can be taken out again.
fn add_recorder(label: &str, webview: &ICoreWebView2) {
    let key = label.to_string();
    let page = webview.clone();
    cdp_send(
        webview,
        "Page.addScriptToEvaluateOnNewDocument",
        &json!({"source": recorder_source()}),
        move |answer| {
            let Some(id) = answer
                .ok()
                .and_then(|a| a["identifier"].as_str().map(str::to_string))
            else {
                return;
            };
            let wanted = with_pane_mut(&key, |pane| {
                let keep = pane.instrumented && pane.recorder.is_none();
                if keep {
                    pane.recorder = Some(id.clone());
                }
                keep
            });
            // Unlinked while the install was on its way, or a second install
            // of a quick unlink and link: out again.
            if wanted != Some(true) {
                remove_script(&page, &id);
            }
        },
    );
}

fn remove_script(webview: &ICoreWebView2, id: &str) {
    cdp_send(
        webview,
        "Page.removeScriptToEvaluateOnNewDocument",
        &json!({"identifier": id}),
        |_| {},
    );
}

/// Install the recorder in view `label` for its future loads (once) and in
/// the page it shows now.
pub(super) fn instrument(label: &str) {
    let Some((live, fresh)) = with_pane_mut(label, |pane| {
        let fresh = !pane.instrumented;
        pane.instrumented = true;
        (pane.live.clone(), fresh)
    }) else {
        return;
    };
    // Not made yet: `created` installs it from the flag.
    let Some(live) = live else { return };
    if fresh {
        add_recorder(label, &live.webview);
    }
    // The recorder guards against running twice in one document.
    cdp_send(
        &live.webview,
        "Runtime.evaluate",
        &json!({"expression": recorder_source()}),
        |_| {},
    );
}

/// Stop installing the recorder in view `label`'s future loads. The page it
/// shows now keeps its wrappers until it reloads.
pub(super) fn uninstrument(label: &str) {
    let Some((live, id)) = with_pane_mut(label, |pane| {
        pane.instrumented = false;
        (pane.live.clone(), pane.recorder.take())
    }) else {
        return;
    };
    if let (Some(live), Some(id)) = (live, id) {
        remove_script(&live.webview, &id);
    }
    released(label);
}

// --- what the view tells the shell --------------------------------------------------

/// A `native-view` event for view `label`'s owner, tagged with its id.
fn notify(label: &str, event: Value) {
    let Some(app) = APP.get() else { return };
    let Value::Object(mut event) = event else {
        return;
    };
    let Some((owner, id)) = super::owner_of(app, label) else {
        return;
    };
    event.insert("id".into(), id.into());
    let _ = super::super::deliver_to(app, &owner, "native-view", &event);
}

/// One bridge message → a `native-view` event on the view's owner.
fn forward(label: &str, text: &str) {
    if text.len() > MESSAGE_MAX {
        return;
    }
    let Ok(Value::Object(event)) = serde_json::from_str::<Value>(text) else {
        return;
    };
    let kind = event.get("kind").and_then(|k| k.as_str()).unwrap_or("");
    let now = Instant::now();
    // Trusted input, for take-over: matched against what the shell
    // injected; only the user's (unmatched) becomes an event.
    if kind == "input" {
        let reported = event
            .get("type")
            .and_then(|t| t.as_str())
            .and_then(InputKind::of_report);
        let user = reported.is_some_and(|input| {
            with_pane_mut(label, |pane| pane.injections.report(input, now)).unwrap_or(false)
        });
        if user {
            notify(label, json!({"kind": "user_input"}));
        }
        return;
    }
    // A passive view's wheel is the owner page's (see `wheel_to_owner`).
    if kind == "wheel" {
        wheel_to_owner(label, &event);
        return;
    }
    if matches!(
        kind,
        "focus"
            | "link"
            | "key"
            | "selection"
            | "reference"
            | "page_send"
            | "page_draft"
            | "web_act"
            | "web_reference"
    ) && with_pane(label, |pane| pane.agent_active(now)).unwrap_or(false)
    {
        return;
    }
    // A trusted link click is the shell's own business (see `clicked`).
    if kind == "link" {
        if let Some(href) = event.get("href").and_then(|h| h.as_str()) {
            let href = href.to_string();
            with_pane_mut(label, |pane| pane.link = Some((href, Instant::now())));
        }
        return;
    }
    // A new document knows nothing of its view's placement: say again that
    // its wheel is the owner's.
    if kind == "page" && with_pane(label, |pane| pane.passive).unwrap_or(false) {
        tell_passive(label, true);
    }
    notify(label, Value::Object(event));
}

/// A passive view (an embed card nobody has clicked into) scrolls the
/// document around it: Chromium never chains a wheel out of one window into
/// another, so the bridge holds the wheel back and reports it, and the shell
/// plays it into the owner's page at the same point, where it hit-tests the
/// card's placeholder and scrolls the transcript.
fn wheel_to_owner(label: &str, event: &serde_json::Map<String, Value>) {
    let Some((passive, rect, owner)) =
        with_pane(label, |pane| (pane.passive, pane.rect, pane.owner.clone()))
    else {
        return;
    };
    if !passive {
        // The bridge still holds the wheel back: a `passive(false)` that
        // was overtaken by an earlier `passive(true)`. Tell it again.
        tell_passive(label, false);
        return;
    }
    let num = |k: &str| {
        event
            .get(k)
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .unwrap_or(0.0)
    };
    let delta = |k: &str| num(k).clamp(-10_000.0, 10_000.0);
    let (x, y, w, h) = rect.parts();
    // DevTools input takes CSS px of the page it goes to. The rect is in
    // the owner's CSS px, the point in the view's: the two differ by the two
    // pages' zoom factors.
    let zoom_of = |controller: &ICoreWebView2Controller| {
        let mut zoom = 1.0f64;
        // SAFETY: a live controller on the main thread.
        let _ = unsafe { controller.ZoomFactor(&mut zoom) };
        if zoom.is_finite() && zoom > 0.0 {
            zoom
        } else {
            1.0
        }
    };
    let owner_zoom = zoom_of(&owner);
    let view_zoom = live(label).map_or(1.0, |live| zoom_of(&live.controller));
    let inside = |v: f64, size: f64| (v * view_zoom / owner_zoom).clamp(0.0, size);
    let params = json!({
        "type": "mouseWheel",
        "x": x + inside(num("x"), w),
        "y": y + inside(num("y"), h),
        "deltaX": delta("dx"),
        "deltaY": delta("dy"),
    });
    // SAFETY: the owner's live controller on the main thread.
    if let Ok(page) = unsafe { owner.CoreWebView2() } {
        cdp_send(&page, "Input.dispatchMouseEvent", &params, |_| {});
    }
}

/// Whether `url` is the link the user just clicked in view `label`.
/// Consumed: one click lets one URL out.
fn clicked(label: &str, url: &tauri::Url) -> bool {
    with_pane_mut(label, |pane| pane.link.take())
        .flatten()
        .is_some_and(|(href, at)| super::link_lets_out(&href, at, Instant::now(), url))
}

/// The URL a navigation asks for, parsed.
fn uri_of(read: impl FnOnce(*mut PWSTR) -> windows::core::Result<()>) -> Option<tauri::Url> {
    let mut raw = PWSTR::null();
    read(&mut raw).ok()?;
    take_pwstr(raw).parse().ok()
}

fn load(label: &str, url: &tauri::Url) {
    let Some(live) = live(label) else { return };
    // SAFETY: a live web view on the main thread.
    let _ = unsafe { live.webview.Navigate(&HSTRING::from(url.as_str())) };
}

/// Load `url` in view `label` once the event under way has returned (see
/// `later`): a `Navigate` from inside `NavigationStarting` would start
/// before the event's own navigation is cancelled.
fn load_later(label: &str, url: tauri::Url) {
    let label = label.to_string();
    later(Duration::ZERO, move || load(&label, &url));
}

/// A main-frame navigation: true = cancel it.
fn main_frame(label: &str, args: &ICoreWebView2NavigationStartingEventArgs) -> bool {
    let Some(app) = APP.get() else { return true };
    // SAFETY: the event's own arguments, during the event.
    let Some(url) = uri_of(|out| unsafe { args.Uri(out) }) else {
        return true;
    };
    match super::main_frame_policy(app, label, &url) {
        Policy::Allow => false,
        Policy::Rescue(rescued) => {
            load_later(label, rescued);
            true
        }
        Policy::HandOff(out) => {
            if clicked(label, &out) {
                super::hand_off(&out);
            }
            true
        }
    }
}

/// A frame inside the page loads as it would in an iframe: the page is
/// already sandboxed, and its own frames are its business — except in an
/// agent's own view, which frames only inline documents and its daemon.
/// True = cancel it.
fn sub_frame(label: &str, args: &ICoreWebView2NavigationStartingEventArgs) -> bool {
    let Some(app) = APP.get() else { return true };
    // SAFETY: as above.
    let Some(url) = uri_of(|out| unsafe { args.Uri(out) }) else {
        return true;
    };
    if url.scheme() == "file" {
        return true;
    }
    let agent = with_pane(label, |pane| pane.agent).unwrap_or(true);
    agent && !super::agent_subframe_allowed(app, label, &url)
}

/// `target="_blank"` and `window.open`: never a new view. A click on a web
/// link goes to the user's browser; a same-app page opens in this view.
fn popup(label: &str, url: tauri::Url) {
    let Some(app) = APP.get() else { return };
    match super::main_frame_policy(app, label, &url) {
        Policy::Allow => load_later(label, url),
        Policy::Rescue(rescued) => load_later(label, rescued),
        Policy::HandOff(out) => {
            if clicked(label, &out) {
                super::hand_off(&out);
            }
        }
    }
}

/// The page's own renderer died (Chromium's memory limit on a giant page, a
/// crash); nothing in the window was touched. Load it again, but not
/// forever.
fn renderer_exited(label: &str) {
    let now = Instant::now();
    let again = with_pane_mut(label, |pane| {
        pane.crashes
            .retain(|t| now.duration_since(*t) < CRASH_WINDOW);
        pane.crashes.push(now);
        // The new renderer has a new frame.
        pane.frame = None;
        pane.crashes.len() <= CRASH_LIMIT
    });
    match again {
        Some(true) => {
            tracing::warn!(%label, "pane view: its renderer ended; reloading");
            let label = label.to_string();
            // After `ProcessFailed` has returned (see `later`).
            later(Duration::ZERO, move || {
                if let Some(live) = live(&label) {
                    // SAFETY: a live web view on the main thread.
                    let _ = unsafe { live.webview.Reload() };
                }
            });
        }
        Some(false) => {
            tracing::warn!(%label, "pane view: its renderer keeps ending; leaving it down");
            notify(label, json!({"kind": "crashed"}));
        }
        None => {}
    }
}

// --- making a view ------------------------------------------------------------------

/// Settings, events and scripts for a new view, then its first load.
fn created(label: String, host: isize, controller: ICoreWebView2Controller) {
    // Closed while WebView2 was making it, or closed and shown again: that
    // view has a box and a controller of its own.
    if with_pane(&label, |pane| {
        pane.host.0 as isize == host && pane.live.is_none()
    }) != Some(true)
    {
        // SAFETY: the controller just handed over, on the main thread.
        let _ = unsafe { controller.Close() };
        return;
    }
    // SAFETY: WebView2 calls on the new controller and its page, on the main
    // thread; no registry borrow is held across any of them.
    let webview = unsafe {
        let Ok(webview) = controller.CoreWebView2() else {
            let _ = controller.Close();
            return;
        };
        let _ = controller.SetIsVisible(false);
        // A file dragged in from Explorer is the workbench's to take (it
        // uploads to the right host); the view would open it instead.
        if let Ok(c4) = controller.cast::<ICoreWebView2Controller4>() {
            let _ = c4.SetAllowExternalDrop(false);
        }
        if let Ok(settings) = webview.Settings() {
            // The bridge is a DevTools binding, never a web message or a
            // host object: both stay off, so nothing a later change adds by
            // mistake reaches a page.
            let _ = settings.SetIsWebMessageEnabled(false);
            let _ = settings.SetAreHostObjectsAllowed(false);
            // The profile is the app's own: what was typed in the workbench
            // must not be offered to a page shown in a view.
            if let Ok(s4) = settings.cast::<ICoreWebView2Settings4>() {
                let _ = s4.SetIsGeneralAutofillEnabled(false);
                let _ = s4.SetIsPasswordAutosaveEnabled(false);
            }
            let _ = settings.SetIsStatusBarEnabled(false);
            let _ = settings.SetAreDevToolsEnabled(cfg!(debug_assertions));
            // `alert`, `confirm` and `beforeunload` would be a modal owned by
            // a page, off screen in an agent's view: they answer at once, as
            // they do in the macOS views.
            let _ = settings.SetAreDefaultScriptDialogsEnabled(false);
            // The workbench steps the page's zoom itself (`nav`); the web
            // view's own ctrl+/ctrl− would step it a second time.
            let _ = settings.SetIsZoomControlEnabled(false);
            // F5, ctrl+R, ctrl+P, ctrl+F and the like reach the page as
            // keys, and from there the workbench (the bridge's `key`).
            if let Ok(s3) = settings.cast::<ICoreWebView2Settings3>() {
                let _ = s3.SetAreBrowserAcceleratorKeysEnabled(false);
            }
            // (Pinch zoom follows `passive`: `tell_passive`.)
            if let Ok(s6) = settings.cast::<ICoreWebView2Settings6>() {
                let _ = s6.SetIsSwipeNavigationEnabled(false);
            }
        }
        webview
    };
    listen(&label, &controller, &webview);
    let installed = with_pane_mut(&label, |pane| {
        pane.live = Some(Live {
            controller: controller.clone(),
            webview: webview.clone(),
        });
        (pane.instrumented, pane.agent)
    });
    let Some((instrumented, agent)) = installed else {
        // SAFETY: as above.
        let _ = unsafe { controller.Close() };
        return;
    };
    apply(&label);
    // In order, on one channel: the page domain, the binding, the bridge,
    // then (from the last answer) the first load, so no document starts
    // without them.
    cdp_send(&webview, "Page.enable", &json!({}), |_| {});
    // New contexts get a binding only while the runtime domain is on.
    cdp_send(&webview, "Runtime.enable", &json!({}), |_| {});
    cdp_send(
        &webview,
        "Runtime.addBinding",
        &json!({"name": BINDING, "executionContextName": WORLD}),
        |_| {},
    );
    cdp_send(
        &webview,
        "Page.addScriptToEvaluateOnNewDocument",
        &json!({"source": NO_PRINT}),
        |_| {},
    );
    // The agent's own world has a `window.print` of its own.
    cdp_send(
        &webview,
        "Page.addScriptToEvaluateOnNewDocument",
        &json!({"source": NO_PRINT, "worldName": AGENT_WORLD}),
        |_| {},
    );
    if instrumented {
        add_recorder(&label, &webview);
    }
    if agent {
        focus_emulation(&label, &webview);
    }
    let first = label.clone();
    cdp_send(
        &webview,
        "Page.addScriptToEvaluateOnNewDocument",
        &json!({"source": bridge_source(), "worldName": WORLD}),
        move |answer| {
            if let Err(error) = answer {
                tracing::warn!(label = %first, %error, "pane view: the bridge was refused");
            }
            if let Some(url) = with_pane_mut(&first, |pane| pane.pending.take()).flatten() {
                load(&first, &url);
            }
        },
    );
}

/// Injected input lands on a page that behaves as focused (its `focus`
/// events fire, its caret shows) without the view taking the keyboard.
pub(super) fn focus_emulation(label: &str, webview: &ICoreWebView2) {
    let fresh = with_pane_mut(label, |pane| {
        !std::mem::replace(&mut pane.focus_emulated, true)
    });
    if fresh == Some(true) {
        cdp_send(
            webview,
            "Emulation.setFocusEmulationEnabled",
            &json!({"enabled": true}),
            |_| {},
        );
    }
}

/// The view's events. Each handler holds only the label; WebView2 drops
/// them with the controller.
fn listen(label: &str, controller: &ICoreWebView2Controller, webview: &ICoreWebView2) {
    let mut token = 0i64;
    // SAFETY: event registration on a live controller and page, on the main
    // thread. Handlers run on it too, and catch their own panics.
    unsafe {
        let key = label.to_string();
        let _ = webview.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let cancel =
                    catch_unwind(AssertUnwindSafe(|| main_frame(&key, &args))).unwrap_or(true);
                if cancel {
                    args.SetCancel(true)?;
                }
                Ok(())
            })),
            &mut token,
        );
        let key = label.to_string();
        let _ = webview.add_FrameNavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let cancel =
                    catch_unwind(AssertUnwindSafe(|| sub_frame(&key, &args))).unwrap_or(true);
                if cancel {
                    args.SetCancel(true)?;
                }
                Ok(())
            })),
            &mut token,
        );
        let key = label.to_string();
        let _ = webview.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                args.SetHandled(true)?;
                if let Some(url) = uri_of(|out| args.Uri(out)) {
                    let _ = catch_unwind(AssertUnwindSafe(|| popup(&key, url)));
                }
                Ok(())
            })),
            &mut token,
        );
        let key = label.to_string();
        let _ = webview.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED;
                args.ProcessFailedKind(&mut kind)?;
                let _ = catch_unwind(AssertUnwindSafe(|| {
                    if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED {
                        renderer_exited(&key);
                    } else if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED {
                        // The app's whole browser process: nothing to reload
                        // into.
                        notify(&key, json!({"kind": "crashed"}));
                    }
                }));
                Ok(())
            })),
            &mut token,
        );
        // A view asks the user's machine for nothing, as the macOS views
        // don't: no camera, microphone or location prompt (a grant would
        // stay in the profile the app's own page shares), no file saved to
        // Downloads, no protocol handler started, no sign-in or certificate
        // dialog. In every view, not only an agent's own: an agent drives a
        // pane the user shared with trusted input too. The one way out of a
        // view is `open_external`, for http and https.
        let _ = webview.add_PermissionRequested(
            &PermissionRequestedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                // WebView2 saves an answer given here in the profile by
                // default, as that origin's answer from then on. The
                // profile is the app's own page's too, and in path mode a
                // proxied page has the workbench's origin: its denied
                // microphone would then be the workbench's. The interface
                // is as old as the saving; without it the request is
                // still denied.
                if let Ok(args3) = args.cast::<ICoreWebView2PermissionRequestedEventArgs3>() {
                    let _ = args3.SetSavesInProfile(false);
                }
                args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
                let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
                let _ = args.PermissionKind(&mut kind);
                tracing::debug!(kind = kind.0, "pane view: denied a permission request");
                Ok(())
            })),
            &mut token,
        );
        if let Ok(w4) = webview.cast::<ICoreWebView2_4>() {
            let _ = w4.add_DownloadStarting(
                &DownloadStartingEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    args.SetCancel(true)?;
                    Ok(())
                })),
                &mut token,
            );
        }
        // `mailto:`, `ms-…:`, `search-ms:` from any frame.
        if let Ok(w18) = webview.cast::<ICoreWebView2_18>() {
            let _ = w18.add_LaunchingExternalUriScheme(
                &LaunchingExternalUriSchemeEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    args.SetCancel(true)?;
                    Ok(())
                })),
                &mut token,
            );
        }
        // A 401 shows the server's own page instead of a sign-in dialog
        // (which, in a view off screen, nobody could answer).
        if let Ok(w10) = webview.cast::<ICoreWebView2_10>() {
            let _ = w10.add_BasicAuthenticationRequested(
                &BasicAuthenticationRequestedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    args.SetCancel(true)?;
                    Ok(())
                })),
                &mut token,
            );
        }
        // A server that asks for a client certificate is answered without
        // one, and without the picker.
        if let Ok(w5) = webview.cast::<ICoreWebView2_5>() {
            let _ = w5.add_ClientCertificateRequested(
                &ClientCertificateRequestedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    args.SetHandled(true)?;
                    Ok(())
                })),
                &mut token,
            );
        }
        if let Ok(receiver) =
            webview.GetDevToolsProtocolEventReceiver(&HSTRING::from("Runtime.bindingCalled"))
        {
            let key = label.to_string();
            let _ = receiver.add_DevToolsProtocolEventReceived(
                &DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    let mut raw = PWSTR::null();
                    args.ParameterObjectAsJson(&mut raw)?;
                    let text = take_pwstr(raw);
                    let _ = catch_unwind(AssertUnwindSafe(|| {
                        let Ok(called) = serde_json::from_str::<Value>(&text) else {
                            return;
                        };
                        if called["name"].as_str() != Some(BINDING) {
                            return;
                        }
                        if let Some(payload) = called["payload"].as_str() {
                            forward(&key, payload);
                        }
                    }));
                    Ok(())
                })),
                &mut token,
            );
        }
        let key = label.to_string();
        let _ = controller.add_GotFocus(
            &FocusChangedEventHandler::create(Box::new(move |_, _| {
                // The user's own pane, really focused now: an agent's
                // earlier input no longer makes its page act focused when
                // the keyboard leaves again.
                let emulated = with_pane_mut(&key, |pane| {
                    pane.focused = true;
                    !pane.agent && std::mem::replace(&mut pane.focus_emulated, false)
                });
                if emulated == Some(true) {
                    if let Some(live) = live(&key) {
                        cdp_send(
                            &live.webview,
                            "Emulation.setFocusEmulationEnabled",
                            &json!({"enabled": false}),
                            |_| {},
                        );
                    }
                }
                Ok(())
            })),
            &mut token,
        );
        let key = label.to_string();
        let _ = controller.add_LostFocus(
            &FocusChangedEventHandler::create(Box::new(move |_, _| {
                with_pane_mut(&key, |pane| pane.focused = false);
                Ok(())
            })),
            &mut token,
        );
    }
}

/// Place `label` at `rect` (cut to `how.clip`): create it on `url` (bridge
/// first), or point an existing one at `url` when the page asked for a new
/// URL.
pub(super) fn show(
    app: &AppHandle,
    owner: &Webview,
    label: String,
    url: tauri::Url,
    rect: ViewRect,
    how: ShowAs,
) -> Result<(), String> {
    let _ = APP.set(app.clone());
    owner
        .with_webview(move |platform| {
            let controller = platform.controller();
            let environment = platform.environment();
            let _ = catch_unwind(AssertUnwindSafe(|| {
                show_on_main(controller, environment, label, url, rect, how)
            }));
        })
        .map_err(|e| e.to_string())
}

fn show_on_main(
    owner: ICoreWebView2Controller,
    environment: ICoreWebView2Environment,
    label: String,
    url: tauri::Url,
    rect: ViewRect,
    how: ShowAs,
) {
    let ShowAs {
        navigate,
        hidden,
        clip,
        passive,
        agent,
    } = how;
    let existing = with_pane_mut(&label, |pane| {
        pane.rect = rect;
        pane.clip = clip;
        pane.shown = !hidden;
        let turned = pane.passive != passive;
        pane.passive = passive;
        // A handed-over view is shown again without `agent`: from then on
        // it is the user's pane (the recorder stays).
        pane.agent = agent;
        if navigate && pane.live.is_none() {
            pane.pending = Some(url.clone());
        }
        (pane.live.clone(), pane.instrumented, turned)
    });
    if let Some((live, instrumented, turned)) = existing {
        apply(&label);
        if agent && !instrumented {
            instrument(&label);
        }
        if let Some(live) = live {
            if agent {
                focus_emulation(&label, &live.webview);
            }
            if navigate {
                load(&label, &url);
            } else if turned {
                tell_passive(&label, passive);
            }
        }
        return;
    }
    // SAFETY: the owner's live controller on the main thread. Its parent is
    // wry's container, whose parent is the top-level window.
    // `native_view_show` has answered Ok by now: a view that can't be made
    // tells its page (`crashed`), which would wait on it hidden otherwise.
    let failed = |why: &str| {
        tracing::warn!(%label, why, "pane view: not made");
        notify(&label, json!({"kind": "crashed"}));
    };
    let window = unsafe {
        let mut container = HWND::default();
        if owner.ParentWindow(&mut container).is_err() || container.is_invalid() {
            failed("its owner has no window");
            return;
        }
        match GetParent(container) {
            Ok(window) if !window.is_invalid() => window,
            _ => container,
        }
    };
    let host = match make_host(window) {
        Ok(host) => host,
        Err(error) => {
            failed(&error);
            return;
        }
    };
    let kept = PANES.with(|panes| {
        let Ok(mut panes) = panes.try_borrow_mut() else {
            return false;
        };
        panes.insert(
            label.clone(),
            Pane {
                window,
                owner,
                host,
                live: None,
                rect,
                clip,
                shown: !hidden,
                passive,
                pending: Some(url),
                focused: false,
                link: None,
                crashes: Vec::new(),
                agent,
                instrumented: agent,
                recorder: None,
                cursor: None,
                injections: Injections::default(),
                quiet_until: None,
                focus_emulated: false,
                frame: None,
                awake_until: None,
                resting: false,
                capturing: 0,
            },
        );
        true
    });
    if !kept {
        // The registry is in use further up this stack: no view, and its
        // box goes with it.
        // SAFETY: the window just made, on its own thread.
        let _ = unsafe { DestroyWindow(host) };
        failed("the registry is busy");
        return;
    }
    let key = label.clone();
    let made_for = host.0 as isize;
    let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
        move |status, controller| {
            match (status, controller) {
                (Ok(()), Some(controller)) => {
                    let _ = catch_unwind(AssertUnwindSafe(|| created(key, made_for, controller)));
                }
                (status, _) => {
                    tracing::warn!(label = %key, ?status, "pane view: WebView2 made no controller");
                    // Not a newer view under the same label.
                    if with_pane(&key, |pane| pane.host.0 as isize == made_for) == Some(true) {
                        notify(&key, json!({"kind": "crashed"}));
                    }
                }
            }
            Ok(())
        },
    ));
    // SAFETY: the owner's environment and a window of this thread.
    if let Err(error) = unsafe { environment.CreateCoreWebView2Controller(host, &handler) } {
        tracing::warn!(%label, %error, "pane view: WebView2 refused a controller");
        notify(&label, json!({"kind": "crashed"}));
    }
}

/// Tell the bridge whether the wheel over its page is the owner's, and the
/// view whether a pinch zooms its page (as in a browser; not on an embed
/// card nobody clicked into, whose scroller owns the gestures). Main thread.
fn tell_passive(label: &str, passive: bool) {
    if let Some(live) = live(label) {
        // SAFETY: a live web view's settings on the main thread.
        unsafe {
            if let Ok(s5) = live
                .webview
                .Settings()
                .and_then(|s| s.cast::<ICoreWebView2Settings5>())
            {
                let _ = s5.SetIsPinchZoomEnabled(!passive);
            }
        }
    }
    if let Some(app) = APP.get() {
        fire(app, label, "passive", Value::Bool(passive));
    }
}

/// Move a view (cut to `clip`), or hide it (`None`).
pub(super) fn place(
    owner: &Webview,
    label: String,
    rect: Option<ViewRect>,
    clip: Option<ViewRect>,
    passive: bool,
) -> Result<(), String> {
    owner
        .app_handle()
        .run_on_main_thread(move || {
            let turned = with_pane_mut(&label, |pane| {
                if let Some(rect) = rect {
                    pane.rect = rect;
                }
                pane.clip = clip;
                pane.shown = rect.is_some();
                let turned = pane.passive != passive;
                pane.passive = passive;
                turned && pane.live.is_some()
            });
            if turned.is_none() {
                return;
            }
            let _ = catch_unwind(AssertUnwindSafe(|| apply(&label)));
            if turned == Some(true) {
                tell_passive(&label, passive);
            }
        })
        .map_err(|e| e.to_string())
}

/// Take a view out of its window for good, and its renderer with it.
pub(super) fn close(app: &AppHandle, label: String) {
    let _ = app.run_on_main_thread(move || {
        let Some(pane) = PANES.with(|panes| {
            panes
                .try_borrow_mut()
                .ok()
                .and_then(|mut p| p.remove(&label))
        }) else {
            return;
        };
        // SAFETY: main thread; the registry is no longer borrowed. Closing
        // the controller ends its page and renderer; the window may already
        // be gone with its parent.
        let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
            if let Some(live) = &pane.live {
                let _ = live.controller.Close();
            }
            if !pane.host.is_invalid() {
                let _ = DestroyWindow(pane.host);
            }
            if pane.focused {
                let _ = pane
                    .owner
                    .MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
            }
        }));
    });
}

/// What `native_view_snapshot` answers.
#[derive(Serialize)]
pub(super) struct Snapshot {
    /// Base64 PNG of the visible viewport, at the display's pixel scale.
    png: String,
    /// The viewport in CSS px of the owner's page.
    width: f64,
    height: f64,
}

/// The view's visible viewport, as rendered now.
pub(super) async fn snapshot(app: &AppHandle, label: String) -> Result<Snapshot, String> {
    let key = label.clone();
    let (width, height) = on_main(app, move || {
        with_pane(&key, |pane| (pane.rect.width, pane.rect.height))
            .ok_or_else(|| "no such view".to_string())
    })
    .await?;
    let png = capture(app, &label, json!({"format": "png"})).await?;
    Ok(Snapshot { png, width, height })
}

/// Back, forward, reload or stop.
pub(super) fn nav(app: &AppHandle, label: String, action: NavAction) -> Result<(), String> {
    app.run_on_main_thread(move || {
        let Some(live) = live(&label) else { return };
        let zoom = |up: bool| {
            let mut now = 1.0f64;
            // SAFETY: a live controller on the main thread.
            unsafe {
                let _ = live.controller.ZoomFactor(&mut now);
                let _ = live.controller.SetZoomFactor(super::zoom_step(now, up));
            }
        };
        // SAFETY: navigation calls on a live web view on the main thread.
        unsafe {
            match action {
                NavAction::Back => drop(live.webview.GoBack()),
                NavAction::Forward => drop(live.webview.GoForward()),
                NavAction::Reload => drop(live.webview.Reload()),
                NavAction::Stop => drop(live.webview.Stop()),
                NavAction::ZoomIn => zoom(true),
                NavAction::ZoomOut => zoom(false),
                NavAction::ZoomReset => {
                    let _ = live.controller.SetZoomFactor(1.0);
                    // A pinch, too.
                    cdp_send(
                        &live.webview,
                        "Emulation.resetPageScaleFactor",
                        &json!({}),
                        |_| {},
                    );
                }
            }
        }
    })
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::super::ViewRect;
    use super::{bridge_source, call_expression, layout, protocol_error, px_rect, shot_data};

    fn r(x: f64, y: f64, width: f64, height: f64) -> ViewRect {
        ViewRect {
            x,
            y,
            width,
            height,
        }
    }

    fn sides(r: windows::Win32::Foundation::RECT) -> (i32, i32, i32, i32) {
        (r.left, r.top, r.right, r.bottom)
    }

    #[test]
    fn rects_scale_edge_by_edge() {
        // At 150 % two panes side by side stay flush: 100.5 CSS px is one
        // physical edge for both.
        let left = px_rect(r(0.0, 0.0, 67.0, 10.0), 1.5, (0, 0));
        let right = px_rect(r(67.0, 0.0, 67.0, 10.0), 1.5, (0, 0));
        assert_eq!(left.right, right.left);
        assert_eq!(
            sides(px_rect(r(10.0, 20.0, 100.0, 50.0), 2.0, (3, 4))),
            (23, 44, 223, 144)
        );
    }

    #[test]
    fn a_view_sits_in_its_clip_box() {
        // No clip: the box is the rect, the page fills it.
        let (outer, inner) = layout(r(10.0, 80.0, 400.0, 360.0), None, 34.0, 1.0, (0, 0)).unwrap();
        assert_eq!(sides(outer), (10, 80, 410, 440));
        assert_eq!(sides(inner), (0, 0, 400, 360));
        // Half scrolled out of the top: the box is what is left, and the
        // page starts above it, so its content keeps its place.
        let (outer, inner) = layout(
            r(10.0, 80.0, 400.0, 360.0),
            Some(r(0.0, 200.0, 800.0, 600.0)),
            34.0,
            2.0,
            (0, 0),
        )
        .unwrap();
        assert_eq!(sides(outer), (20, 400, 820, 880));
        assert_eq!(sides(inner), (0, -240, 800, 480));
        // Scrolled out: nothing to show.
        assert!(layout(
            r(10.0, 80.0, 400.0, 360.0),
            Some(r(0.0, 440.0, 800.0, 300.0)),
            34.0,
            1.0,
            (0, 0)
        )
        .is_none());
    }

    #[test]
    fn a_view_never_covers_the_title_row() {
        // A rect from the window's top (whatever the page asked for): the
        // box starts under the 34 px row, the page keeps its place.
        let (outer, inner) = layout(r(500.0, 0.0, 300.0, 200.0), None, 34.0, 1.5, (0, 0)).unwrap();
        assert_eq!(sides(outer), (750, 51, 1200, 300));
        assert_eq!(sides(inner), (0, -51, 450, 249));
        // Wholly in the row: nothing to show.
        assert!(layout(r(500.0, 0.0, 300.0, 30.0), None, 34.0, 1.0, (0, 0)).is_none());
        // The bar hidden (an HTML fullscreen element): the whole rect.
        let (outer, _) = layout(r(500.0, 0.0, 300.0, 200.0), None, 0.0, 1.0, (0, 0)).unwrap();
        assert_eq!(sides(outer), (500, 0, 800, 200));
    }

    #[test]
    fn arguments_are_string_literals_never_code() {
        let source = call_expression(
            "return arg;",
            &[("arg", "\"); alert(1); (\"\u{2028}</script>".to_string())],
        );
        assert!(source.starts_with("(async function (arg) {\nreturn arg;\n})("));
        // The argument is one JSON string: its quote is escaped.
        assert!(source.ends_with("(\"\\\"); alert(1); (\\\"\u{2028}</script>\")"));
    }

    #[test]
    fn the_bridge_runs_in_the_main_frame_with_its_binding() {
        let source = bridge_source();
        assert!(source.starts_with("if (window === window.top) {"));
        assert!(source.contains("globalThis.__chimaeraPanePost"));
        assert!(source.contains("messageHandlers: { chimaeraPaneView:"));
        assert!(source.contains(chimaera_core::PANE_BRIDGE_JS));
    }

    #[test]
    fn a_capture_answer_gives_up_its_image() {
        assert_eq!(
            shot_data(r#"{"data":"iVBORw0KGgo="}"#).as_deref(),
            Some("iVBORw0KGgo=")
        );
        assert_eq!(shot_data("{}"), None);
        assert_eq!(shot_data(""), None);
    }

    #[test]
    fn a_protocol_error_reads_as_its_message() {
        assert_eq!(
            protocol_error(r#"{"code":-32000,"message":"Cannot find context"}"#),
            "Cannot find context"
        );
        assert_eq!(protocol_error("not json"), "not json");
    }
}
