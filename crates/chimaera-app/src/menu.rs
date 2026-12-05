//! Native menu: the shell finally owns the chords a browser reserves.
//! Cmd+W closes the focused VIEW (the web UI decides what that means);
//! Cmd+T / Cmd+Shift+T start sessions; Cmd+Shift+N opens a New Window at Home
//! (or focuses the one unused launcher). Items the page handles are forwarded
//! as a "menu" event to the focused window (see onMenu in native.ts); Reload
//! Window instead runs a fixed script in it (see [`RELOAD_WINDOW_JS`]).
//!
//! On Windows, WebView2 keeps keystrokes from the menu while the page has
//! focus, so the page runs these accelerators itself (`menuChord` in web-ui's
//! keys.ts; a focused terminal keeps Ctrl+W/Ctrl+T). There New Window and Quit
//! carry no accelerator: Ctrl+Shift+N is the page's New Empty Pane, Ctrl+Q
//! belongs to shells (zsh push-line), and Quit is the File menu's item (Alt+F4
//! closes a window, as in VS Code).

use tauri::menu::{MenuBuilder, MenuItem, MenuItemBuilder, PredefinedMenuItem, SubmenuBuilder};
use tauri::{App, AppHandle, Emitter, Manager, WebviewWindow, Wry};

/// Handles to menu items whose enabled state tracks runtime context, so
/// [`sync_settings_enabled`] can toggle them. Managed on the app at install.
pub(crate) struct MenuState {
    /// A daemon page, including Home, can show Settings. The setup wizard cannot.
    settings: MenuItem<Wry>,
}

/// Reload Window's chord. Off macOS, Ctrl+R is the shell's reverse history
/// search (the terminal owns bare Ctrl) and Ctrl+Shift+R is the pinned
/// reference chord, so it takes F5, the platform's reload key. Mirrored in
/// web-ui's keys.ts `APP_MENU`.
#[cfg(target_os = "macos")]
const RELOAD_WINDOW_CHORD: &str = "CmdOrCtrl+R";
#[cfg(not(target_os = "macos"))]
const RELOAD_WINDOW_CHORD: &str = "F5";

/// New Window's and Quit's chords; none on Windows (see the module doc).
/// Mirrored in web-ui's keys.ts `APP_MENU`.
#[cfg(not(windows))]
const NEW_WINDOW_CHORD: Option<&str> = Some("CmdOrCtrl+Shift+N");
#[cfg(windows)]
const NEW_WINDOW_CHORD: Option<&str> = None;
#[cfg(not(windows))]
const QUIT_CHORD: Option<&str> = Some("CmdOrCtrl+Q");
#[cfg(windows)]
const QUIT_CHORD: Option<&str> = None;

/// Reload Window runs in the page, not as a webview reload: the page's gate
/// holds it while unsaved edits or unsent chat drafts would be lost (a native
/// reload skips beforeunload, which wry never prompts for), and the window's
/// layout comes back from its view-state. Script, not a "menu" event: a page
/// whose interface never booted — a failed load, a UI build half-written —
/// has no listener, yet it is exactly the window that needs the reload; the
/// hook (web-ui layout/windowReload.ts) is installed before the app mounts
/// and reloads plainly when there is nothing to hold. A rendered interface
/// without the hook predates this item and may hold edits it cannot report,
/// so it is left alone.
const RELOAD_WINDOW_JS: &str = r#"(() => {
  const reload = window.__chimaeraReloadWindow;
  if (typeof reload === "function") reload();
  else if (!document.getElementById("app")?.hasChildNodes()) location.reload();
})();"#;

