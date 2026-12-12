//! Pane views: a page shown inside a pane but rendered by a web view of its
//! own, laid over the pane's rectangle.
//!
//! Why: an `<iframe>` runs in its window's web process, on the main thread
//! that also serves chat, terminals and every other pane. A 40 MB report
//! (3.4 M elements) cost that process 1–1.7 GB, pushed it into WebKit's
//! memory-pressure handling (which drops style caches), and from then on an
//! ordinary mouse move restyled the whole report — the window froze, chat
//! included (measured 2026-11-04). A view of its own gets its own web
//! process, so a heavy page can only slow itself down.
//!
//! The page owns layout: it reports the pane's rect (CSS px of the window's
//! web view, which are the window's points) and whether the view is shown;
//! the shell creates, moves, hides and closes. A view belongs to the window
//! web view that asked for it (its owner) and closes with it, and when that
//! page navigates or reloads. The page reaches into a view only through the
//! pane bridge (`chimaera_core::PANE_BRIDGE_JS`): selections, a region's
//! text, focus and chords come back as `native-view` events on the owner;
//! snapshots, the reference pill and back/forward go the other way.
//!
//! macOS (`mac.rs`: a `WKWebView` subview the shell owns) and Windows
//! (`win.rs`: a WebView2 controller the shell owns, in a child window over
//! the pane). Neither is a Tauri web view — see their headers for why. On
//! Linux `native_view_show` refuses and the page keeps its iframe.
//!
//! Security: a view's main frame loads only its owner's daemon origin, under
//! `/raw/` (a ticketed file, served with a sandbox CSP) or `/proxy/` (the
//! browser pane's reverse proxy, path mode), or an app origin of that daemon
//! (`http://<label>.localhost:<the owner's port>`, any path: the app owns
//! them all there). A proxied app's root-form navigation on the daemon
//! origin is put back under its `/proxy/{id}`; a clicked link anywhere else goes to the
//! user's browser through `open_external`'s rules, and a script's own
//! navigation away is just cancelled. The view is not a Tauri web view, so
//! it has no IPC at all. The bridge runs where the page's scripts can't
//! reach it (a WebKit content world; on Windows a DevTools isolated world
//! with a binding only that world has), so a page can't forge what it
//! reports.
//!
//! Agents drive views through `native_view_drive` (the agent browser's app
//! engine, #273): real input, evals, screenshots and the console/network
//! rings, on the calling window's own views only. An agent's own view is
//! shown with `agent` (framed outside the owner's bounds by the page, so
//! WebKit keeps it running at full speed) and carries the page-world
//! recorder (`chimaera_core::PANE_AGENT_JS`). The parsing and the pure rules
//! are `drive.rs`; the native half is `mac/agent.rs` (AppKit events) and
//! `win/agent.rs` (the view's DevTools protocol).
//!
//! The bridge's own rules — what each message means, the take-over and
//! agent-activity drops, the navigation and popup policy, the calls into the
//! bridge — are written once in `bridge.rs`, over a few hooks each platform
//! answers; `mac.rs` and `win.rs` keep the transport and the placement.

use std::collections::HashMap;
use std::sync::Mutex;
#[cfg(any(target_os = "macos", windows, test))]
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::webview::PageLoadEvent;
use tauri::{AppHandle, Manager, Webview};

#[cfg(any(target_os = "macos", windows))]
mod bridge;
mod drive;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(windows)]
mod win;

// The platform half: the same functions on each, and the hooks `bridge.rs`
// names.
#[cfg(target_os = "macos")]
use mac as native;
#[cfg(windows)]
use win as native;

use super::{app_navigation_allowed, daemon_navigation_allowed, lock};

/// What a page asks for: the pane's rect in CSS px.
#[derive(Debug, Clone, Copy, Deserialize)]
pub(super) struct ViewRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl ViewRect {
    fn valid(&self) -> bool {
        [self.x, self.y, self.width, self.height]
            .iter()
            .all(|v| v.is_finite() && v.abs() < 100_000.0)
            && self.width >= 0.0
            && self.height >= 0.0
    }

