//! Windows half of `native_view_drive`: input into a pane view, evals,
//! screenshots, the rings, the recorder and the agent cursor, all over the
//! view's own DevTools protocol.
//!
//! Input is `Input.dispatchMouseEvent` / `dispatchKeyEvent` / `insertText`
//! on the view's page: the page sees trusted events, and nothing of the
//! desktop moves — no real pointer, no keyboard focus taken from the user,
//! so there is no first responder to put back as on macOS. The page is told
//! to behave as focused (`Emulation.setFocusEmulationEnabled`) so a click
//! into a field fires its focus events while the keyboard stays where the
//! user has it.
//!
//! What differs from the macOS half, and why:
//! - Coordinates are CSS px of the viewport, which is what DevTools input
//!   takes at any page zoom (checked at 150 %): no conversion.
//! - Screenshots are `Page.captureScreenshot`, and a full page is captured
//!   beyond the viewport: the view is never grown.
//! - A script that doesn't parse comes back with the engine's own message,
//!   so there is no second syntax check.
//! - Keys the page leaves unhandled go nowhere: an injected key never
//!   reaches the app's own windows.
//!
//! The same guards hold: a ctrl-click and clipboard chords are refused at
//! parse (`drive::parse`; ctrl+C and ctrl+X too here, where they are the
//! copy chords), and a press that would open a popup `<select>` or a color
//! input is refused, since its list is a window of its own on the user's
//! screen. Paced work stops when the user takes the page over
//! (`drive::PAUSED`).

use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{json, Value};
use tauri::AppHandle;

use super::super::drive::{
    self, Clip, DriveAction, InputKind, KeyStroke, Mods, ShotFormat, Stroke, World,
};
use super::{
    capture, cdp, fire, focus_emulation, instrument, js, live, on_main, uninstrument, wake,
    with_pane, with_pane_mut, JsFail, Realm,
};

/// Between paced key presses.
const KEY_GAP: Duration = Duration::from_millis(12);
/// Between drag steps.
const DRAG_GAP: Duration = Duration::from_millis(16);
/// After an injected action, the bridge's gesture reports are its doing
/// for this long (see `mac/agent.rs`).
const QUIET: Duration = Duration::from_millis(2000);
/// A guard's hit test answers within this, or the press goes ahead.
const GUARD_TIMEOUT: Duration = Duration::from_secs(2);
/// One DevTools call of an action answers within this. A page stuck in a
/// script never acknowledges input.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
const BUSY: &str = "the page didn't answer in time (busy, or still loading)";

/// How the agent cursor looks on a watched pane.
#[derive(Debug, Clone)]
pub(in crate::shell::native_view) struct CursorStyle {
    color: Option<String>,
    label: Option<String>,
}