pub fn install(app: &App) -> tauri::Result<()> {
    let handle = app.handle();

    // One Settings item, shared between the platform submenus below and the
    // managed handle. Starts disabled; the first focused daemon window
    // enables it (see `sync_settings_enabled`).
    let settings = MenuItemBuilder::with_id("settings", "Settings…")
        .accelerator("CmdOrCtrl+,")
        .enabled(false)
        .build(handle)?;

    // A custom Quit (not the predefined one, which quits without the shell
    // deciding anything) so it routes through `request_quit`: windows with
    // unsaved edits are asked first (shell/unsaved.rs), and the quit intent is
    // flagged so the window set survives for the next launch.
    let quit = MenuItemBuilder::with_id("quit", "Quit Chimaera");
    let quit = match QUIT_CHORD {
        Some(chord) => quit.accelerator(chord),
        None => quit,
    }
    .build(handle)?;

    // The platform convention beside About: an explicit ask that always
    // answers — the page checks the app and its daemon and shows the result,
    // "up to date" included.
    let check_updates =
        MenuItemBuilder::with_id("check-updates", "Check for Updates…").build(handle)?;

    // The application menu (services/hide/show) is a macOS concept; Windows
    // and Linux menubars start at File, where Quit must live instead.
    #[cfg(target_os = "macos")]
    let app_menu = SubmenuBuilder::new(handle, "Chimaera")
        .item(&PredefinedMenuItem::about(handle, None, None)?)
        .item(&check_updates)
        .separator()
        .item(&settings)
        .separator()
        .item(&PredefinedMenuItem::services(handle, None)?)
        .separator()
        .item(&PredefinedMenuItem::hide(handle, None)?)
        .item(&PredefinedMenuItem::hide_others(handle, None)?)
        .item(&PredefinedMenuItem::show_all(handle, None)?)
        .separator()
        .item(&quit)
        .build()?;

    let new_window = MenuItemBuilder::with_id("new-window", "New Window");
    let new_window = match NEW_WINDOW_CHORD {
        Some(chord) => new_window.accelerator(chord),
        None => new_window,
    }
    .build(handle)?;
    let file = SubmenuBuilder::new(handle, "File")
        .item(&new_window)
        .separator()
        .item(
            &MenuItemBuilder::with_id("new-terminal", "New Terminal")
                .accelerator("CmdOrCtrl+T")
                .build(handle)?,
        )
        .item(
            &MenuItemBuilder::with_id("new-agent", "New Agent")
                .accelerator("CmdOrCtrl+Shift+T")
                .build(handle)?,
        )
        .separator()
        .item(
            &MenuItemBuilder::with_id("close-view", "Close View")
                .accelerator("CmdOrCtrl+W")
                .build(handle)?,
        )
        .item(&PredefinedMenuItem::close_window(
            handle,
            Some("Close Window"),
        )?);
    #[cfg(not(target_os = "macos"))]
    let file = file.separator().item(&settings).separator().item(&quit);
    let file = file.build()?;

    let edit = SubmenuBuilder::new(handle, "Edit")
        .item(&PredefinedMenuItem::undo(handle, None)?)
        .item(&PredefinedMenuItem::redo(handle, None)?)
        .separator()
        .item(&PredefinedMenuItem::cut(handle, None)?)
        .item(&PredefinedMenuItem::copy(handle, None)?)
        .item(&PredefinedMenuItem::paste(handle, None)?)
        .item(&PredefinedMenuItem::select_all(handle, None)?)
        .build()?;

    let view = SubmenuBuilder::new(handle, "View")
        .item(
            &MenuItemBuilder::with_id("reload-window", "Reload Window")
                .accelerator(RELOAD_WINDOW_CHORD)
                .build(handle)?,
        )
        .separator()
        .item(&PredefinedMenuItem::fullscreen(handle, None)?)
        .build()?;

    let window = SubmenuBuilder::new(handle, "Window")
        .item(&PredefinedMenuItem::minimize(handle, None)?)
        .item(&PredefinedMenuItem::maximize(handle, None)?);
    #[cfg(target_os = "macos")]
    let window = window
        .separator()
        .item(&PredefinedMenuItem::bring_all_to_front(handle, None)?);
    let window = window.build()?;

    // macOS carries About in the application submenu; Windows/Linux lost it
    // with that submenu, so give them the conventional Help menu — About is
    // the only in-app version display, which bug triage depends on.
    #[cfg(not(target_os = "macos"))]
    let help = SubmenuBuilder::new(handle, "Help")
        .item(&check_updates)
        .separator()
        .item(&PredefinedMenuItem::about(handle, None, None)?)
        .build()?;

    let menu = MenuBuilder::new(handle);
    #[cfg(target_os = "macos")]
    let menu = menu.items(&[&app_menu, &file, &edit, &view, &window]);
    #[cfg(not(target_os = "macos"))]
    let menu = menu.items(&[&file, &edit, &view, &window, &help]);
    let menu = menu.build()?;
    app.set_menu(menu)?;
    // AppKit appends the live window list (titles carry the "(N)" needs-you
    // prefix) to whichever submenu is registered as the app's Windows menu —
    // the conventional way back to one specific, possibly minimized, window.
    #[cfg(target_os = "macos")]
    window.set_as_windows_menu_for_nsapp()?;
    app.manage(MenuState { settings });

    app.on_menu_event(|app: &AppHandle, event| {
        let id = event.id().0.as_str();
        match id {
            "new-window" => {
                let _ = crate::shell::show_local_home(app, None);
            }
            "quit" => crate::shell::request_quit(app),
            "check-updates" => {
                // Any window can answer (home or workspace — the toast lives
                // in both); prefer the focused one. With none open, Home opens
                // and shows an available app update from its own mount-time
                // check; an "up to date" answer needs a window already loaded
                // to land in (events aren't queued for a page still booting).
                let windows = app.webview_windows();
                let target = windows
                    .values()
                    .find(|w| w.is_focused().unwrap_or(false))
                    .or_else(|| windows.values().next());
                match target {
                    Some(window) => {
                        let _ = window.set_focus();
                        let _ = app.emit_to(window.label(), "menu", id);
                    }
                    None => {
                        let _ = crate::shell::show_local_home(app, None);
                    }
                }
            }
            "reload-window" => {
                // Only the focused window.
                if let Some(window) = focused_window(app) {
                    let _ = window.eval(RELOAD_WINDOW_JS);
                }
            }
            "close-view" | "new-terminal" | "new-agent" | "settings" => {
                // The page knows what "close the focused view" / "open settings"
                // means; the shell only knows which window is focused. emit_to,
                // not emit: a broadcast would act in EVERY window.
                if let Some(window) = focused_window(app) {
                    let _ = app.emit_to(window.label(), "menu", id);
                }
            }
            _ => {}
        }
    });
    Ok(())
}

/// The window a menu command acts on: the focused one, if any.
fn focused_window(app: &AppHandle) -> Option<WebviewWindow> {
    app.webview_windows()
        .into_values()
        .find(|w| w.is_focused().unwrap_or(false))
}

/// Enable Settings for a focused daemon page, including Home, which shows it
/// as a full page. A login-node terminal window (no settings surface) stays
/// excluded. Called whenever focus
/// or the focused window's scope changes. Cheap; a no-op before the menu is
/// managed.
pub(crate) fn sync_settings_enabled(app: &AppHandle) {
    if let Some(state) = app.try_state::<MenuState>() {
        let _ = state
            .settings
            .set_enabled(crate::shell::focused_daemon_open(app));
    }
}