    #[cfg(any(target_os = "macos", windows, test))]
    fn parts(&self) -> (f64, f64, f64, f64) {
        (self.x, self.y, self.width, self.height)
    }
}

/// The box a view shows through: `rect` cut to `clip` (the visible part of
/// the scroller an embed card sits in), or `None` when nothing of it is
/// left. The page keeps `rect`'s position inside that box, so a card half
/// scrolled out is cropped rather than squeezed or shifted.
#[cfg(any(target_os = "macos", windows, test))]
fn clip_box(rect: ViewRect, clip: Option<ViewRect>) -> Option<ViewRect> {
    let Some(clip) = clip else {
        return Some(rect);
    };
    let x = rect.x.max(clip.x);
    let y = rect.y.max(clip.y);
    let right = (rect.x + rect.width).min(clip.x + clip.width);
    let bottom = (rect.y + rect.height).min(clip.y + clip.height);
    (right - x >= 1.0 && bottom - y >= 1.0).then_some(ViewRect {
        x,
        y,
        width: right - x,
        height: bottom - y,
    })
}

/// One view: whose it is, its page-chosen id, and the URL the page last
/// asked for. In-page navigation leaves the asked-for URL alone, so asking
/// again for the same URL never reloads the view.
struct View {
    owner: String,
    #[cfg(any(target_os = "macos", windows))]
    id: String,
    url: String,
}

/// The views this app holds, by child label.
#[derive(Default)]
pub(super) struct NativeViews {
    views: Mutex<HashMap<String, View>>,
}

/// `(owner label, view id)` of a live view.
#[cfg(any(target_os = "macos", windows))]
fn owner_of(app: &AppHandle, label: &str) -> Option<(String, String)> {
    let views = app.try_state::<NativeViews>()?;
    let views = lock(&views.views);
    views.get(label).map(|v| (v.owner.clone(), v.id.clone()))
}

/// `native_view_nav`'s actions. The zoom steps are the page's own zoom, as
/// ⌘+/⌘−/⌘0 are in a browser (the workbench routes those chords here for an
/// HTML or browser pane); a reset also undoes a trackpad pinch.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum NavAction {
    Back,
    Forward,
    Reload,
    Stop,
    ZoomIn,
    ZoomOut,
    ZoomReset,
}

/// Page zoom levels, as browsers step them.
#[cfg(any(target_os = "macos", windows, test))]
const ZOOM_LEVELS: [f64; 13] = [
    0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0,
];

/// The next zoom level from `current` (`up` or down), clamped to the ends.
/// A level between two steps (a page zoom set elsewhere) moves to the
/// nearest step in that direction.
#[cfg(any(target_os = "macos", windows, test))]
pub(super) fn zoom_step(current: f64, up: bool) -> f64 {
    const EPS: f64 = 1e-3;
    if up {
        ZOOM_LEVELS
            .iter()
            .copied()
            .find(|&z| z > current + EPS)
            .unwrap_or(ZOOM_LEVELS[ZOOM_LEVELS.len() - 1])
    } else {
        ZOOM_LEVELS
            .iter()
            .rev()
            .copied()
            .find(|&z| z < current - EPS)
            .unwrap_or(ZOOM_LEVELS[0])
    }
}

/// What a view does with a main-frame navigation.
#[cfg(any(target_os = "macos", windows, test))]
#[derive(Debug, PartialEq)]
enum Policy {
    Allow,
    /// A proxied app's root-form URL, put back under its prefix.
    Rescue(tauri::Url),
    /// Not for this view: the user's browser, if the user clicked it.
    HandOff(tauri::Url),
}

/// A page-chosen view id: short, label-safe.
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn child_label(owner: &str, id: &str) -> String {
    format!("{owner}--nv-{id}")
}

/// The paths a view may show on its owner's daemon origin.
fn view_path_allowed(url: &tauri::Url) -> bool {
    let path = url.path();
    // `/web/`: a plugin's own page under its grant (web views).
    path.starts_with("/raw/") || path.starts_with("/proxy/") || path.starts_with("/web/")
}

