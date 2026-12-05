//! The app menu: the shell finally owns the chords a browser reserves.
//! Cmd+W closes the focused VIEW (the web UI decides what that means);
//! Cmd+T / Cmd+Shift+T start sessions; Cmd+Shift+N opens a New Window at Home
//! (or focuses the one unused launcher). Items the page handles are forwarded
//! as a "menu" event to the focused window (see onMenu in native.ts); Reload
//! Window instead runs a fixed script in it (see [`RELOAD_WINDOW_JS`]).
//!
//! On Windows there is no native menu bar: the window has no native title
//! bar either, and the page draws its own (web-ui layout/WindowTitleBar), whose
//! chimaera mark opens the same File/Edit/View/Window/Help menu in HTML.
//! WebView2 keeps keystrokes from a native menu while the page has focus, so
//! the page runs the accelerators itself (`menuChord` in web-ui's keys.ts; a
//! focused terminal keeps Ctrl+W/Ctrl+T). The page runs its own items
//! directly; each shell-owned item comes back here through the `menu_action`
//! command ([`run_for_window`]) into [`run`], the handler the native menu
//! event calls elsewhere. New Window and Quit carry no accelerator there:
//! Ctrl+Shift+N is the page's New Empty Pane, Ctrl+Q belongs to shells (zsh
//! push-line), and Quit is the File menu's item (Alt+F4 closes a window, as
//! in VS Code).

use tauri::{App, AppHandle, Emitter, Manager, WebviewWindow};

#[cfg(not(windows))]
use tauri::menu::{MenuBuilder, MenuItem, MenuItemBuilder, PredefinedMenuItem, SubmenuBuilder};
#[cfg(not(windows))]
use tauri::Wry;

/// Handles to menu items whose enabled state tracks runtime context, so
/// [`sync_settings_enabled`] can toggle them. Managed on the app at install.
#[cfg(not(windows))]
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
#[cfg(all(not(target_os = "macos"), not(windows)))]
const RELOAD_WINDOW_CHORD: &str = "F5";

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
    #[cfg(not(windows))]
    install_menu_bar(app)?;
    // Registered on Windows too: the tray's items reach this global handler
    // as well as their own (its "quit" lands here; `request_quit` runs once).
    app.on_menu_event(|app: &AppHandle, event| {
        run(app, focused_window(app), event.id().0.as_str());
    });
    Ok(())
}

#[cfg(not(windows))]
fn install_menu_bar(app: &App) -> tauri::Result<()> {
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
    let quit = MenuItemBuilder::with_id("quit", "Quit Chimaera")
        .accelerator("CmdOrCtrl+Q")
        .build(handle)?;

    // The platform convention beside About: an explicit ask that always
    // answers — the page checks the app and its daemon and shows the result,
    // "up to date" included.
    let check_updates =
        MenuItemBuilder::with_id("check-updates", "Check for Updates…").build(handle)?;

    // The application menu (services/hide/show) is a macOS concept; Linux
    // menubars start at File, where Quit must live instead.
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

    let file = SubmenuBuilder::new(handle, "File")
        .item(
            &MenuItemBuilder::with_id("new-window", "New Window")
                .accelerator("CmdOrCtrl+Shift+N")
                .build(handle)?,
        )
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

    // macOS carries About in the application submenu; Linux lost it with that
    // submenu, so give it the conventional Help menu — About is the only
    // in-app version display, which bug triage depends on.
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
    Ok(())
}

/// Run a menu item for `target`, the window it acts on (the focused one for
/// a native menu click; the calling window for the Windows title bar's menu).
pub(crate) fn run(app: &AppHandle, target: Option<WebviewWindow>, id: &str) {
    match id {
        "new-window" => {
            let _ = crate::shell::show_local_home(app, None);
        }
        "quit" => crate::shell::request_quit(app),
        "check-updates" => {
            // Any window can answer (home or workspace — the toast lives
            // in both); prefer the target. With none open, Home opens
            // and shows an available app update from its own mount-time
            // check; an "up to date" answer needs a window already loaded
            // to land in (events aren't queued for a page still booting).
            let target = target.or_else(|| app.webview_windows().into_values().next());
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
            // Only the target window.
            if let Some(window) = target {
                let _ = window.eval(RELOAD_WINDOW_JS);
            }
        }
        "close-view" | "new-terminal" | "new-agent" | "settings" => {
            // The page knows what "close the focused view" / "open settings"
            // means; the shell only knows which window is the target. emit_to,
            // not emit: a broadcast would act in EVERY window.
            if let Some(window) = target {
                let _ = app.emit_to(window.label(), "menu", id);
            }
        }
        _ => {}
    }
}

/// The Windows title bar's menu and window buttons: run `action` for the
/// window that asked. Shell items go through [`run`], exactly as a native menu
/// click does elsewhere; the rest are what the native menu's predefined items
/// did on Windows (muda's `run_predefined`), done for this window only.
pub(crate) fn run_for_window(window: &WebviewWindow, action: &str) -> Result<(), String> {
    let app = window.app_handle();
    match action {
        // Beyond the calling window: Quit ends every window and New Window
        // opens this computer's Home. A native menu click was the person's
        // own; a page asking for it is a local page only, as the comparable
        // commands are (`begin_update`, `reveal_in_file_manager`): another
        // host's page could otherwise quit the app or open windows at will.
        "new-window" | "quit" => {
            crate::shell::require_local(app, window.label())?;
            run(app, Some(window.clone()), action);
            Ok(())
        }
        // The calling window's own: Check for Updates answers in it (any
        // window may ask, as `check_app_update`), Reload Window reloads it.
        "check-updates" | "reload-window" => {
            run(app, Some(window.clone()), action);
            Ok(())
        }
        // A close request like the native button's: `CloseRequested` runs, so
        // a window holding unsaved edits asks first (shell/unsaved.rs).
        "close-window" => window.close().map_err(|e| e.to_string()),
        "minimize" => window.minimize().map_err(|e| e.to_string()),
        // The menu's Maximize maximizes, as the native item does.
        "maximize" => window.maximize().map_err(|e| e.to_string()),
        // The title bar's button and a double-click toggle.
        "toggle-maximize" => {
            if window.is_maximized().unwrap_or(false) {
                window.unmaximize().map_err(|e| e.to_string())
            } else {
                window.maximize().map_err(|e| e.to_string())
            }
        }
        // One About box at a time (`show_about`).
        "about" => {
            crate::shell::title_bar::show_about(window);
            Ok(())
        }
        "undo" | "redo" | "cut" | "copy" | "paste" | "select-all" => {
            crate::shell::title_bar::edit_command(window, action)
        }
        _ => Err(format!("unknown menu action {action}")),
    }
}

/// The window a menu command acts on: the focused one, if any.
fn focused_window(app: &AppHandle) -> Option<WebviewWindow> {
    app.webview_windows()
        .into_values()
        .find(|w| w.is_focused().unwrap_or(false))
}

/// Enable Settings for a focused daemon page, including Home, which shows it
/// as a full page. A login-node terminal window (no settings surface) stays
/// excluded. Called whenever focus or the focused window's scope changes.
/// Cheap; a no-op before the menu is managed, and on Windows, whose menu the
/// page asks for its state when it opens (`menu_state`).
pub(crate) fn sync_settings_enabled(app: &AppHandle) {
    #[cfg(not(windows))]
    if let Some(state) = app.try_state::<MenuState>() {
        let _ = state
            .settings
            .set_enabled(crate::shell::focused_daemon_open(app));
    }
    #[cfg(windows)]
    let _ = app;
}