/// Act on view `label`. Results per `native_view_drive`'s contract.
pub(in crate::shell::native_view) async fn drive(
    app: &AppHandle,
    label: String,
    action: DriveAction,
) -> Result<Value, String> {
    // Letting go is the one action that is not the agent at work.
    if !matches!(action, DriveAction::Uninstrument) {
        let key = label.clone();
        on_main(app, move || {
            wake(&key);
            Ok(())
        })
        .await?;
    }
    match action {
        DriveAction::Eval {
            body,
            args,
            world,
            timeout_ms,
        } => eval(app, label, body, args, world, timeout_ms)
            .await
            .map(|value| json!({ "value": value })),
        DriveAction::Click {
            x,
            y,
            clicks,
            modifiers,
        } => {
            let mods = Mods::of(&modifiers);
            guard_point(app, &label, x, y).await?;
            let kinds = vec![InputKind::Pointer; usize::from(clicks)];
            begin(app, &label, kinds, None).await?;
            cursor_at(app, &label, x, y, true).await;
            let at = Point::new(x, y);
            mouse(app, &label, "mouseMoved", at, 0, 0, mods).await?;
            for n in 1..=u32::from(clicks) {
                mouse(app, &label, "mousePressed", at, 1, n, mods).await?;
                mouse(app, &label, "mouseReleased", at, 0, n, mods).await?;
            }
            Ok(json!({}))
        }
        DriveAction::Move { x, y } => {
            begin(app, &label, Vec::new(), None).await?;
            cursor_at(app, &label, x, y, false).await;
            let at = Point::new(x, y);
            mouse(app, &label, "mouseMoved", at, 0, 0, Mods::default()).await?;
            Ok(json!({}))
        }
        DriveAction::Scroll { x, y, dx, dy } => {
            let wheel = dx != 0.0 || dy != 0.0;
            let kinds = if wheel {
                vec![InputKind::Wheel]
            } else {
                Vec::new()
            };
            begin(app, &label, kinds, None).await?;
            cursor_at(app, &label, x, y, false).await;
            let at = Point::new(x, y);
            mouse(app, &label, "mouseMoved", at, 0, 0, Mods::default()).await?;
            if wheel {
                let params = json!({
                    "type": "mouseWheel",
                    "x": at.x,
                    "y": at.y,
                    // `dy > 0` scrolls the page down, as DevTools' does.
                    "deltaX": dx,
                    "deltaY": dy,
                });
                send(app, &label, "Input.dispatchMouseEvent", params).await?;
            }
            Ok(json!({}))
        }
        DriveAction::Drag { from, to, steps } => drag(app, label, from, to, steps).await,
        DriveAction::Key { key, modifiers } => {
            let stroke = drive::key_stroke(&key, Mods::of(&modifiers))?;
            if drive::may_open_menu(&stroke) {
                guard_focus(app, &label).await?;
            }
            press(app, &label, &stroke, None).await?;
            Ok(json!({}))
        }
        DriveAction::Text {
            text,
            per_key: false,
        } => {
            press(app, &label, &Stroke::Insert(text), None).await?;
            Ok(json!({}))
        }
        DriveAction::Text {
            text,
            per_key: true,
        } => {
            let started = Instant::now();
            for (i, stroke) in drive::strokes(&text).into_iter().enumerate() {
                if i > 0 {
                    tokio::time::sleep(KEY_GAP).await;
                }
                if drive::may_open_menu(&stroke) {
                    guard_focus(app, &label).await?;
                }
                press(app, &label, &stroke, Some(started)).await?;
            }
            Ok(json!({}))
        }
        DriveAction::Screenshot {
            clip,
            full_page,
            max_width,
            format,
            quality,
        } => screenshot(app, label, clip, full_page, max_width, format, quality).await,
        DriveAction::Rings {
            console_since,
            network_since,
        } => {
            let rings = super::call(
                app,
                label,
                "rings",
                json!({"console_since": console_since, "network_since": network_since}),
            )
            .await?;
            if rings.is_object() {
                Ok(rings)
            } else {
                Err("the page's bridge isn't there yet (still loading?)".into())
            }
        }
        DriveAction::Instrument => {
            on_main(app, move || {
                if with_pane(&label, |_| ()).is_none() {
                    return Err("no such view".to_string());
                }
                instrument(&label);
                Ok(json!({}))
            })
            .await
        }
        DriveAction::Uninstrument => {
            on_main(app, move || {
                if with_pane(&label, |_| ()).is_none() {
                    return Err("no such view".to_string());
                }
                uninstrument(&label);
                Ok(json!({}))
            })
            .await
        }
        DriveAction::Cursor {
            show,
            color,
            label: name,
        } => {
            let key = label.clone();
            on_main(app, move || {
                with_pane_mut(&key, |pane| {
                    pane.cursor = show.then(|| CursorStyle {
                        color: color.clone(),
                        label: name.clone(),
                    });
                })
                .ok_or("no such view")?;
                Ok(())
            })
            .await?;
            if !show {
                fire(app, &label, "cursor", Value::Null);
            }
            Ok(json!({}))
        }
    }
}

