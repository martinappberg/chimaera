//! The Windows window frame: no native title bar and no menu bar. The page
//! draws one themed row instead (web-ui `layout/WindowTitleBar.svelte`: the
//! app menu behind the chimaera mark, the workspace and its tabs, a drag
//! area, and the minimize / maximize / close buttons).
//!
//! The window stays a real resizable Win32 window: tao keeps `WS_CAPTION`,
//! `WS_SYSMENU`, `WS_SIZEBOX` and the min/max boxes on an undecorated window
//! and only answers `WM_NCCALCSIZE` with a client area that covers the
//! caption, so Aero Snap, Win+arrows, Win+Z, Alt+Space, Alt+F4 and the
//! taskbar's minimize/restore keep working. With the undecorated shadow the
//! left, right and bottom resize borders stay non-client (DWM draws the
//! shadow and Windows 11's rounded corners there), Tauri lays a thin child
//! window over the top edge for the top border, and a maximized window is
//! fitted to the monitor's work area (one pixel short on an edge where an
//! auto-hidden taskbar waits; full screen covers the whole monitor, from a
//! maximized window too: `full_screen`). WebView2's non-client region support (wry
//! turns it on) makes the page's `app-region: drag` areas real captions:
//! drag, double-click to maximize, the system menu on right-click, and
//! dragging to an edge to snap.
//!
//! The snap layouts flyout needs `WM_NCHITTEST` to answer `HTMAXBUTTON`
//! over the maximize button, and the button lies under WebView2's own
//! window, whose hit test the shell cannot answer: [`install`] lays a
//! transparent child window over the three buttons that does (the "drag bar"
//! input sink Windows Terminal uses), and runs the buttons itself.

use tauri::{Manager, WebviewWindow, WebviewWindowBuilder, Wry};

/// The page's title bar metrics, in CSS px: web-ui `layout/windowChrome.ts`
/// (`TITLE_BAR_HEIGHT`, three `CAPTION_BUTTON_WIDTH` buttons).
#[cfg(windows)]
pub(crate) const TITLE_BAR_HEIGHT: f64 = 34.0;
#[cfg(windows)]
const CAPTION_BUTTON_WIDTH: f64 = 46.0;

/// The caption buttons' window in top-level window `parent`, if it has one,
/// and whether it is shown (the page's title bar is). Pane views
/// (`native_view/win.rs`) go just below it, since a view is a window above
/// the page and the corner's input must stay the buttons', and keep out of
/// the row while the bar shows.
#[cfg(windows)]
pub(crate) fn caption_window(parent: isize) -> Option<(isize, bool)> {
    caption::find(parent as windows_sys::Win32::Foundation::HWND).map(|sink| {
        // SAFETY: a window handle just found, read only.
        let shown = unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(sink) };
        (sink as isize, shown != 0)
    })
}

/// A daemon window's builder, styled for the page's own title bar on
/// Windows; unchanged elsewhere. `alias` is the window's appearance host
/// (`None` = local).
pub(crate) fn style<'a, M: Manager<Wry>>(
    app: &tauri::AppHandle,
    builder: WebviewWindowBuilder<'a, Wry, M>,
    alias: Option<&str>,
) -> WebviewWindowBuilder<'a, Wry, M> {
    #[cfg(windows)]
    {
        let builder = builder.decorations(false).shadow(true);
        // The host's last theme background as the web view's own, so a new
        // window is never white for the seconds before its page paints (the
        // page's head script paints the same colour once it runs).
        let rgb = app.try_state::<super::Shell>().and_then(|shell| {
            super::lock(&shell.appearance)
                .get(alias)
                .and_then(|appearance| appearance.first_paint_rgb())
        });
        match rgb {
            Some((r, g, b)) => builder.background_color(tauri::window::Color(r, g, b, 255)),
            None => builder,
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (app, alias);
        builder
    }
}

/// After the window is built: the full-screen frame fix and the caption
/// buttons' input sink (Windows), made on the event loop's thread whichever
/// thread opened the window.
pub(crate) fn install(window: &WebviewWindow) {
    #[cfg(windows)]
    {
        let target = window.clone();
        let installed = window.run_on_main_thread(move || {
            full_screen::install(&target);
            caption::install(&target);
        });
        if let Err(error) = installed {
            tracing::warn!("caption buttons: {error}");
        }
    }
    #[cfg(not(windows))]
    let _ = window;
}

