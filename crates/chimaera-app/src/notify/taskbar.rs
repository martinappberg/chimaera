//! Windows: the taskbar's share of what the Dock does on macOS — a badge with
//! the count of agents awaiting approval, and a flash where the Dock bounces.
//!
//! - **The badge is an overlay icon.** Windows has no badge label for a
//!   desktop app's taskbar button (Tauri's `set_badge_count` is a no-op
//!   here); the overlay icon (`ITaskbarList3::SetOverlayIcon`) is the
//!   equivalent. It is drawn here: a red disc with the count in white, "9+"
//!   past nine, at the small-icon size for the window's DPI, and it carries a
//!   description for screen readers ("3 agents awaiting approval").
//! - **Every window's button.** Each top-level window has its own taskbar
//!   button, and an overlay belongs to one button, so every window gets it.
//!   A window's button can come (and come back, when Explorer restarts)
//!   after the count was set, without its overlay: each window is subclassed
//!   to hear Explorer's `TaskbarButtonCreated` and set it again.
//! - **The flash** is `FlashWindowEx` through Tauri's
//!   `request_user_attention`, on the most recently focused window: macOS
//!   bounces one Dock icon, and a grouped taskbar flashes the group.
//!
//! The user can hide every app's overlays (Settings → Personalization →
//! Taskbar → Taskbar behaviors → "Show badges on taskbar apps"); Windows then
//! simply doesn't draw it.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

use tauri::{AppHandle, Manager, WebviewWindow};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject,
    DrawTextW, GdiFlush, SelectObject, SetBkMode, SetTextColor, ANTIALIASED_QUALITY, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DIB_RGB_COLORS, DT_CENTER,
    DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FW_BOLD, HBITMAP, OUT_DEFAULT_PRECIS, TRANSPARENT,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Shell::{
    DefSubclassProc, ITaskbarList3, RemoveWindowSubclass, SetWindowSubclass, TaskbarList,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ChangeWindowMessageFilterEx, CreateIconIndirect, RegisterWindowMessageW, HICON, ICONINFO,
    MSGFLT_ALLOW, SM_CXSMICON, WM_NCDESTROY,
};

/// The count the badge shows, for buttons that appear after it was set.
static COUNT: AtomicUsize = AtomicUsize::new(0);
/// The window subclass that hears `TaskbarButtonCreated` ("CHTB").
const SUBCLASS_ID: usize = 0x4348_5442;
/// The disc: Windows' own critical red (`#C42B1C`), as BGR.
const FILL: [u8; 3] = [0x1C, 0x2B, 0xC4];

/// The badge's text: the count, capped at "9+"; none at zero.
fn label(count: usize) -> Option<String> {
    match count {
        0 => None,
        1..=9 => Some(count.to_string()),
        _ => Some("9+".to_string()),
    }
}

/// What a screen reader says for the badge: the exact count, in the tray's
/// words.
fn description(count: usize) -> String {
    match count {
        1 => "1 agent awaiting approval".to_string(),
        n => format!("{n} agents awaiting approval"),
    }
}

/// The badge shows `count` on every window's taskbar button (cleared at
/// zero). The shell calls this whenever the attention set or the badge
/// setting changes.
pub(crate) fn set_badge(app: &AppHandle, count: usize) {
    COUNT.store(count, Ordering::Relaxed);
    let target = app.clone();
    // The taskbar object and the windows live on the event loop's thread.
    let _ = app.run_on_main_thread(move || {
        let windows: Vec<HWND> = target
            .webview_windows()
            .values()
            .filter_map(|w| w.hwnd().ok())
            .map(|h| HWND(h.0 as _))
            .collect();
        // Re-read: a later call may already have stored a newer count.
        paint(&windows, COUNT.load(Ordering::Relaxed));
    });
}

/// Flash the most recently focused window's taskbar button (not while the
/// user is in that window: Tauri skips a focused, unminimized one).
pub(crate) fn bounce(app: &AppHandle) {
    if let Some(window) = crate::shell::attention_window(app) {
        let _ = window.request_user_attention(Some(tauri::UserAttentionType::Informational));
    }
}