/// A DevTools call for an action: its answer, or the error as text.
async fn send(
    app: &AppHandle,
    label: &str,
    method: &'static str,
    params: Value,
) -> Result<Value, String> {
    tokio::time::timeout(SEND_TIMEOUT, cdp(app, label, method, params))
        .await
        .map_err(|_| BUSY.to_string())?
        .map_err(JsFail::text)
}

/// Before injected input: note it (and start the quiet window) so the
/// bridge's reports of it are matched, and make the page behave as focused.
/// A paced step of an action that began at `started` is refused once the
/// user has used the page since (take-over).
async fn begin(
    app: &AppHandle,
    label: &str,
    kinds: Vec<InputKind>,
    started: Option<Instant>,
) -> Result<(), String> {
    let label = label.to_string();
    on_main(app, move || {
        let now = Instant::now();
        let paused = with_pane_mut(&label, |pane| {
            if started.is_some_and(|t| pane.injections.user_since(t)) {
                return true;
            }
            pane.injections.drove(now);
            for kind in &kinds {
                pane.injections.push(*kind, now);
            }
            pane.quiet_until = Some(now + QUIET);
            false
        })
        .ok_or("no such view")?;
        if paused {
            return Err(drive::PAUSED.to_string());
        }
        let live = live(&label).ok_or("the view is still starting")?;
        focus_emulation(&label, &live.webview);
        Ok(())
    })
    .await
}

/// The view's page zoom factor (1 when it can't be read).
async fn zoom_factor(app: &AppHandle, label: &str) -> f64 {
    let key = label.to_string();
    on_main(app, move || {
        let live = live(&key).ok_or("no such view")?;
        let mut zoom = 1.0f64;
        // SAFETY: a live controller on the main thread.
        let _ = unsafe { live.controller.ZoomFactor(&mut zoom) };
        Ok(zoom)
    })
    .await
    .ok()
    .filter(|zoom| zoom.is_finite() && *zoom > 0.0)
    .unwrap_or(1.0)
}

/// A viewport point as DevTools input takes it: CSS px, at any page zoom.
#[derive(Debug, Clone, Copy)]
struct Point {
    x: f64,
    y: f64,
}

impl Point {
    fn new(x: f64, y: f64) -> Self {
        Point { x, y }
    }
}

/// DevTools' modifier bitmask: Alt 1, Ctrl 2, Meta 4, Shift 8.
fn modifier_bits(m: Mods) -> u8 {
    u8::from(m.alt) | u8::from(m.ctrl) << 1 | u8::from(m.meta) << 2 | u8::from(m.shift) << 3
}

/// One mouse event: `buttons` is what is held (1 = left) after it.
async fn mouse(
    app: &AppHandle,
    label: &str,
    kind: &'static str,
    at: Point,
    buttons: u8,
    clicks: u32,
    mods: Mods,
) -> Result<(), String> {
    let pressing = kind != "mouseMoved";
    let params = json!({
        "type": kind,
        "x": at.x,
        "y": at.y,
        "button": if pressing || buttons != 0 { "left" } else { "none" },
        "buttons": buttons,
        "clickCount": clicks,
        "modifiers": modifier_bits(mods),
    });
    send(app, label, "Input.dispatchMouseEvent", params)
        .await
        .map(|_| ())
}