/// The page shows its title bar, or hides it (an HTML fullscreen element, or
/// the bar going away): the caption buttons' window follows (Windows).
pub(crate) fn set_bar_shown(window: &WebviewWindow, shown: bool) {
    #[cfg(windows)]
    {
        let target = window.clone();
        let _ = window.run_on_main_thread(move || caption::set_bar_shown(&target, shown));
    }
    #[cfg(not(windows))]
    let _ = (window, shown);
}

/// A main-frame navigation of a daemon window started or finished (its
/// `on_page_load`, on the event loop's thread).
pub(crate) fn page_load(window: &WebviewWindow, event: tauri::webview::PageLoadEvent) {
    #[cfg(windows)]
    caption::page_load(window, event);
    #[cfg(not(windows))]
    let _ = (window, event);
}

/// Help › About: the name, version and build, which bug triage asks for.
/// The native About item did this through muda's dialog; on Windows it had
/// no metadata to show, so it showed nothing.
pub(crate) fn show_about(window: &WebviewWindow) {
    #[cfg(windows)]
    {
        use std::sync::atomic::{AtomicBool, Ordering};
        use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION};
        let version = window.app_handle().package_info().version.to_string();
        let text = wide(format!(
            "chimaera\nVersion {version}\nBuild {}",
            chimaera_core::BUILD_ID
        ));
        let title = wide("About chimaera");
        let owner = window.hwnd().map(|h| h.0 as isize).unwrap_or(0);
        // One About box at a time, however often a page asks.
        static OPEN: AtomicBool = AtomicBool::new(false);
        if OPEN.swap(true, Ordering::AcqRel) {
            return;
        }
        // A message box runs its own modal loop: off the event loop's thread,
        // as muda's About does, so the app keeps painting behind it.
        std::thread::spawn(move || {
            unsafe {
                MessageBoxW(
                    owner as _,
                    text.as_ptr(),
                    title.as_ptr(),
                    MB_ICONINFORMATION,
                );
            }
            OPEN.store(false, Ordering::Release);
        });
    }
    #[cfg(not(windows))]
    let _ = window;
}

/// Edit menu items: the chord pressed for the focused element, as the native
/// menu's predefined items did on Windows (muda's `EditCommand`), so a
/// terminal copies its selection and an editor undoes its own history. Only
/// into this window while it is the foreground window — synthesized keys go
/// wherever the foreground focus is — and Paste only for a local window: a
/// remote host's page could otherwise read this machine's clipboard on demand.
pub(crate) fn edit_command(window: &WebviewWindow, action: &str) -> Result<(), String> {
    if action == "paste" {
        super::require_local(window.app_handle(), window.label())?;
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            SendInput, INPUT, INPUT_KEYBOARD, KEYEVENTF_KEYUP, VK_A, VK_C, VK_CONTROL, VK_V, VK_X,
            VK_Y, VK_Z,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
        let key = match action {
            "undo" => VK_Z,
            "redo" => VK_Y,
            "cut" => VK_X,
            "copy" => VK_C,
            "paste" => VK_V,
            "select-all" => VK_A,
            _ => return Err(format!("unknown edit command {action}")),
        };
        let own = window.hwnd().map_err(|e| e.to_string())?.0 as isize;
        if unsafe { GetForegroundWindow() } as isize != own {
            return Err("this window is not in front".to_string());
        }
        let press = |vk: u16, up: bool| {
            let mut input: INPUT = unsafe { std::mem::zeroed() };
            input.r#type = INPUT_KEYBOARD;
            input.Anonymous.ki.wVk = vk;
            input.Anonymous.ki.dwFlags = if up { KEYEVENTF_KEYUP } else { 0 };
            input
        };
        let inputs = [
            press(VK_CONTROL, false),
            press(key, false),
            press(key, true),
            press(VK_CONTROL, true),
        ];
        let sent = unsafe {
            SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                std::mem::size_of::<INPUT>() as i32,
            )
        };
        if sent as usize != inputs.len() {
            return Err("the key press was refused".to_string());
        }
        Ok(())
    }
    #[cfg(not(windows))]
    Err(format!("{action} runs from the native menu here"))
}

#[cfg(windows)]
use chimaera_core::win::wide;