/// After a window is built: give its taskbar button the badge whenever
/// Explorer (re)creates it.
pub(crate) fn install(window: &WebviewWindow) {
    let target = window.clone();
    let _ = window.run_on_main_thread(move || {
        let Ok(hwnd) = target.hwnd() else {
            return;
        };
        let hwnd = HWND(hwnd.0 as _);
        let created = taskbar_created();
        // SAFETY: the window is this thread's own and alive (we hold its
        // handle on the event loop's thread); the subclass removes itself in
        // WM_NCDESTROY.
        unsafe {
            // An elevated app hears a medium-integrity Explorer's broadcast
            // only if it lets the message through.
            let _ = ChangeWindowMessageFilterEx(hwnd, created, MSGFLT_ALLOW, None);
            if !SetWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID, 0).as_bool() {
                tracing::warn!("taskbar badge: the window could not be subclassed");
            }
        }
        // The button may already exist; if not, this is a harmless miss and
        // TaskbarButtonCreated follows.
        let count = COUNT.load(Ordering::Relaxed);
        if count > 0 {
            paint(&[hwnd], count);
        }
    });
}

fn taskbar_created() -> u32 {
    static MSG: OnceLock<u32> = OnceLock::new();
    // SAFETY: a static, NUL-terminated string.
    *MSG.get_or_init(|| unsafe { RegisterWindowMessageW(w!("TaskbarButtonCreated")) })
}

unsafe extern "system" fn subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    if msg == taskbar_created() {
        // A new button carries no overlay.
        let count = COUNT.load(Ordering::Relaxed);
        if count > 0 {
            paint(&[hwnd], count);
        }
    } else if msg == WM_NCDESTROY {
        // SAFETY: removing our own subclass from the window it is on.
        let _ = unsafe { RemoveWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID) };
    }
    // SAFETY: the arguments are the message this subclass was handed.
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

/// The shell's taskbar object, made fresh per use: it is in-process and
/// cheap, and a cached one could outlive an Explorer restart.
fn taskbar() -> Option<ITaskbarList3> {
    // SAFETY: plain COM calls on the event loop's (STA) thread. A thread
    // already initialized answers S_FALSE or RPC_E_CHANGED_MODE, both fine.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let list: ITaskbarList3 = CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER)
            .inspect_err(|e| tracing::debug!("taskbar badge: no taskbar: {e}"))
            .ok()?;
        list.HrInit().ok()?;
        Some(list)
    }
}

/// Set (or clear, at zero) the badge on these windows' taskbar buttons.
fn paint(windows: &[HWND], count: usize) {
    if windows.is_empty() {
        return;
    }
    let Some(list) = taskbar() else {
        return;
    };
    let Some(text) = label(count) else {
        for &hwnd in windows {
            // SAFETY: a null icon clears the overlay; a stale handle fails.
            if let Err(e) = unsafe { list.SetOverlayIcon(hwnd, HICON::default(), PCWSTR::null()) } {
                tracing::debug!("taskbar badge: not cleared: {e}");
            }
        }
        return;
    };
    let description = HSTRING::from(description(count));
    for &hwnd in windows {
        let Some(icon) = cached_icon(&text, small_icon_size(hwnd)) else {
            continue;
        };
        // SAFETY: the icon stays alive in the cache (see [`cached_icon`]).
        if let Err(e) = unsafe { list.SetOverlayIcon(hwnd, icon, &description) } {
            tracing::warn!("taskbar badge: not set: {e}");
        }
    }
}

/// The badge icon for this text and size, drawn once and kept for the
/// process's life. Explorer takes its copy of an overlay icon after the call
/// returns, so one destroyed right away shows nothing (seen live); the
/// cache is bounded: ten labels at the few sizes the monitors use.
fn cached_icon(text: &str, size: i32) -> Option<HICON> {
    thread_local! {
        static ICONS: std::cell::RefCell<Vec<(String, i32, HICON)>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }
    ICONS.with(|icons| {
        let mut icons = icons.borrow_mut();
        if let Some(&(_, _, icon)) = icons.iter().find(|(t, s, _)| t == text && *s == size) {
            return Some(icon);
        }
        let icon = render(text, size)?;
        icons.push((text.to_string(), size, icon));
        Some(icon)
    })
}