/// A drag: press at `from`, `steps` moves 16 ms apart, release at `to`.
async fn drag(
    app: &AppHandle,
    label: String,
    from: [f64; 2],
    to: [f64; 2],
    steps: u16,
) -> Result<Value, String> {
    let [x0, y0] = from;
    let [x1, y1] = to;
    guard_point(app, &label, x0, y0).await?;
    let started = Instant::now();
    begin(app, &label, vec![InputKind::Pointer], None).await?;
    cursor_at(app, &label, x0, y0, false).await;
    let none = Mods::default();
    let start = Point::new(x0, y0);
    mouse(app, &label, "mouseMoved", start, 0, 0, none).await?;
    mouse(app, &label, "mousePressed", start, 1, 1, none).await?;
    let mut moved = Ok(());
    let mut at = (x0, y0);
    for i in 1..=steps {
        tokio::time::sleep(DRAG_GAP).await;
        let f = f64::from(i) / f64::from(steps);
        let (x, y) = (x0 + (x1 - x0) * f, y0 + (y1 - y0) * f);
        moved = match begin(app, &label, Vec::new(), Some(started)).await {
            Ok(()) => {
                cursor_at(app, &label, x, y, false).await;
                mouse(app, &label, "mouseMoved", Point::new(x, y), 1, 0, none).await
            }
            Err(e) => Err(e),
        };
        if moved.is_err() {
            break;
        }
        at = (x, y);
    }
    // Released where the pointer got to, even after a failed or interrupted
    // step, if the view lives.
    let end = Point::new(at.0, at.1);
    let released = mouse(app, &label, "mouseReleased", end, 0, 1, none).await;
    moved.and(released).map(|()| json!({}))
}

// --- keys ---------------------------------------------------------------------------

/// A key as DevTools takes it: the DOM key and code, the Windows virtual
/// key code, and the text it types (US layout).
#[derive(Debug, PartialEq)]
struct KeyDef {
    key: String,
    code: String,
    key_code: u32,
    text: Option<String>,
}