/// `/proxy/{id}` of a proxied app's URL, or `None` for anything else.
#[cfg(any(target_os = "macos", windows, test))]
fn proxy_base(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let path = &rest[rest.find('/')?..];
    let id = path
        .strip_prefix("/proxy/")?
        .split(['/', '?', '#'])
        .next()?;
    (!id.is_empty()).then(|| format!("/proxy/{id}"))
}

/// The pure part of the policy: `same_origin` = `url` is on the owner's
/// daemon origin; `app_origin` = `url` is an app origin of that daemon;
/// `asked` = the URL the page last asked the view for.
#[cfg(any(target_os = "macos", windows, test))]
fn decide(asked: &str, same_origin: bool, app_origin: bool, url: &tauri::Url) -> Policy {
    // The only non-daemon document a view's main frame may hold: its own
    // empty start. A page's `blob:`/`data:` frames are subframes (allowed
    // there); a top-level one would be a script navigating away.
    if url.as_str() == "about:blank" {
        return Policy::Allow;
    }
    if (same_origin && view_path_allowed(url)) || app_origin {
        return Policy::Allow;
    }
    // A proxied app built for `/` navigating its whole document to a
    // root-form path (`/lab/tree/x`) reaches the daemon's own root; the
    // daemon only rescues subresources, so the view puts it back.
    if same_origin {
        if let Some(base) = proxy_base(asked) {
            let mut rescued = url.clone();
            rescued.set_path(&format!("{base}{}", url.path()));
            return Policy::Rescue(rescued);
        }
    }
    Policy::HandOff(url.clone())
}

/// The policy for a main-frame navigation in view `label`.
#[cfg(any(target_os = "macos", windows, test))]
fn main_frame_policy(app: &AppHandle, label: &str, url: &tauri::Url) -> Policy {
    let Some(views) = app.try_state::<NativeViews>() else {
        return Policy::HandOff(url.clone());
    };
    let (owner, asked) = {
        let views = lock(&views.views);
        match views.get(label) {
            Some(view) => (view.owner.clone(), view.url.clone()),
            None => return Policy::HandOff(url.clone()),
        }
    };
    decide(
        &asked,
        daemon_navigation_allowed(app, &owner, url),
        app_navigation_allowed(app, &owner, url),
        url,
    )
}

/// Whether an agent's own view may load `url` in a subframe: inline
/// documents (`about:` incl. srcdoc, `data:`, `blob:`) and the owner's
/// daemon files and proxied apps. Anything else would let an agent frame
/// the open web (`<iframe src=https://…>`) and read it by screenshot; a
/// user's pane keeps letting a page frame what it likes.
#[cfg(any(target_os = "macos", windows, test))]
fn agent_subframe(url: &tauri::Url, same_origin: bool, app_origin: bool) -> bool {
    matches!(url.scheme(), "about" | "data" | "blob")
        || (same_origin && view_path_allowed(url))
        || app_origin
}

/// `agent_subframe` for view `label`, against its owner's origin.
#[cfg(any(target_os = "macos", windows))]
fn agent_subframe_allowed(app: &AppHandle, label: &str, url: &tauri::Url) -> bool {
    let Some(views) = app.try_state::<NativeViews>() else {
        return false;
    };
    let owner = match lock(&views.views).get(label) {
        Some(view) => view.owner.clone(),
        None => return false,
    };
    agent_subframe(
        url,
        daemon_navigation_allowed(app, &owner, url),
        app_navigation_allowed(app, &owner, url),
    )
}

/// A link the user clicked lets that URL out to their browser this long.
#[cfg(any(target_os = "macos", windows, test))]
const LINK_FRESH: Duration = Duration::from_millis(1500);

/// Whether a navigation to `url` may go to the user's browser: it is the
/// link the user clicked at `at` (a trusted click the bridge reported), the
/// same URL bar the fragment, and recent. A script's `a.click()` is a link
/// activation to WebKit too, so this — not `navigationType` — is the gate.
#[cfg(any(target_os = "macos", windows, test))]
fn link_lets_out(href: &str, at: Instant, now: Instant, url: &tauri::Url) -> bool {
    if now.saturating_duration_since(at) >= LINK_FRESH {
        return false;
    }
    href.parse::<tauri::Url>().is_ok_and(|mut h| {
        let mut u = url.clone();
        h.set_fragment(None);
        u.set_fragment(None);
        h == u
    })
}