/// The overlay's size: the small-icon size at the window's DPI.
fn small_icon_size(hwnd: HWND) -> i32 {
    // SAFETY: both only read metrics; an invalid window answers 0.
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    unsafe { GetSystemMetricsForDpi(SM_CXSMICON, dpi) }.clamp(16, 64)
}

/// The badge for `text` as a `size`-pixel icon.
fn render(text: &str, size: i32) -> Option<HICON> {
    let (glyphs, canvas) = fit_glyphs(text, size)?;
    icon(size, &compose(size, &glyphs, canvas))
}

/// The text's coverage (one byte per pixel of a `canvas`-square), at the
/// largest bold font whose ink fits the disc: two characters get more of its
/// width than one.
fn fit_glyphs(text: &str, size: i32) -> Option<(Vec<u8>, i32)> {
    let canvas = size * 2;
    let max_w = size * if text.chars().count() > 1 { 13 } else { 10 } / 16;
    let max_h = size * 10 / 16;
    let mut px = size;
    while px >= 6 {
        let glyphs = text_coverage(text, canvas, px)?;
        let (l, t, r, b) = ink_box(&glyphs, canvas)?;
        if r - l <= max_w && b - t <= max_h {
            return Some((glyphs, canvas));
        }
        px -= 1;
    }
    None
}

/// White-on-black text drawn by GDI, smoothed, as coverage per pixel.
fn text_coverage(text: &str, canvas: i32, px: i32) -> Option<Vec<u8>> {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    // SAFETY: every GDI object made here is selected out and deleted before
    // returning; `bits` is the DIB's own memory, read while it is alive.
    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return None;
        }
        let mut bits = std::ptr::null_mut();
        let Ok(bitmap) = CreateDIBSection(
            Some(dc),
            &bgra_info(canvas),
            DIB_RGB_COLORS,
            &mut bits,
            None,
            0,
        ) else {
            let _ = DeleteDC(dc);
            return None;
        };
        let old_bitmap = SelectObject(dc, bitmap.into());
        let font = CreateFontW(
            -px,
            0,
            0,
            0,
            FW_BOLD.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            0,
            w!("Segoe UI"),
        );
        let old_font = SelectObject(dc, font.into());
        SetTextColor(dc, COLORREF(0x00FF_FFFF));
        SetBkMode(dc, TRANSPARENT);
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: canvas,
            bottom: canvas,
        };
        DrawTextW(
            dc,
            &mut wide,
            &mut rect,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        let _ = GdiFlush();
        let len = (canvas * canvas * 4) as usize;
        let coverage = std::slice::from_raw_parts(bits as *const u8, len)
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| p[0].max(p[1]).max(p[2]))
            .collect();
        SelectObject(dc, old_font);
        let _ = DeleteObject(font.into());
        SelectObject(dc, old_bitmap);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(dc);
        Some(coverage)
    }
}

/// A top-down 32-bit DIB of `side` pixels square.
fn bgra_info(side: i32) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: side,
            biHeight: -side,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    }
}

/// The inked pixels' bounds `(left, top, right, bottom)`, exclusive; `None`
/// when nothing is inked.
fn ink_box(coverage: &[u8], side: i32) -> Option<(i32, i32, i32, i32)> {
    let mut bounds: Option<(i32, i32, i32, i32)> = None;
    for (i, &c) in coverage.iter().enumerate() {
        if c < 32 {
            continue;
        }
        let (x, y) = (i as i32 % side, i as i32 / side);
        bounds = Some(match bounds {
            None => (x, y, x + 1, y + 1),
            Some((l, t, r, b)) => (l.min(x), t.min(y), r.max(x + 1), b.max(y + 1)),
        });
    }
    bounds
}

