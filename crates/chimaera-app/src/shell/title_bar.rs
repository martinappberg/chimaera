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
//! auto-hidden taskbar waits). WebView2's non-client region support (wry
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
const TITLE_BAR_HEIGHT: f64 = 34.0;
#[cfg(windows)]
const CAPTION_BUTTON_WIDTH: f64 = 46.0;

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

/// After the window is built: the caption buttons' input sink (Windows).
pub(crate) fn install(window: &WebviewWindow) {
    #[cfg(windows)]
    caption::install(window);
    #[cfg(not(windows))]
    let _ = window;
}

/// Help › About: the name, version and build, which bug triage asks for.
/// The native About item did this through muda's dialog; on Windows it had
/// no metadata to show, so it showed nothing.
pub(crate) fn show_about(window: &WebviewWindow) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION};
        let version = window.app_handle().package_info().version.to_string();
        let text = wide(&format!(
            "chimaera\nVersion {version}\nBuild {}",
            chimaera_core::BUILD_ID
        ));
        let title = wide("About chimaera");
        let owner = window.hwnd().map(|h| h.0 as isize).unwrap_or(0);
        // A message box runs its own modal loop: off the event loop's thread,
        // as muda's About does, so the app keeps painting behind it.
        std::thread::spawn(move || unsafe {
            MessageBoxW(
                owner as _,
                text.as_ptr(),
                title.as_ptr(),
                MB_ICONINFORMATION,
            );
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
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// The caption buttons' input sink: a child window over the page's three
/// buttons, above WebView2's window, that draws nothing (layered, with no
/// redirection bitmap) and answers the hit test the way a native caption
/// does. Its non-client mouse messages become the buttons' hover and press
/// state, which the page draws (`caption-buttons` events), and a release over
/// the pressed button posts the system command a native button would.
#[cfg(windows)]
mod caption {
    use std::sync::OnceLock;

    use serde::Serialize;
    use tauri::{AppHandle, Manager, WebviewWindow};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        TrackMouseEvent, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT,
    };
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, GetClientRect, GetWindowLongPtrW, IsZoomed, LoadCursorW,
        PostMessageW, RegisterClassW, SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos,
        CREATESTRUCTW, GWLP_USERDATA, HTCLOSE, HTMAXBUTTON, HTMINBUTTON, HTNOWHERE, HTTOP,
        HWND_TOP, IDC_ARROW, LWA_ALPHA, SC_CLOSE, SC_MAXIMIZE, SC_MINIMIZE, SC_RESTORE, SM_CYFRAME,
        SWP_NOACTIVATE, SWP_NOOWNERZORDER, WM_DPICHANGED, WM_NCCREATE, WM_NCDESTROY, WM_NCHITTEST,
        WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN, WM_NCLBUTTONUP, WM_NCMOUSELEAVE, WM_NCMOUSEMOVE,
        WM_SIZE, WM_SYSCOMMAND, WNDCLASSW, WS_CHILD, WS_CLIPSIBLINGS, WS_EX_LAYERED,
        WS_EX_NOREDIRECTIONBITMAP, WS_VISIBLE,
    };

    use super::{wide, CAPTION_BUTTON_WIDTH, TITLE_BAR_HEIGHT};

    /// The parent subclass that keeps the sink in the top-right corner.
    const SUBCLASS_ID: usize = 0x6368_6d63;

    #[derive(Clone, Copy, PartialEq, Eq, Serialize)]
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
    #[derive(Clone, Copy, PartialEq, Eq, Default, Serialize)]
    struct Shown {
        hover: Option<Button>,
        pressed: Option<Button>,
    }

    struct Sink {
        app: AppHandle,
        label: String,
        parent: HWND,
        shown: Shown,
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

    pub(super) fn install(window: &WebviewWindow) {
        let Ok(parent) = window.hwnd() else {
            return;
        };
        let parent = parent.0 as HWND;
        if !register_class() {
            tracing::debug!("caption buttons: window class not registered");
            return;
        }
        let sink = Box::into_raw(Box::new(Sink {
            app: window.app_handle().clone(),
            label: window.label().to_string(),
            parent,
            shown: Shown::default(),
            tracking: false,
        }));
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_NOREDIRECTIONBITMAP,
                class_name().as_ptr(),
                std::ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS,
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
            // layouts flyout is lost.
            drop(unsafe { Box::from_raw(sink) });
            tracing::warn!(
                error = %std::io::Error::last_os_error(),
                "caption buttons: no input window"
            );
            return;
        }
        unsafe {
            // A layered window is hit-tested only once its attributes are set;
            // with no redirection bitmap it still draws nothing.
            SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
            SetWindowSubclass(parent, Some(parent_proc), SUBCLASS_ID, hwnd as usize);
        }
        place(parent, hwnd);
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
    unsafe fn hit(hwnd: HWND, parent: HWND, lparam: LPARAM) -> u32 {
        let mut at = POINT {
            x: (lparam & 0xffff) as i16 as i32,
            y: ((lparam >> 16) & 0xffff) as i16 as i32,
        };
        let mut rect: RECT = std::mem::zeroed();
        if ScreenToClient(hwnd, &mut at) == 0 || GetClientRect(hwnd, &mut rect) == 0 {
            return HTNOWHERE;
        }
        if IsZoomed(parent) == 0
            && at.y < GetSystemMetricsForDpi(SM_CYFRAME, GetDpiForWindow(parent))
        {
            return HTTOP;
        }
        let width = rect.right.max(1);
        match (at.x.clamp(0, width - 1) * 3) / width {
            0 => HTMINBUTTON,
            1 => HTMAXBUTTON,
            _ => HTCLOSE,
        }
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
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let Some(sink) = sink_of(hwnd) else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };
        match msg {
            WM_NCHITTEST => hit(hwnd, sink.parent, lparam) as LRESULT,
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
                let hover = Button::from_hit(wparam as u32);
                let pressed = sink.shown.pressed.filter(|p| Some(*p) == hover);
                sink.show(Shown { hover, pressed });
                0
            }
            WM_NCMOUSELEAVE => {
                sink.tracking = false;
                sink.show(Shown::default());
                0
            }
            WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK => {
                if wparam as u32 == HTTOP {
                    // The top border's resize belongs to the window itself.
                    PostMessageW(sink.parent, WM_NCLBUTTONDOWN, wparam, lparam);
                    return 0;
                }
                let button = Button::from_hit(wparam as u32);
                sink.show(Shown {
                    hover: button,
                    pressed: button,
                });
                0
            }
            WM_NCLBUTTONUP => {
                let button = Button::from_hit(wparam as u32);
                let pressed = sink.shown.pressed;
                sink.show(Shown {
                    hover: button,
                    pressed: None,
                });
                if pressed.is_some() && pressed == button {
                    // What a native caption button sends: the system command,
                    // posted so it runs after this message. SC_CLOSE becomes
                    // WM_CLOSE, whose CloseRequested asks about unsaved edits.
                    let command = match button {
                        Some(Button::Minimize) => SC_MINIMIZE,
                        Some(Button::Maximize) if IsZoomed(sink.parent) != 0 => SC_RESTORE,
                        Some(Button::Maximize) => SC_MAXIMIZE,
                        _ => SC_CLOSE,
                    };
                    PostMessageW(sink.parent, WM_SYSCOMMAND, command as WPARAM, 0);
                }
                0
            }
            WM_NCDESTROY => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(sink as *mut Sink));
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}