/// The bridge reports that, while an agent drives a view, are the agent's
/// doing and are dropped: an agent's injected click must not focus a pane,
/// open the user's browser (`link`), close a tab (`key`), take the reference,
/// or send or draft as the user (`page_send`, `page_draft`, `web_act`,
/// `web_reference`). A new user-gesture report kind belongs here.
#[cfg(any(target_os = "macos", windows, test))]
fn agent_driven(kind: &str) -> bool {
    matches!(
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
    )
}

/// A link out of a view: the user's real browser for web URLs (validated
/// the same way as every other rendered link), nothing for the rest.
#[cfg(any(target_os = "macos", windows))]
fn hand_off(url: &tauri::Url) {
    if matches!(url.scheme(), "http" | "https") {
        let _ = super::commands::open_external(url.to_string());
    }
}

/// The owner's own view `id`'s label, if the id is well-formed.
fn own_label(webview: &Webview, id: &str) -> Result<String, String> {
    if !valid_id(id) {
        return Err("bad view request".into());
    }
    Ok(child_label(webview.label(), id))
}

#[cfg(not(any(target_os = "macos", windows)))]
const UNSUPPORTED: &str = "pane views need the macOS or Windows app for now";

/// How a platform's `show` treats a view.
#[cfg(any(target_os = "macos", windows))]
#[derive(Debug, Clone, Copy)]
struct ShowAs {
    /// Load the URL into an existing view (the page asked for a new one).
    navigate: bool,
    /// Keep it hidden (the page reveals it once its document reports in,
    /// so nothing flashes over the loading state).
    hidden: bool,
    /// Cut it to this part of its scroller (an embed card).
    clip: Option<ViewRect>,
    /// The wheel over it goes to the owner page (`Pane::passive`).
    passive: bool,
    /// An agent's own view (`Pane::agent`), with the page-world recorder.
    agent: bool,
}

/// What `native_view_show` answers: the placement options this shell
/// honours. A page that needs `clip`/`passive` (an embed card) checks it:
/// an older shell drops unknown arguments without a word, and a card it
/// laid out uncropped would draw over the window's chrome.
#[derive(Debug, Serialize)]
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
pub(super) struct Shown {
    fit: bool,
}

/// Create the view, or point an existing one at `url` (only when it
/// changed), then place and show it.
// One named field per page-side option: a struct would only rename them.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub(super) fn native_view_show(
    app: AppHandle,
    webview: Webview,
    id: String,
    url: String,
    rect: ViewRect,
    hidden: Option<bool>,
    clip: Option<ViewRect>,
    passive: Option<bool>,
    agent: Option<bool>,
) -> Result<Shown, String> {
    let label = own_label(&webview, &id)?;
    let hidden = hidden.unwrap_or(false);
    // Absent (an older page) = a user's pane.
    let agent = agent.unwrap_or(false);
    if !rect.valid() || clip.is_some_and(|c| !c.valid()) {
        return Err("bad view request".into());
    }
    let owner = webview.label().to_string();
    let parsed = webview
        .url()
        .map_err(|e| e.to_string())?
        .join(&url)
        .map_err(|_| "not a URL".to_string())?;
    let daemon_page =
        daemon_navigation_allowed(&app, &owner, &parsed) && view_path_allowed(&parsed);
    if !daemon_page && !app_navigation_allowed(&app, &owner, &parsed) {
        return Err("a pane view shows only this daemon's files and proxied apps".into());
    }
    tracing::debug!(%label, path = parsed.path(), ?rect, "native view: show");
    let views = app.state::<NativeViews>();
    let previous = lock(&views.views).insert(
        label.clone(),
        View {
            owner,
            #[cfg(any(target_os = "macos", windows))]
            id,
            url: parsed.to_string(),
        },
    );
    let navigate = previous.is_some_and(|v| v.url != parsed.as_str());
    #[cfg(any(target_os = "macos", windows))]
    {
        let shown = native::show(
            &app,
            &webview,
            label.clone(),
            parsed,
            rect,
            ShowAs {
                navigate,
                hidden,
                clip,
                passive: passive.unwrap_or(false),
                agent,
            },
        );
        if shown.is_err() {
            // Never made (the owner is going): no record of a view that
            // doesn't exist.
            lock(&views.views).remove(&label);
        }
        shown.map(|()| Shown { fit: true })
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        lock(&views.views).remove(&label);
        let _ = (navigate, hidden, clip, passive, agent);
        Err(UNSUPPORTED.into())
    }
}

