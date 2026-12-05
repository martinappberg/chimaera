//! Windows: who a toast comes from. Windows shows a toast only for an
//! AppUserModelID it can resolve to an app, and draws the toast's header, its
//! notification-centre group and its switch in Settings → System →
//! Notifications from that app; a toast posted under any other id is dropped
//! without an error, which is why notify-rust falls back to PowerShell's id.
//!
//! What resolves an unpackaged app's id is a Start-menu shortcut carrying it
//! as `System.AppUserModel.ID` (name = the shortcut's, icon = its target's).
//! A per-user `HKCU\Software\Classes\AppUserModelId\<id>` registration alone
//! does not: on Windows Server 2025 (26100) a toast under such an id lands in
//! the notification history but is never shown.
//!
//! - **Installed build** (the NSIS bundle): Tauri's installer already stamps
//!   the bundle identifier on its Start-menu and desktop shortcuts, so nothing
//!   is written. Its uninstaller deletes those shortcuts.
//! - **Unbundled build** (`target/debug`, the isolated `chimaera-dev`): it
//!   keeps a shortcut of its own, `chimaera-dev (<checkout>)`, in the user's
//!   Start-menu folder `chimaera-dev`, rewritten when it is missing or points
//!   elsewhere. Its id is never the release id, so a dev build's toasts,
//!   switch and taskbar group stay apart from the installed app's. Shortcuts
//!   there whose target is gone (a removed worktree) are deleted at start.
//!
//! The process takes the same id explicitly (`SetCurrentProcessExplicitAppUserModelID`),
//! so its windows group on the taskbar under the id its toasts carry however
//! it was started: a launch from the shortcut already has it, but a direct
//! launch (Explorer, the installer's "run after install", an update's
//! relaunch) would otherwise group by exe path, apart from a pinned shortcut.

use std::path::Path;

/// The release bundle identifier (`tauri.conf.json`), which the installer's
/// shortcuts carry as their AppUserModelID.
const RELEASE_ID: &str = "dev.chimaera.app";
/// What an unbundled build is called where Windows lists it.
const DEV_NAME: &str = "chimaera-dev";
/// The user's Start-menu folder that holds unbundled builds' shortcuts.
const DEV_FOLDER: &str = "chimaera-dev";

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Identity {
    pub(super) app_id: String,
    /// The shortcut's name (and so the toast's header); `None` when the
    /// installer's shortcut already carries the id.
    pub(super) shortcut: Option<String>,
}

/// The toast identity for this build. `identifier` and `product_name` are
/// the compiled Tauri config (the isolated dev app overrides both per
/// worktree); `installed` says the binary was packaged by the bundler;
/// `checkout` names the source tree an unbundled build came from.
pub(super) fn decide(
    identifier: &str,
    product_name: Option<&str>,
    installed: bool,
    checkout: Option<&str>,
) -> Identity {
    if installed {
        return Identity {
            app_id: identifier.to_string(),
            shortcut: None,
        };
    }
    let app_id = if identifier == RELEASE_ID {
        format!("{RELEASE_ID}.dev")
    } else {
        identifier.to_string()
    };
    let base = match product_name {
        Some(name) if !name.is_empty() && identifier != RELEASE_ID && name != "chimaera" => name,
        _ => DEV_NAME,
    };
    let name = match checkout.filter(|c| !c.is_empty()) {
        Some(checkout) => format!("{base} ({checkout})"),
        None => base.to_string(),
    };
    // A file name: Windows refuses these characters in one.
    let name = name
        .chars()
        .map(|c| match c {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c if c.is_control() => '-',
            c => c,
        })
        .collect();
    Identity {
        app_id,
        shortcut: Some(name),
    }
}

/// The source tree an unbundled build was compiled from (the worktree's
/// folder name), which tells several dev builds apart where Windows lists them.
pub(super) fn checkout() -> Option<String> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .and_then(Path::file_name)
        .map(|n| n.to_string_lossy().into_owned())
}

/// Make `identity` known to Windows and take it as the process's id. Called
/// once at launch, before the first window or toast.
pub(super) fn apply(identity: &Identity) {
    if let Some(name) = &identity.shortcut {
        let app_id = identity.app_id.clone();
        let name = name.clone();
        // COM on a thread of its own: the main thread's apartment belongs to
        // tao/WebView2. Joined, so the shortcut exists before any toast.
        let done = std::thread::spawn(move || sys::ensure_shortcut(&app_id, &name)).join();
        match done {
            Ok(Ok(true)) => {
                tracing::info!(app_id = %identity.app_id, "wrote the dev build's Start-menu shortcut")
            }
            Ok(Ok(false)) => {}
            Ok(Err(e)) => {
                tracing::warn!(app_id = %identity.app_id, "no Start-menu shortcut, so Windows may drop toasts: {e}")
            }
            Err(_) => tracing::warn!("the Start-menu shortcut thread panicked"),
        }
    }
    match sys::set_process_id(&identity.app_id) {
        Ok(()) => tracing::info!(
            app_id = %identity.app_id,
            process_id = ?sys::process_id(),
            "notification identity"
        ),
        Err(e) => {
            tracing::warn!(app_id = %identity.app_id, "could not set the process AppUserModelID: {e}")
        }
    }
}

mod sys {
    use std::path::{Path, PathBuf};