/// Full screen fills the whole monitor. tao enters full screen without
/// leaving the maximized state (`WS_MAXIMIZE` stays, and its saved placement
/// is what leaving full screen returns to), and its `WM_NCCALCSIZE` fits any
/// maximized undecorated window to the monitor's work area before it looks
/// at full screen: from a maximized window, full screen would leave the
/// taskbar's band as a dead strip below the page. A full-screen window is the one
/// state in which tao drops the caption style (`WS_OVERLAPPEDWINDOW`), so
/// this subclass, which runs before tao's window procedure, answers the size
/// calculation for such a window itself: no non-client area. Every way in
/// goes through tao's `set_fullscreen` (F11 and View's item, a restore at
/// launch, a page's fullscreen element), so each is covered; leaving puts the
/// caption style back first, and tao's own answer applies again.
#[cfg(windows)]
mod full_screen {
    use tauri::WebviewWindow;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongW, GWL_STYLE, WM_NCCALCSIZE, WM_NCDESTROY, WS_CAPTION,
    };

    const SUBCLASS_ID: usize = 0x6368_6673;

    /// Whether a top-level window with `style` is in tao's full screen: tao
    /// keeps `WS_CAPTION` on every other top-level window, undecorated too.
    pub(super) fn is_full_screen(style: u32) -> bool {
        style & WS_CAPTION == 0
    }

    /// On the event loop's thread only (`title_bar::install` sends it there).
    pub(super) fn install(window: &WebviewWindow) {
        let Ok(hwnd) = window.hwnd() else {
            return;
        };
        // SAFETY: the window's own handle, on the thread that owns it.
        if unsafe { SetWindowSubclass(hwnd.0 as HWND, Some(frame_proc), SUBCLASS_ID, 0) } == 0 {
            tracing::warn!("full screen: the window could not be subclassed");
        }
    }

    unsafe fn style_of(hwnd: HWND) -> u32 {
        GetWindowLongW(hwnd, GWL_STYLE) as u32
    }

    unsafe extern "system" fn frame_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        _data: usize,
    ) -> LRESULT {
        match msg {
            // 0 with the proposed rect untouched: the client area is the
            // whole window, which tao has put on the monitor's full rect.
            WM_NCCALCSIZE if wparam != 0 && is_full_screen(style_of(hwnd)) => 0,
            // comctl32 requires a subclass gone before its window is.
            WM_NCDESTROY => {
                RemoveWindowSubclass(hwnd, Some(frame_proc), SUBCLASS_ID);
                DefSubclassProc(hwnd, msg, wparam, lparam)
            }
            _ => DefSubclassProc(hwnd, msg, wparam, lparam),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::is_full_screen;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            WS_CAPTION, WS_CLIPSIBLINGS, WS_MAXIMIZE, WS_MAXIMIZEBOX, WS_MINIMIZEBOX,
            WS_OVERLAPPEDWINDOW, WS_SIZEBOX, WS_SYSMENU, WS_VISIBLE,
        };

        #[test]
        fn only_a_window_without_its_caption_style_is_full_screen() {
            // tao's undecorated, resizable window, maximized: still framed
            // by tao's own work-area fit.
            let maximized = WS_CAPTION
                | WS_SYSMENU
                | WS_SIZEBOX
                | WS_MAXIMIZEBOX
                | WS_MINIMIZEBOX
                | WS_CLIPSIBLINGS
                | WS_VISIBLE
                | WS_MAXIMIZE;
            assert!(!is_full_screen(maximized));
            assert!(!is_full_screen(maximized & !WS_MAXIMIZE));
            // tao's full screen drops WS_OVERLAPPEDWINDOW and nothing else,
            // so WS_MAXIMIZE stays when it was entered from maximized.
            assert!(is_full_screen(maximized & !WS_OVERLAPPEDWINDOW));
            assert!(is_full_screen(
                maximized & !WS_OVERLAPPEDWINDOW & !WS_MAXIMIZE
            ));
        }
    }
}

/// The caption buttons' input sink: a child window over the page's three
/// buttons, above WebView2's window, that draws nothing (layered, with no
/// redirection bitmap) and answers the hit test the way a native caption
/// does. Its mouse messages become the buttons' hover and press state, which
/// the page draws (`caption-buttons` events), and a release over the pressed
/// button posts the system command a native button would.
///
/// It lives on the event loop's thread whatever thread opened the window:
/// a subclass and a mouse capture only work from the thread that owns the
/// window, and that thread runs the message loop the sink needs. It is shown
/// only while the page says its title bar is (`title_bar_shown`): hidden from
/// each main-frame navigation's start, so a WebView2 error page or an HTML
/// fullscreen element is never under invisible buttons. A page that never
/// shows its bar (the daemon or tunnel is down) gets the native frame back
/// after [`FRAME_FALLBACK`], so the window can still be moved and closed.
#[cfg(windows)]
mod caption {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    use std::time::Duration;