/// The badge's pixels (BGRA, straight alpha, top-down): a smooth-edged disc
/// filling the square, the glyphs' ink centred on it in white. The ink is
/// centred by its own bounds, not the font's line box, which sits digits low.
fn compose(size: i32, glyphs: &[u8], canvas: i32) -> Vec<u8> {
    let (dx, dy) = match ink_box(glyphs, canvas) {
        Some((l, t, r, b)) => (l - (size - (r - l)) / 2, t - (size - (b - t)) / 2),
        None => (0, 0),
    };
    let radius = size as f32 / 2.0;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let (fx, fy) = (x as f32 + 0.5 - radius, y as f32 + 0.5 - radius);
            let disc = (radius - (fx * fx + fy * fy).sqrt()).clamp(0.0, 1.0);
            let (gx, gy) = (x + dx, y + dy);
            let ink = if (0..canvas).contains(&gx) && (0..canvas).contains(&gy) {
                f32::from(glyphs[(gy * canvas + gx) as usize]) / 255.0
            } else {
                0.0
            };
            for channel in FILL {
                let c = f32::from(channel) * (1.0 - ink) + 255.0 * ink;
                out.push(c.round() as u8);
            }
            out.push((disc * 255.0).round() as u8);
        }
    }
    out
}

/// An icon from BGRA pixels; its alpha carries the shape, so the mask is
/// blank.
fn icon(size: i32, bgra: &[u8]) -> Option<HICON> {
    // Monochrome rows are WORD-aligned.
    let mask_bits = vec![0u8; (((size + 15) / 16) * 2 * size) as usize];
    // SAFETY: the DIB is `size`² 32-bit pixels, exactly `bgra`'s length; both
    // bitmaps are deleted once the icon has its own copies.
    unsafe {
        let mut bits = std::ptr::null_mut();
        let color: HBITMAP =
            CreateDIBSection(None, &bgra_info(size), DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits.cast::<u8>(), bgra.len());
        let mask = CreateBitmap(size, size, 1, 1, Some(mask_bits.as_ptr().cast()));
        let info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        };
        let icon = CreateIconIndirect(&info);
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        icon.ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_label_caps_at_nine_and_clears_at_zero() {
        assert_eq!(label(0), None);
        assert_eq!(label(1).as_deref(), Some("1"));
        assert_eq!(label(9).as_deref(), Some("9"));
        assert_eq!(label(10).as_deref(), Some("9+"));
        assert_eq!(label(250).as_deref(), Some("9+"));
    }

    #[test]
    fn the_description_says_the_exact_count() {
        assert_eq!(description(1), "1 agent awaiting approval");
        assert_eq!(description(12), "12 agents awaiting approval");
    }

    #[test]
    fn the_ink_is_centred_inside_an_opaque_disc() {
        let size = 16;
        let canvas = 32;
        // A 4×6 block of ink well off-centre on the canvas.
        let mut glyphs = vec![0u8; (canvas * canvas) as usize];
        for y in 20..26 {
            for x in 3..7 {
                glyphs[(y * canvas + x) as usize] = 255;
            }
        }
        let px = compose(size, &glyphs, canvas);
        assert_eq!(px.len(), (size * size * 4) as usize);
        let at = |x: i32, y: i32| &px[((y * size + x) * 4) as usize..][..4];
        // Corners are outside the disc; the middle is opaque.
        assert_eq!(at(0, 0)[3], 0);
        assert_eq!(at(15, 15)[3], 0);
        assert_eq!(at(8, 8)[3], 255);
        // The ink lands at columns 6..10, rows 5..11: white there, the fill
        // just outside.
        assert_eq!(&at(6, 5)[..3], &[255, 255, 255]);
        assert_eq!(&at(9, 10)[..3], &[255, 255, 255]);
        assert_eq!(&at(5, 8)[..3], &FILL);
        assert_eq!(&at(10, 8)[..3], &FILL);
        assert_eq!(&at(8, 4)[..3], &FILL);
        assert_eq!(&at(8, 11)[..3], &FILL);
    }

    #[test]
    fn every_label_renders_at_every_scale() {
        for size in [16, 20, 24, 32] {
            for text in ["1", "7", "9+"] {
                let (glyphs, canvas) = fit_glyphs(text, size).expect("glyphs");
                let (l, t, r, b) = ink_box(&glyphs, canvas).expect("ink");
                assert!(r - l <= size && b - t <= size, "{text} at {size}");
                let icon = render(text, size).expect("icon");
                unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyIcon(icon) }
                    .expect("destroy");
            }
        }
    }
}