    use windows::core::{Interface, BSTR, HSTRING, PWSTR};
    use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STGM_READ,
    };
    use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
    use windows::Win32::UI::Shell::{
        FOLDERID_Programs, GetCurrentProcessExplicitAppUserModelID, IShellLinkW,
        SHGetKnownFolderPath, SetCurrentProcessExplicitAppUserModelID, ShellLink, KF_FLAG_DEFAULT,
    };

    /// Takes a CoTaskMem string, frees it once.
    fn take(p: PWSTR) -> Option<String> {
        if p.is_null() {
            return None;
        }
        // SAFETY: a NUL-terminated string the callee allocated for us.
        let s = unsafe { p.to_string() }.ok();
        unsafe { CoTaskMemFree(Some(p.0 as *const _)) };
        s
    }

    struct Com;

    impl Com {
        fn init() -> windows::core::Result<Com> {
            // SAFETY: paired with CoUninitialize in Drop, on this thread.
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok()?;
            Ok(Com)
        }
    }

    impl Drop for Com {
        fn drop(&mut self) {
            // SAFETY: this thread's successful CoInitializeEx.
            unsafe { CoUninitialize() };
        }
    }

    /// What a shortcut file points at and the id it carries.
    fn read_link(path: &Path) -> windows::core::Result<(PathBuf, Option<String>)> {
        // SAFETY: COM calls on an initialized apartment with valid arguments.
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.cast::<IPersistFile>()?
                .Load(&HSTRING::from(path), STGM_READ)?;
            let mut buf = [0u16; 1024];
            link.GetPath(&mut buf, std::ptr::null_mut(), 0)?;
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let target = PathBuf::from(String::from_utf16_lossy(&buf[..len]));
            let id = link
                .cast::<IPropertyStore>()?
                .GetValue(&PKEY_AppUserModel_ID)
                .ok()
                .and_then(|v| BSTR::try_from(&v).ok())
                .map(|b| b.to_string())
                .filter(|s| !s.is_empty());
            Ok((target, id))
        }
    }

    fn write_link(path: &Path, target: &Path, app_id: &str) -> windows::core::Result<()> {
        // SAFETY: COM calls on an initialized apartment with valid arguments.
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(&HSTRING::from(target))?;
            if let Some(dir) = target.parent() {
                link.SetWorkingDirectory(&HSTRING::from(dir))?;
            }
            let store: IPropertyStore = link.cast()?;
            store.SetValue(&PKEY_AppUserModel_ID, &PROPVARIANT::from(app_id))?;
            store.Commit()?;
            link.cast::<IPersistFile>()?
                .Save(&HSTRING::from(path), true)?;
        }
        Ok(())
    }

    /// Keep `<Start menu>\Programs\chimaera-dev\<name>.lnk` pointing at this
    /// exe with `app_id`, and delete the folder's shortcuts whose target is
    /// gone. Returns whether the shortcut was written.
    pub(super) fn ensure_shortcut(app_id: &str, name: &str) -> anyhow::Result<bool> {
        let _com = Com::init()?;
        // SAFETY: a known-folder id; the result is freed by `take`.
        let programs =
            take(unsafe { SHGetKnownFolderPath(&FOLDERID_Programs, KF_FLAG_DEFAULT, None) }?)
                .ok_or_else(|| anyhow::anyhow!("no Start-menu Programs folder"))?;
        let dir = Path::new(&programs).join(super::DEV_FOLDER);
        let path = dir.join(format!("{name}.lnk"));
        let exe = std::env::current_exe()?;

        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let other = entry.path();
                let is_link = other
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
                if !is_link || other == path {
                    continue;
                }
                if let Ok((target, _)) = read_link(&other) {
                    if !target.as_os_str().is_empty() && !target.exists() {
                        let _ = std::fs::remove_file(&other);
                    }
                }
            }
        }

        if let Ok((target, id)) = read_link(&path) {
            if target == exe && id.as_deref() == Some(app_id) {
                return Ok(false);
            }
        }
        std::fs::create_dir_all(&dir)?;
        write_link(&path, &exe, app_id)?;
        Ok(true)
    }

    pub(super) fn set_process_id(app_id: &str) -> windows::core::Result<()> {
        // SAFETY: a valid id string.
        unsafe { SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(app_id)) }
    }

    /// The id the process now reports, read back for the launch log.
    pub(super) fn process_id() -> Option<String> {
        // SAFETY: on success the string is ours to free (`take`).
        take(unsafe { GetCurrentProcessExplicitAppUserModelID() }.ok()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_installed_build_uses_the_shortcuts_id_and_writes_nothing() {
        let id = decide(RELEASE_ID, Some("chimaera"), true, Some("chimaera"));
        assert_eq!(id.app_id, RELEASE_ID);
        assert_eq!(id.shortcut, None);
    }

    #[test]
    fn the_isolated_dev_app_keeps_its_worktree_id_and_name() {
        let id = decide(
            "dev.chimaera.app.dev.w123",
            Some("chimaera-dev"),
            false,
            Some("win-toast"),
        );
        assert_eq!(id.app_id, "dev.chimaera.app.dev.w123");
        assert_eq!(id.shortcut.as_deref(), Some("chimaera-dev (win-toast)"));
    }

    #[test]
    fn a_plain_unbundled_build_never_takes_the_release_id_or_name() {
        let id = decide(RELEASE_ID, Some("chimaera"), false, Some("chimaera"));
        assert_eq!(id.app_id, "dev.chimaera.app.dev");
        assert_eq!(id.shortcut.as_deref(), Some("chimaera-dev (chimaera)"));

        // A custom identifier that still calls itself "chimaera" is listed
        // as a dev build, not as the installed app.
        let id = decide("dev.chimaera.app.other", Some("chimaera"), false, None);
        assert_eq!(id.shortcut.as_deref(), Some(DEV_NAME));
    }

    #[test]
    fn the_shortcut_name_is_a_valid_file_name() {
        let id = decide("x.y", Some("chimaera-dev"), false, Some("a:b/c?"));
        assert_eq!(id.shortcut.as_deref(), Some("chimaera-dev (a-b-c-)"));
    }
}