/// Move a view, or hide it (`rect` absent): a parked tab, an overlay that
/// must draw above it, a load still under way. `clip` crops it to the part
/// of its scroller on screen (an embed card); `passive` hands the wheel
/// over it back to the page, so a transcript scrolls past a card instead of
/// sticking in it until the card is clicked.
#[tauri::command]
pub(super) fn native_view_place(
    webview: Webview,
    id: String,
    rect: Option<ViewRect>,
    clip: Option<ViewRect>,
    passive: Option<bool>,
) -> Result<(), String> {
    let label = own_label(&webview, &id)?;
    if rect.is_some_and(|r| !r.valid()) || clip.is_some_and(|c| !c.valid()) {
        return Err("bad view request".into());
    }
    tracing::trace!(%label, ?rect, ?clip, ?passive, "native view: place");
    #[cfg(any(target_os = "macos", windows))]
    {
        native::place(&webview, label, rect, clip, passive.unwrap_or(false))
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (label, rect, clip, passive);
        Ok(())
    }
}

/// Close a view (its tab closed, or the page no longer wants it).
#[tauri::command]
pub(super) fn native_view_close(
    app: AppHandle,
    webview: Webview,
    id: String,
) -> Result<(), String> {
    let label = own_label(&webview, &id)?;
    close_view(&app, &label);
    Ok(())
}

/// The view's visible viewport as a PNG (the area tool draws over it).
#[tauri::command]
pub(super) async fn native_view_snapshot(
    app: AppHandle,
    webview: Webview,
    id: String,
) -> Result<serde_json::Value, String> {
    let label = own_label(&webview, &id)?;
    #[cfg(any(target_os = "macos", windows))]
    {
        let snapshot = native::snapshot(&app, label).await?;
        serde_json::to_value(snapshot).map_err(|e| e.to_string())
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (app, label);
        Err(UNSUPPORTED.into())
    }
}

/// The reference pill the bridge draws by the page's selection (`null`
/// removes it): the page knows the agent and the chord, the bridge doesn't.
#[tauri::command]
pub(super) async fn native_view_chip(
    app: AppHandle,
    webview: Webview,
    id: String,
    chip: Option<serde_json::Value>,
) -> Result<(), String> {
    let label = own_label(&webview, &id)?;
    let chip = chip.unwrap_or(serde_json::Value::Null);
    if chip.to_string().len() > 4096 {
        return Err("bad view request".into());
    }
    #[cfg(any(target_os = "macos", windows))]
    {
        bridge::call(&app, label, "chip", chip).await.map(|_| ())
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (app, label, chip);
        Err(UNSUPPORTED.into())
    }
}

/// A host's word for the page (web/1: its node's data, visibility, the
/// theme): JSON text the bridge hands the page API as a `chimaera:host`
/// event. The page's convenience, like everything it is told.
#[tauri::command]
pub(super) async fn native_view_command(
    app: AppHandle,
    webview: Webview,
    id: String,
    command: String,
) -> Result<(), String> {
    let label = own_label(&webview, &id)?;
    if command.len() > COMMAND_MAX {
        return Err("bad view request".into());
    }
    #[cfg(any(target_os = "macos", windows))]
    {
        bridge::call(&app, label, "command", serde_json::Value::String(command))
            .await
            .map(|_| ())
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (app, label, command);
        Err(UNSUPPORTED.into())
    }
}

/// A host command's JSON: a `web` node's data (64 KiB) with room to spare.
const COMMAND_MAX: usize = 256 * 1024;