/// The physical key a character sits on (US layout); unknown → ("", 0),
/// which still types through the event's `text`. As the daemon's Chromium
/// engine maps it (`chimaera-server` `agent_browser/chromium.rs`).
fn char_code(ch: char) -> (String, u32) {
    if ch.is_ascii_alphabetic() {
        let up = ch.to_ascii_uppercase();
        return (format!("Key{up}"), up as u32);
    }
    if ch.is_ascii_digit() {
        return (format!("Digit{ch}"), ch as u32);
    }
    let (code, key_code) = match ch {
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
    (code.to_string(), key_code)
}

/// `stroke` (parsed for a US keyboard, `drive::key_stroke`) as a DevTools
/// key.
fn key_def(stroke: &KeyStroke) -> KeyDef {
    let named = |key: &str, code: &str, key_code: u32, text: Option<&str>| KeyDef {
        key: key.to_string(),
        code: code.to_string(),
        key_code,
        text: text.map(str::to_string),
    };
    match drive::named_key(stroke.code) {
        Some("Enter") => named("Enter", "Enter", 13, Some("\r")),
        Some("Tab") => named("Tab", "Tab", 9, None),
        Some("Space") => named(" ", "Space", 32, Some(" ")),
        Some("Backspace") => named("Backspace", "Backspace", 8, None),
        Some("Escape") => named("Escape", "Escape", 27, None),
        Some("Delete") => named("Delete", "Delete", 46, None),
        Some("Home") => named("Home", "Home", 36, None),
        Some("End") => named("End", "End", 35, None),
        Some("PageUp") => named("PageUp", "PageUp", 33, None),
        Some("PageDown") => named("PageDown", "PageDown", 34, None),
        Some("ArrowLeft") => named("ArrowLeft", "ArrowLeft", 37, None),
        Some("ArrowRight") => named("ArrowRight", "ArrowRight", 39, None),
        Some("ArrowUp") => named("ArrowUp", "ArrowUp", 38, None),
        Some("ArrowDown") => named("ArrowDown", "ArrowDown", 40, None),
        _ => {
            // The character with Shift applied, as the page reads `key`.
            let ch = stroke.ignoring.chars().next().unwrap_or(' ');
            let (code, key_code) = char_code(ch);
            KeyDef {
                key: ch.to_string(),
                code,
                key_code,
                text: Some(ch.to_string()),
            }
        }
    }
}

/// keyDown (with its text when it types and no command modifier is held)
/// and keyUp.
fn key_events(def: &KeyDef, mods: Mods) -> [Value; 2] {
    let bits = modifier_bits(mods);
    let text = def
        .text
        .as_deref()
        .filter(|_| !(mods.ctrl || mods.meta || mods.alt));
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
    let up = json!({
        "type": "keyUp",
        "modifiers": bits,
        "key": def.key,
        "code": def.code,
        "windowsVirtualKeyCode": def.key_code,
    });
    [down, up]
}

/// A key press, or text inserted.
async fn press(
    app: &AppHandle,
    label: &str,
    stroke: &Stroke,
    started: Option<Instant>,
) -> Result<(), String> {
    match stroke {
        Stroke::Key(key) => {
            begin(app, label, vec![InputKind::Key], started).await?;
            for event in key_events(&key_def(key), key.mods) {
                send(app, label, "Input.dispatchKeyEvent", event).await?;
            }
        }
        Stroke::Insert(text) => {
            // Fires trusted beforeinput/input, no keydown.
            begin(app, label, Vec::new(), started).await?;
            send(app, label, "Input.insertText", json!({ "text": text })).await?;
        }
    }
    Ok(())
}

// --- guards and the cursor ----------------------------------------------------------

/// The agent world's verdict on a guard script → go on, or the refusal.
async fn guard(app: &AppHandle, label: &str, source: &str, args: String) -> Result<(), String> {
    let run = js(
        app,
        label.to_string(),
        Realm::Agent,
        source.to_string(),
        vec![("__chimaeraArgs", args)],
    );
    match tokio::time::timeout(GUARD_TIMEOUT, run).await {
        Ok(Ok(Some(verdict))) => drive::menu_verdict(&verdict),
        Ok(Err(JsFail::Gone(why))) => Err(why),
        // No document to ask (loading), or no answer: nothing can open a
        // menu from there.
        _ => Ok(()),
    }
}

/// Refuse a press at `(x, y)` that would open a native list or panel.
async fn guard_point(app: &AppHandle, label: &str, x: f64, y: f64) -> Result<(), String> {
    guard(
        app,
        label,
        drive::MENU_AT,
        json!({"x": x, "y": y}).to_string(),
    )
    .await
}

/// Refuse a key that would open the focused popup select's list.
async fn guard_focus(app: &AppHandle, label: &str) -> Result<(), String> {
    guard(app, label, drive::MENU_FOCUSED, "{}".into()).await
}

/// The agent cursor at `(x, y)` (a ripple when `click`), on a view that
/// draws it.
async fn cursor_at(app: &AppHandle, label: &str, x: f64, y: f64, click: bool) {
    let key = label.to_string();
    let style = on_main(app, move || Ok(with_pane(&key, |pane| pane.cursor.clone())))
        .await
        .ok()
        .flatten()
        .flatten();
    if let Some(style) = style {
        let arg =
            json!({"x": x, "y": y, "click": click, "color": style.color, "label": style.label});
        fire(app, label, "cursor", arg);
    }
}

// --- eval ---------------------------------------------------------------------------

async fn eval(
    app: &AppHandle,
    label: String,
    body: String,
    args: Option<Value>,
    world: World,
    timeout_ms: u64,
) -> Result<Value, String> {
    let realm = match world {
        World::Isolated => Realm::Agent,
        World::Page => Realm::Page,
    };
    let params = drive::eval_params(args.as_ref());
    let source = drive::eval_source(&body, &params);
    let args_json = args.map_or_else(|| "{}".to_string(), |a| a.to_string());
    let run = js(
        app,
        label,
        realm,
        source,
        vec![("__chimaeraArgs", args_json)],
    );
    match tokio::time::timeout(Duration::from_millis(timeout_ms), run).await {
        Err(_) => Err(format!("the script did not finish within {timeout_ms} ms")),
        Ok(Ok(Some(text))) => drive::eval_answer(&text),
        Ok(Ok(None)) => Err("the page answered something else".into()),
        Ok(Err(JsFail::Gone(why))) => Err(why),
        // The wrapper catches every throw, so this is a body that doesn't
        // parse (the engine names the error) or a page that went away.
        Ok(Err(JsFail::Script(why))) => Err(cap(why)),
    }
}

fn cap(mut s: String) -> String {
    if s.len() > drive::ERROR_MAX {
        let mut end = drive::ERROR_MAX - 3;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
        s.push('…');
    }
    s
}

// --- screenshots --------------------------------------------------------------------

/// The viewport, the scroll, the document's height and the pixel ratio.
const MEASURE: &str = "return JSON.stringify({\
       w: innerWidth, h: innerHeight, x: scrollX, y: scrollY,\
       dh: Math.max(document.documentElement?.scrollHeight ?? 0, document.body?.scrollHeight ?? 0),\
       dpr: devicePixelRatio });";

/// A screenshot of the viewport (or `clip` of it), or of the page from its
/// top down to `FULL_PAGE_MAX`, at one pixel per CSS px, no wider than
/// `max_width`.
async fn screenshot(
    app: &AppHandle,
    label: String,
    clip: Option<Clip>,
    full_page: bool,
    max_width: u32,
    format: ShotFormat,
    quality: u8,
) -> Result<Value, String> {
    let measure = js(app, label.clone(), Realm::Agent, MEASURE.into(), vec![]);
    let measured = tokio::time::timeout(SEND_TIMEOUT, measure)
        .await
        .map_err(|_| BUSY.to_string())?
        .map_err(JsFail::text)?
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .unwrap_or(Value::Null);
    let num = |k: &str| measured.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    let (width, height) = (num("w").max(1.0), num("h").max(1.0));
    // A full page is its document from the top; the viewport is where the
    // page is scrolled to.
    let (area_height, origin) = if full_page {
        (
            num("dh").max(height).clamp(1.0, drive::FULL_PAGE_MAX),
            (0.0, 0.0),
        )
    } else {
        (height, (num("x"), num("y")))
    };
    let whole = Clip {
        x: 0.0,
        y: 0.0,
        width,
        height: area_height,
    };
    let region = match clip {
        Some(c) => drive::clip_within(c, whole.width, whole.height)
            .ok_or("the clip is outside the page's viewport")?,
        None => whole,
    };
    // The clip's scale multiplies the display's scale but not the page's
    // zoom, and `devicePixelRatio` is the two together.
    let display = Some(num("dpr") / zoom_factor(app, &label).await)
        .filter(|d| d.is_finite() && *d > 0.0)
        .unwrap_or(1.0);
    let px_width = drive::shot_width(region.width, max_width);
    let mut params = json!({
        "format": format.name(),
        "captureBeyondViewport": full_page,
        // The clip is in document CSS px.
        "clip": {
            "x": origin.0 + region.x,
            "y": origin.1 + region.y,
            "width": region.width,
            "height": region.height,
            "scale": px_width / (region.width * display),
        },
    });
    if format == ShotFormat::Jpeg {
        params["quality"] = quality.into();
    }
    let data = capture(app, &label, params).await?;
    let (image_width, image_height) = image_size(&data, format).unwrap_or((
        px_width as u32,
        (region.height * px_width / region.width) as u32,
    ));
    let name = format.name();
    Ok(json!({
        name: data,
        "format": name,
        "width": image_width,
        "height": image_height,
        // Image px per CSS px: divide a point in the image by it to click it.
        "scale": f64::from(image_width) / region.width,
    }))
}

/// The encoded image's real size (PNG's IHDR, JPEG's SOF), from its first
/// bytes only.
fn image_size(b64: &str, format: ShotFormat) -> Option<(u32, u32)> {
    let take = b64.len().min(64 * 1024) / 4 * 4;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64.get(..take)?)
        .ok()?;
    match format {
        ShotFormat::Png => png_size(&bytes),
        ShotFormat::Jpeg => jpeg_size(&bytes),
    }
}

fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.get(..8)? != b"\x89PNG\r\n\x1a\n" || bytes.get(12..16)? != b"IHDR" {
        return None;
    }
    let be = |at: usize| Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    Some((be(16)?, be(20)?))
}

/// Width and height from a JPEG's start-of-frame marker.
fn jpeg_size(bytes: &[u8]) -> Option<(u32, u32)> {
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
            let height = u32::from(u16::from_be_bytes([f[0], f[1]]));
            let width = u32::from(u16::from_be_bytes([f[2], f[3]]));
            return Some((width, height));
        }
        i += 2 + len.max(2);
    }
    None
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::super::drive::{key_stroke, Mods, Stroke};
    use super::{jpeg_size, key_def, key_events, modifier_bits, png_size, KeyDef};

    fn def(key: &str, mods: Mods) -> (KeyDef, Mods) {
        match key_stroke(key, mods).unwrap() {
            Stroke::Key(stroke) => (key_def(&stroke), stroke.mods),
            Stroke::Insert(_) => panic!("{key} is a key"),
        }
    }

    #[test]
    fn keys_become_devtools_keys() {
        let (enter, _) = def("Enter", Mods::default());
        assert_eq!((enter.key.as_str(), enter.key_code), ("Enter", 13));
        assert_eq!(enter.text.as_deref(), Some("\r"));
        let (left, _) = def("ArrowLeft", Mods::default());
        assert_eq!((left.code.as_str(), left.key_code), ("ArrowLeft", 37));
        assert_eq!(left.text, None);
        // A capital is the letter's key with Shift, and types the capital.
        let (a, mods) = def("A", Mods::default());
        assert_eq!(
            (a.key.as_str(), a.code.as_str(), a.key_code),
            ("A", "KeyA", 65)
        );
        assert!(mods.shift);
        let (bang, mods) = def("!", Mods::default());
        assert_eq!((bang.key.as_str(), bang.code.as_str()), ("!", "Digit1"));
        assert!(mods.shift);
    }

    #[test]
    fn a_chord_types_nothing() {
        let ctrl = Mods {
            ctrl: true,
            ..Mods::default()
        };
        let (a, mods) = def("a", ctrl);
        let [down, up] = key_events(&a, mods);
        assert_eq!(down["type"], json!("rawKeyDown"));
        assert_eq!(down["modifiers"], json!(2));
        assert!(down.get("text").is_none());
        assert_eq!(up["type"], json!("keyUp"));
        // A plain key types its text.
        let (b, mods) = def("b", Mods::default());
        let [down, _] = key_events(&b, mods);
        assert_eq!(down["type"], json!("keyDown"));
        assert_eq!(down["text"], json!("b"));
    }

    #[test]
    fn modifiers_are_devtools_bits() {
        let all = Mods {
            shift: true,
            ctrl: true,
            alt: true,
            meta: true,
        };
        assert_eq!(modifier_bits(all), 15);
        assert_eq!(
            modifier_bits(Mods {
                shift: true,
                ..Mods::default()
            }),
            8
        );
    }

    #[test]
    fn image_sizes_come_from_the_header() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend_from_slice(&640u32.to_be_bytes());
        png.extend_from_slice(&480u32.to_be_bytes());
        assert_eq!(png_size(&png), Some((640, 480)));
        assert_eq!(png_size(b"GIF89a"), None);
        // SOI, an APP0 segment, then SOF0: height before width.
        let jpeg = [
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x01,
            0xE0, 0x02, 0x80,
        ];
        assert_eq!(jpeg_size(&jpeg), Some((640, 480)));
        assert_eq!(jpeg_size(&[0xFF, 0xD8, 0x00]), None);
    }
}