    use serde::Serialize;
    use tauri::webview::PageLoadEvent;
    use tauri::{AppHandle, Manager, WebviewWindow};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{ClientToScreen, ScreenToClient};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetCapture, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TME_NONCLIENT,
        TRACKMOUSEEVENT,
    };
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, FindWindowExW, GetClientRect,
        GetWindowLongPtrW, IsZoomed, LoadCursorW, PostMessageW, RegisterClassW,
        SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, ShowWindow, CREATESTRUCTW,
        GWLP_USERDATA, HTCLOSE, HTMAXBUTTON, HTMINBUTTON, HTNOWHERE, HTTOP, HWND_TOP, IDC_ARROW,
        LWA_ALPHA, SC_CLOSE, SC_MAXIMIZE, SC_MINIMIZE, SC_RESTORE, SM_CYFRAME, SWP_NOACTIVATE,
        SWP_NOOWNERZORDER, SW_HIDE, SW_SHOWNA, WM_CAPTURECHANGED, WM_DPICHANGED, WM_LBUTTONUP,
        WM_MOUSEMOVE, WM_NCCREATE, WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDBLCLK,
        WM_NCLBUTTONDOWN, WM_NCMOUSELEAVE, WM_NCMOUSEMOVE, WM_SIZE, WM_SYSCOMMAND, WNDCLASSW,
        WS_CHILD, WS_CLIPSIBLINGS, WS_EX_LAYERED, WS_EX_NOREDIRECTIONBITMAP,
    };

    use super::{wide, CAPTION_BUTTON_WIDTH, TITLE_BAR_HEIGHT};

    /// The parent subclass that keeps the sink in the top-right corner.
    const SUBCLASS_ID: usize = 0x6368_6d63;

    thread_local! {
        /// Whether the `CreateWindowExW` in flight on this thread reached
        /// `WM_NCCREATE`, which hands the boxed [`Sink`] to the window: from
        /// then on only its `WM_NCDESTROY` frees it, even when the creation
        /// fails after that (Windows still sends `WM_NCDESTROY` then).
        static SINK_ADOPTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// How long after a page finishes loading it may take to show its title
    /// bar before the window gets the native frame (the page loads its title
    /// bar as a chunk of its own, over a tunnel too).
    const FRAME_FALLBACK: Duration = Duration::from_secs(5);

    #[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
    #[serde(rename_all = "lowercase")]
    enum Button {
        Minimize,
        Maximize,
        Close,
    }

    impl Button {
        fn from_hit(hit: u32) -> Option<Self> {
            match hit {
                HTMINBUTTON => Some(Self::Minimize),
                HTMAXBUTTON => Some(Self::Maximize),
                HTCLOSE => Some(Self::Close),
                _ => None,
            }
        }
    }

    /// What the page draws: the button under the pointer, and the one held.
    #[derive(Clone, Copy, PartialEq, Eq, Default, Debug, Serialize)]
    struct Shown {
        hover: Option<Button>,
        pressed: Option<Button>,
    }

    /// A native button's press feel: held while the pointer is over it, let
    /// go (but still held) while it is off, held again when it comes back.
    fn shown_while_held(held: Option<Button>, over: Option<Button>) -> Shown {
        Shown {
            hover: over,
            pressed: held.filter(|button| Some(*button) == over),
        }
    }

    struct Sink {
        app: AppHandle,
        label: String,
        parent: HWND,
        shown: Shown,
        /// The button the mouse went down on, while the sink holds the capture.
        held: Option<Button>,
        tracking: bool,
    }

    impl Sink {
        fn show(&mut self, next: Shown) {
            if next == self.shown {
                return;
            }
            self.shown = next;
            let _ = crate::shell::deliver_to(&self.app, &self.label, "caption-buttons", &next);
        }
    }

    /// Per window: its sink, whether the page shows its title bar, and the
    /// native frame fallback.
    #[derive(Default)]
    struct State {
        sink: Option<isize>,
        bar_shown: bool,
        /// The page has said whether its bar shows since its navigation: a
        /// bar hidden by HTML fullscreen is still a page that has one.
        spoke: bool,
        /// Bumped by each main-frame navigation; a fallback timer acts only
        /// on the navigation it was started for.
        load: u64,
        /// The native frame is on: no page title bar came.
        framed: bool,
    }

    fn states() -> &'static Mutex<HashMap<String, State>> {
        static STATES: OnceLock<Mutex<HashMap<String, State>>> = OnceLock::new();
        STATES.get_or_init(Default::default)
    }

    fn with_state<T>(label: &str, f: impl FnOnce(&mut State) -> T) -> T {
        let mut states = crate::shell::lock(states());
        f(states.entry(label.to_string()).or_default())
    }

    /// `parent`'s sink, a direct child of the window class only it makes.
    pub(super) fn find(parent: HWND) -> Option<HWND> {
        // SAFETY: a lookup among `parent`'s children by a registered class
        // name; a stale `parent` finds nothing.
        let sink = unsafe {
            FindWindowExW(
                parent,
                std::ptr::null_mut(),
                class_name().as_ptr(),
                std::ptr::null(),
            )
        };
        (!sink.is_null()).then_some(sink)
    }

    fn class_name() -> &'static [u16] {
        static NAME: OnceLock<Vec<u16>> = OnceLock::new();
        NAME.get_or_init(|| wide("ChimaeraCaptionButtons"))
    }

    fn register_class() -> bool {
        static REGISTERED: OnceLock<bool> = OnceLock::new();
        *REGISTERED.get_or_init(|| unsafe {
            let class = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(sink_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: GetModuleHandleW(std::ptr::null()),
                hIcon: std::ptr::null_mut(),
                hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: class_name().as_ptr(),
            };
            RegisterClassW(&class) != 0
        })
    }

    /// Create the window's sink, hidden until the page shows its title bar.
    /// On the event loop's thread only (`title_bar::install` sends it there).
    pub(super) fn install(window: &WebviewWindow) {
        let Ok(parent) = window.hwnd() else {
            return;
        };
        let parent = parent.0 as HWND;
        if !register_class() {
            tracing::warn!("caption buttons: window class not registered");
            return;
        }
        let sink = Box::into_raw(Box::new(Sink {
            app: window.app_handle().clone(),
            label: window.label().to_string(),
            parent,
            shown: Shown::default(),
            held: None,
            tracking: false,
        }));
        SINK_ADOPTED.with(|adopted| adopted.set(false));
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_NOREDIRECTIONBITMAP,
                class_name().as_ptr(),
                std::ptr::null(),
                WS_CHILD | WS_CLIPSIBLINGS,
                0,
                0,
                0,
                0,
                parent,
                std::ptr::null_mut(),
                GetModuleHandleW(std::ptr::null()),
                sink.cast(),
            )
        };
        if hwnd.is_null() {
            // The page's own buttons still work by click; only the snap
            // layouts flyout is lost. A creation that failed after
            // WM_NCCREATE already freed the sink in WM_NCDESTROY.
            if !SINK_ADOPTED.with(|adopted| adopted.get()) {
                drop(unsafe { Box::from_raw(sink) });
            }
            tracing::warn!(
                error = %std::io::Error::last_os_error(),
                "caption buttons: no input window"
            );
            return;
        }
        // A layered window is hit-tested only once its attributes are set;
        // with no redirection bitmap it still draws nothing.
        unsafe { SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA) };
        // Without the subclass the sink would stay where it was first placed
        // while the window resizes, over the page's content.
        if unsafe { SetWindowSubclass(parent, Some(parent_proc), SUBCLASS_ID, hwnd as usize) } == 0
        {
            tracing::warn!("caption buttons: the window could not be subclassed");
            unsafe { DestroyWindow(hwnd) };
            return;
        }
        place(parent, hwnd);
        let shown = with_state(window.label(), |state| {
            state.sink = Some(hwnd as isize);
            state.bar_shown
        });
        set_visible(hwnd, parent, shown);
    }

    fn set_visible(sink: HWND, parent: HWND, visible: bool) {
        if visible {
            place(parent, sink);
        }
        unsafe { ShowWindow(sink, if visible { SW_SHOWNA } else { SW_HIDE }) };
    }

    /// The page shows or hides its title bar (on the event loop's thread).
    pub(super) fn set_bar_shown(window: &WebviewWindow, shown: bool) {
        let (sink, unframe) = with_state(window.label(), |state| {
            state.bar_shown = shown;
            state.spoke = true;
            let unframe = shown && state.framed;
            if unframe {
                state.framed = false;
            }
            (state.sink, unframe)
        });
        if unframe {
            let _ = window.set_decorations(false);
        }
        if let (Some(sink), Ok(parent)) = (sink, window.hwnd()) {
            set_visible(sink as HWND, parent.0 as HWND, shown);
            crate::shell::native_view::title_bar_changed(parent.0 as isize);
        }
    }

    /// A main-frame navigation started or finished (on the event loop's
    /// thread). A new document has no title bar until it says so; one that
    /// never does gets the native frame.
    pub(super) fn page_load(window: &WebviewWindow, event: PageLoadEvent) {
        match event {
            PageLoadEvent::Started => {
                let sink = with_state(window.label(), |state| {
                    state.load += 1;
                    state.bar_shown = false;
                    state.spoke = false;
                    state.sink
                });
                if let (Some(sink), Ok(parent)) = (sink, window.hwnd()) {
                    set_visible(sink as HWND, parent.0 as HWND, false);
                }
            }
            PageLoadEvent::Finished => {
                let load = with_state(window.label(), |state| state.load);
                let window = window.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(FRAME_FALLBACK).await;
                    let target = window.clone();
                    let _ = window.run_on_main_thread(move || {
                        let frame = with_state(target.label(), |state| {
                            let frame = state.load == load && !state.spoke && !state.framed;
                            if frame {
                                state.framed = true;
                            }
                            frame
                        });
                        if frame {
                            tracing::info!(
                                window = target.label(),
                                "no title bar from the page: native frame"
                            );
                            let _ = target.set_decorations(true);
                        }
                    });
                });
            }
        }
    }

    /// The buttons' rect in the parent's client area: the top-right corner,
    /// at the page's metrics times the window's scale.
    fn place(parent: HWND, sink: HWND) {
        unsafe {
            let mut client: RECT = std::mem::zeroed();
            if GetClientRect(parent, &mut client) == 0 {
                return;
            }
            let scale = f64::from(GetDpiForWindow(parent).max(96)) / 96.0;
            let width = (CAPTION_BUTTON_WIDTH * 3.0 * scale).round() as i32;
            let height = (TITLE_BAR_HEIGHT * scale).round() as i32;
            // Above WebView2's window and Tauri's top-edge resize strip, which
            // both re-raise themselves on resize.
            SetWindowPos(
                sink,
                HWND_TOP,
                client.right - width,
                0,
                width,
                height,
                SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
        }
    }

    unsafe extern "system" fn parent_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        sink: usize,
    ) -> LRESULT {
        // The next handler first: wry sizes WebView2's window and Tauri raises
        // its resize strip on WM_SIZE; the sink goes back on top after them.
        let result = DefSubclassProc(hwnd, msg, wparam, lparam);
        match msg {
            WM_SIZE | WM_DPICHANGED => place(hwnd, sink as HWND),
            // comctl32 requires a subclass gone before its window is.
            WM_NCDESTROY => {
                RemoveWindowSubclass(hwnd, Some(parent_proc), SUBCLASS_ID);
            }
            _ => {}
        }
        result
    }

    unsafe fn sink_of(hwnd: HWND) -> Option<&'static mut Sink> {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Sink;
        ptr.as_mut()
    }

    /// The caption part under a screen point: a button, or the top resize
    /// border above them while the window is restored, as a native caption.
    unsafe fn hit_at(hwnd: HWND, parent: HWND, screen: POINT) -> u32 {
        let mut at = screen;
        let mut rect: RECT = std::mem::zeroed();
        if ScreenToClient(hwnd, &mut at) == 0 || GetClientRect(hwnd, &mut rect) == 0 {
            return HTNOWHERE;
        }
        if at.x < 0 || at.y < 0 || at.x >= rect.right || at.y >= rect.bottom {
            return HTNOWHERE;
        }
        if IsZoomed(parent) == 0
            && at.y < GetSystemMetricsForDpi(SM_CYFRAME, GetDpiForWindow(parent))
        {
            return HTTOP;
        }
        let width = rect.right.max(1);
        match (at.x * 3) / width {
            0 => HTMINBUTTON,
            1 => HTMAXBUTTON,
            _ => HTCLOSE,
        }
    }

    fn point(lparam: LPARAM) -> POINT {
        POINT {
            x: (lparam & 0xffff) as i16 as i32,
            y: ((lparam >> 16) & 0xffff) as i16 as i32,
        }
    }

    /// The button under a client-area point of the sink (mouse messages
    /// while it holds the capture come in its client coordinates).
    unsafe fn button_at_client(hwnd: HWND, parent: HWND, lparam: LPARAM) -> Option<Button> {
        let mut at = point(lparam);
        if ClientToScreen(hwnd, &mut at) == 0 {
            return None;
        }
        Button::from_hit(hit_at(hwnd, parent, at))
    }

    unsafe extern "system" fn sink_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_NCCREATE {
            let create = &*(lparam as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
            SINK_ADOPTED.with(|adopted| adopted.set(true));
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let Some(sink) = sink_of(hwnd) else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };
        match msg {
            WM_NCHITTEST => hit_at(hwnd, sink.parent, point(lparam)) as LRESULT,
            WM_NCMOUSEMOVE => {
                if !sink.tracking {
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE | TME_NONCLIENT,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    sink.tracking = TrackMouseEvent(&mut track) != 0;
                }
                sink.show(shown_while_held(sink.held, Button::from_hit(wparam as u32)));
                0
            }
            WM_NCMOUSELEAVE => {
                sink.tracking = false;
                // Off the buttons with the mouse down: the capture's moves
                // carry the press on.
                if GetCapture() != hwnd {
                    sink.show(Shown::default());
                }
                0
            }
            WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK => {
                if wparam as u32 == HTTOP {
                    // The top border's resize, and its double-click (which
                    // maximizes vertically), belong to the window itself.
                    PostMessageW(sink.parent, msg, wparam, lparam);
                    return 0;
                }
                let button = Button::from_hit(wparam as u32);
                if button.is_some() {
                    // A native button's capture: the press follows the pointer
                    // off the button and back until the mouse comes up.
                    sink.held = button;
                    SetCapture(hwnd);
                }
                sink.show(shown_while_held(button, button));
                0
            }
            WM_MOUSEMOVE if GetCapture() == hwnd => {
                let over = button_at_client(hwnd, sink.parent, lparam);
                sink.show(shown_while_held(sink.held, over));
                0
            }
            WM_LBUTTONUP if GetCapture() == hwnd => {
                let over = button_at_client(hwnd, sink.parent, lparam);
                let held = sink.held.take();
                ReleaseCapture();
                sink.show(Shown {
                    hover: over,
                    pressed: None,
                });
                if held.is_some() && held == over {
                    // What a native caption button sends: the system command,
                    // posted so it runs after this message. SC_CLOSE becomes
                    // WM_CLOSE, whose CloseRequested asks about unsaved edits.
                    let command = match held {
                        Some(Button::Minimize) => SC_MINIMIZE,
                        Some(Button::Maximize) if IsZoomed(sink.parent) != 0 => SC_RESTORE,
                        Some(Button::Maximize) => SC_MAXIMIZE,
                        _ => SC_CLOSE,
                    };
                    PostMessageW(sink.parent, WM_SYSCOMMAND, command as WPARAM, 0);
                }
                0
            }
            WM_CAPTURECHANGED => {
                // The capture went elsewhere (a window came up, Escape): no
                // press survives it.
                if sink.held.take().is_some() {
                    sink.show(Shown::default());
                }
                0
            }
            WM_NCDESTROY => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let sink = Box::from_raw(sink as *mut Sink);
                crate::shell::lock(states()).remove(&sink.label);
                drop(sink);
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_press_follows_the_pointer_off_its_button_and_back() {
            let held = Some(Button::Close);
            assert_eq!(
                shown_while_held(held, held),
                Shown {
                    hover: held,
                    pressed: held
                }
            );
            // Off the button (or onto another): let go, still held.
            assert_eq!(shown_while_held(held, None), Shown::default());
            assert_eq!(
                shown_while_held(held, Some(Button::Minimize)),
                Shown {
                    hover: Some(Button::Minimize),
                    pressed: None
                }
            );
            // Back on it: pressed again.
            assert_eq!(shown_while_held(held, held).pressed, held);
            // Nothing held: hover only.
            assert_eq!(shown_while_held(None, held).pressed, None);
        }
    }
}