/// The visible text inside `rect` (view CSS px), with the page's scroll
/// offsets: the area tool's text and locator.
#[tauri::command]
pub(super) async fn native_view_region(
    app: AppHandle,
    webview: Webview,
    id: String,
    rect: ViewRect,
) -> Result<serde_json::Value, String> {
    let label = own_label(&webview, &id)?;
    if !rect.valid() {
        return Err("bad view request".into());
    }
    let arg =
        serde_json::json!({"x": rect.x, "y": rect.y, "width": rect.width, "height": rect.height});
    #[cfg(any(target_os = "macos", windows))]
    {
        bridge::call(&app, label, "region", arg).await
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (app, label, arg);
        Err(UNSUPPORTED.into())
    }
}

/// Back, forward, reload or stop the view's page.
#[tauri::command]
pub(super) fn native_view_nav(
    app: AppHandle,
    webview: Webview,
    id: String,
    action: NavAction,
) -> Result<(), String> {
    let label = own_label(&webview, &id)?;
    #[cfg(any(target_os = "macos", windows))]
    {
        native::nav(&app, label, action)
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (app, label, action);
        Err(UNSUPPORTED.into())
    }
}

/// Act on a view for an agent: input, eval, screenshot, rings, the
/// recorder, the agent cursor (`drive::DriveAction`). Answers the action's
/// result, or the error as text for the agent to read.
#[tauri::command]
pub(super) async fn native_view_drive(
    app: AppHandle,
    webview: Webview,
    id: String,
    action: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let label = own_label(&webview, &id)?;
    let action = drive::parse(action)?;
    #[cfg(any(target_os = "macos", windows))]
    {
        native::agent_drive(&app, label, action).await
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (app, label, action);
        Err(UNSUPPORTED.into())
    }
}

fn close_view(app: &AppHandle, label: &str) {
    if let Some(views) = app.try_state::<NativeViews>() {
        if lock(&views.views).remove(label).is_none() {
            return;
        }
    }
    tracing::debug!(%label, "native view: close");
    #[cfg(any(target_os = "macos", windows))]
    native::close(app, label.to_string());
}

/// The page's title bar in top-level window `window` came or went (Windows,
/// on the main thread): its views keep out of the title row only while the
/// bar shows, and a placement the page sent around the change was laid out
/// for the other state.
#[cfg(windows)]
pub(super) fn title_bar_changed(window: isize) {
    win::relayout(window);
}

/// Close every view `owner` holds: its page navigated or reloaded (the new
/// page knows nothing of them), or its window is going.
pub(super) fn close_owned(app: &AppHandle, owner: &str) {
    let Some(views) = app.try_state::<NativeViews>() else {
        return;
    };
    let labels: Vec<String> = lock(&views.views)
        .iter()
        .filter(|(_, v)| v.owner == owner)
        .map(|(label, _)| label.clone())
        .collect();
    for label in labels {
        close_view(app, &label);
    }
}

/// The owner page's load hook: a new document starting in the window's own
/// web view drops the old page's views.
pub(super) fn owner_page_load(app: &AppHandle, owner: &str, event: PageLoadEvent) {
    if matches!(event, PageLoadEvent::Started) {
        close_owned(app, owner);
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{
        agent_driven, agent_subframe, child_label, clip_box, decide, link_lets_out, proxy_base,
        valid_id, view_path_allowed, zoom_step, Policy, ViewRect,
    };

    #[test]
    fn an_agents_gestures_never_speak_as_the_user() {
        for kind in [
            "focus",
            "link",
            "key",
            "selection",
            "reference",
            "page_send",
            "page_draft",
            "web_act",
            "web_reference",
        ] {
            assert!(agent_driven(kind), "{kind}");
        }
        // What the page says of itself, whoever drives it.
        for kind in [
            "page",
            "page_size",
            "page_themed",
            "hover",
            "web_status",
            "web_answer",
            "input",
            "wheel",
            "",
        ] {
            assert!(!agent_driven(kind), "{kind}");
        }
    }

    #[test]
    fn zoom_steps_like_a_browser_and_clamps() {
        assert_eq!(zoom_step(1.0, true), 1.1);
        assert_eq!(zoom_step(1.0, false), 0.9);
        assert_eq!(zoom_step(3.0, true), 3.0);
        assert_eq!(zoom_step(0.5, false), 0.5);
        // Between two steps (a pinch, or a zoom set elsewhere): the nearest
        // step that way.
        assert_eq!(zoom_step(1.2, true), 1.25);
        assert_eq!(zoom_step(1.2, false), 1.1);
    }

    fn r(x: f64, y: f64, width: f64, height: f64) -> ViewRect {
        ViewRect {
            x,
            y,
            width,
            height,
        }
    }

    fn parts(v: Option<ViewRect>) -> Option<(f64, f64, f64, f64)> {
        v.map(|v| v.parts())
    }

    #[test]
    fn a_card_is_cropped_to_its_scroller() {
        let card = r(10.0, 80.0, 400.0, 360.0);
        // No clip: the view is the card.
        assert_eq!(parts(clip_box(card, None)), Some(card.parts()));
        // Half scrolled out of the top: only the part still on screen.
        assert_eq!(
            parts(clip_box(card, Some(r(0.0, 200.0, 800.0, 600.0)))),
            Some((10.0, 200.0, 400.0, 240.0))
        );
        // Wholly on screen: unchanged.
        assert_eq!(
            parts(clip_box(card, Some(r(0.0, 0.0, 800.0, 900.0)))),
            Some(card.parts())
        );
        // Scrolled out, or a sliver under a pixel: nothing to show.
        assert_eq!(
            parts(clip_box(card, Some(r(0.0, 440.0, 800.0, 300.0)))),
            None
        );
        assert_eq!(
            parts(clip_box(card, Some(r(0.0, 439.5, 800.0, 300.0)))),
            None
        );
    }

    #[test]
    fn an_agent_view_frames_only_inline_documents_and_its_daemon() {
        let url = |s: &str| -> tauri::Url { s.parse().unwrap() };
        for ok in [
            "about:srcdoc",
            "about:blank",
            "data:text/html,x",
            "blob:http://127.0.0.1:9/1-2",
        ] {
            assert!(agent_subframe(&url(ok), false, false), "{ok}");
        }
        assert!(agent_subframe(
            &url("http://127.0.0.1:9/proxy/p1/w"),
            true,
            false
        ));
        assert!(agent_subframe(
            &url("http://127.0.0.1:9/raw/t-1/f.html"),
            true,
            false
        ));
        assert!(agent_subframe(
            &url("http://a0123456789abcdef01234567.localhost:9/w"),
            false,
            true
        ));
        for bad in [
            ("https://example.com/", false),
            ("http://127.0.0.1:9/api/v1/x", true),
            ("http://127.0.0.1:10/proxy/p1/w", false),
            ("javascript:alert(1)", false),
            ("file:///etc/hosts", false),
        ] {
            assert!(!agent_subframe(&url(bad.0), bad.1, false), "{}", bad.0);
        }
    }

    #[test]
    fn only_the_link_the_user_clicked_goes_out() {
        let url = |s: &str| -> tauri::Url { s.parse().unwrap() };
        let at = Instant::now();
        let soon = at + Duration::from_millis(200);
        let target = url("https://example.com/a?b=1");
        assert!(link_lets_out(
            "https://example.com/a?b=1",
            at,
            soon,
            &target
        ));
        // The fragment doesn't make it another place.
        assert!(link_lets_out(
            "https://example.com/a?b=1#x",
            at,
            soon,
            &target
        ));
        // Anything else — another URL, a stale click, garbage — stays in.
        assert!(!link_lets_out(
            "https://example.com/a?b=2",
            at,
            soon,
            &target
        ));
        assert!(!link_lets_out(
            "https://evil.example/a?b=1",
            at,
            soon,
            &target
        ));
        assert!(!link_lets_out(
            "https://example.com/a?b=1",
            at,
            at + Duration::from_secs(2),
            &target
        ));
        assert!(!link_lets_out("not a url", at, soon, &target));
    }

    #[test]
    fn ids_are_label_safe() {
        assert!(valid_id("html-1"));
        assert!(valid_id("a_B-9"));
        for bad in ["", "a b", "a/b", "a:b", "é", &"x".repeat(65)] {
            assert!(!valid_id(bad), "{bad}");
        }
        assert_eq!(child_label("win-3", "html-1"), "win-3--nv-html-1");
    }

    #[test]
    fn only_files_and_proxied_apps() {
        for ok in [
            "http://127.0.0.1:9/raw/t-1/report.html",
            "http://127.0.0.1:9/proxy/p1/app/",
        ] {
            assert!(view_path_allowed(&ok.parse().unwrap()), "{ok}");
        }
        for bad in [
            "http://127.0.0.1:9/",
            "http://127.0.0.1:9/api/v1/fs/file",
            "http://127.0.0.1:9/download/t-1",
            "http://127.0.0.1:9/rawx/t-1",
        ] {
            assert!(!view_path_allowed(&bad.parse().unwrap()), "{bad}");
        }
    }

    #[test]
    fn a_proxied_apps_base() {
        assert_eq!(
            proxy_base("http://127.0.0.1:9/proxy/p1/lab?x=1").as_deref(),
            Some("/proxy/p1")
        );
        assert_eq!(
            proxy_base("http://127.0.0.1:9/proxy/p2").as_deref(),
            Some("/proxy/p2")
        );
        assert_eq!(proxy_base("http://127.0.0.1:9/raw/t-1/r.html"), None);
        assert_eq!(proxy_base("http://127.0.0.1:9/proxy/"), None);
    }

    #[test]
    fn the_main_frame_policy() {
        let url = |s: &str| -> tauri::Url { s.parse().unwrap() };
        let app = "http://127.0.0.1:9/proxy/p1/lab";
        let report = "http://127.0.0.1:9/raw/t-1/r.html";
        // Its own kind of page stays.
        assert_eq!(
            decide(
                report,
                true,
                false,
                &url("http://127.0.0.1:9/raw/t-1/fig/a.html")
            ),
            Policy::Allow
        );
        assert_eq!(
            decide(app, true, false, &url("http://127.0.0.1:9/proxy/p1/tree")),
            Policy::Allow
        );
        assert_eq!(
            decide(report, false, false, &url("about:blank")),
            Policy::Allow
        );
        assert_eq!(
            decide(report, false, false, &url("data:text/html,x")),
            Policy::HandOff(url("data:text/html,x"))
        );
        // A proxied app's root-form document goes back under its prefix…
        assert_eq!(
            decide(app, true, false, &url("http://127.0.0.1:9/lab/tree/x?y=1")),
            Policy::Rescue(url("http://127.0.0.1:9/proxy/p1/lab/tree/x?y=1"))
        );
        // …a report's does not (it has no app to put it under).
        assert_eq!(
            decide(report, true, false, &url("http://127.0.0.1:9/api/v1/x")),
            Policy::HandOff(url("http://127.0.0.1:9/api/v1/x"))
        );
        // An app origin of the owner's daemon is the app's, any path (its
        // own `/api/v1` included); another app's is followed there.
        let own = "http://a0123456789abcdef01234567.localhost:9/lab";
        for to in [
            "http://a0123456789abcdef01234567.localhost:9/api/v1/x",
            "http://a0123456789abcdef01234567.localhost:9/",
            "http://afedcba9876543210fedcba98.localhost:9/tree",
        ] {
            assert_eq!(decide(own, false, true, &url(to)), Policy::Allow, "{to}");
        }
        // A root-form path on the daemon origin is not an app origin page:
        // the daemon's own, handed out like any link.
        assert_eq!(
            decide(own, true, false, &url("http://127.0.0.1:9/api/v1/x")),
            Policy::HandOff(url("http://127.0.0.1:9/api/v1/x"))
        );
        // The web is never loaded in a view.
        assert_eq!(
            decide(app, false, false, &url("https://example.com/")),
            Policy::HandOff(url("https://example.com/"))
        );
        // Another daemon's origin is not this one's.
        assert_eq!(
            decide(app, false, false, &url("http://127.0.0.1:10/proxy/p1/x")),
            Policy::HandOff(url("http://127.0.0.1:10/proxy/p1/x"))
        );
    }
}
