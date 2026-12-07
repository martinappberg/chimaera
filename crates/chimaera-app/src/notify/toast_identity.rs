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
//! So the id is used only once a shortcut carrying it is known to exist;
//! otherwise toasts keep PowerShell's id, which shows under the wrong name
//! but never vanishes. A dropped toast also never reports an event, which
//! would park its click wait for good.
//!
//! - **Installed build** (the NSIS bundle): Tauri's installer writes
//!   `$SMPROGRAMS\<productName>.lnk` stamped with the bundle identifier
//!   (`$SMPROGRAMS` is the user's Programs folder for a per-user install, the
//!   all-users one for a per-machine install), so only the toast activator's
//!   CLSID is added to it, when it can be written ([`activator_clsid`]); the
//!   uninstaller deletes it. A bundled exe without that shortcut (one never
//!   installed, an install with `/NS`, a shortcut the user deleted) keeps
//!   PowerShell's id rather than add a Start-menu entry nobody asked for.
//! - **Unbundled build** (`target/debug`, the isolated `chimaera-dev`): it
//!   keeps a shortcut of its own, `chimaera-dev (<checkout>)`, in a folder
//!   named after its id under the user's Start-menu folder `chimaera-dev`
//!   (two checkouts sharing a folder name never share the file), rewritten
//!   when it is missing, points at another exe or carries another id. Its id
//!   is never the release id, so a dev build's toasts, switch and taskbar
//!   group stay apart from the installed app's. Shortcuts there whose exe is
//!   gone (a removed worktree) are deleted at start.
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
    pub(super) shortcut: Shortcut,
}

/// The Start-menu shortcut that makes the id known to Windows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Shortcut {
    /// The installer's `<link>.lnk` in the user's or all users' Programs.
    Installer { link: String },
    /// One this build keeps itself: `chimaera-dev\<folder>\<name>.lnk`.
    Own { folder: String, name: String },
}

/// Windows refuses these characters in a file name.
fn file_safe(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c if c.is_control() => '-',
            c => c,
        })
        .collect()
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
        let link = product_name.filter(|n| !n.is_empty()).unwrap_or("chimaera");
        return Identity {
            app_id: identifier.to_string(),
            shortcut: Shortcut::Installer {
                link: file_safe(link),
            },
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
    Identity {
        shortcut: Shortcut::Own {
            folder: file_safe(&app_id),
            name: file_safe(&name),
        },
        app_id,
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

/// Two spellings of one file path, as Windows compares them: no `\\?\`
/// prefix, either slash, any case. Both sides are canonicalized first
/// (`sys::same_file`), which resolves junctions and subst drives.
fn path_key(path: &str) -> String {
    let path = path.strip_prefix(r"\\?\UNC\").map_or_else(
        || path.strip_prefix(r"\\?\").unwrap_or(path).to_string(),
        |rest| format!(r"\\{rest}"),
    );
    path.replace('/', "\\").to_lowercase()
}

/// The COM class Windows activates for a click on one of this app's toasts
/// (`System.AppUserModel.ToastActivatorCLSID` on its shortcut): one per
/// AppUserModelID, derived from it, so every dev build has its own and a
/// build never answers another's clicks. Version 4 / RFC 4122 bits set.
pub(super) fn activator_clsid(app_id: &str) -> u128 {
    let fnv = |seed: u64| {
        let mut hash = seed;
        for byte in app_id.bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        hash
    };
    let raw =
        (u128::from(fnv(0xcbf2_9ce4_8422_2325)) << 64) | u128::from(fnv(0x6c62_272e_07bb_0142));
    (raw & !(0xf000u128 << 64) & !(0xc000u128 << 48)) | (0x4000u128 << 64) | (0x8000u128 << 48)
}

/// What [`apply`] found: the id toasts go out under, and whether its
/// shortcut names the toast activator (a click in the notification centre
/// then reaches the app while it runs).
pub(super) struct Applied {
    pub(super) app_id: String,
    pub(super) activator: bool,
}

/// Make `identity` known to Windows and take it as the process's id. Called
/// once at launch, before the first window or toast. `None` when no
/// shortcut is known to carry the id: toasts then keep PowerShell's.
pub(super) fn apply(identity: &Identity) -> Option<Applied> {
    let app_id = identity.app_id.clone();
    let shortcut = identity.shortcut.clone();
    let clsid = activator_clsid(&app_id);
    // COM on a thread of its own: the main thread's apartment belongs to
    // tao/WebView2. Joined, so the shortcut exists before any toast.
    let found = std::thread::spawn(move || match shortcut {
        Shortcut::Installer { link } => sys::installer_shortcut(&app_id, clsid, &link)?
            .map(|activator| (false, activator))
            .ok_or_else(|| anyhow::anyhow!("no {link}.lnk in Start-menu Programs carries the id")),
        Shortcut::Own { folder, name } => {
            sys::ensure_shortcut(&app_id, clsid, &folder, &name).map(|wrote| (wrote, true))
        }
    })
    .join();
    let activator = match found {
        Ok(Ok((wrote, activator))) => {
            if wrote {
                tracing::info!(app_id = %identity.app_id, "wrote the dev build's Start-menu shortcut");
            }
            activator
        }
        Ok(Err(e)) => {
            tracing::warn!(
                app_id = %identity.app_id,
                "notifications show as Windows PowerShell: {e:#}"
            );
            return None;
        }
        Err(_) => {
            tracing::warn!("notifications show as Windows PowerShell: the shortcut check panicked");
            return None;
        }
    };
    match sys::set_process_id(&identity.app_id) {
        Ok(()) => tracing::info!(
            app_id = %identity.app_id,
            process_id = ?sys::process_id(),
            "notification identity"
        ),
        // The shortcut alone already makes toasts show under the id.
        Err(e) => {
            tracing::warn!(app_id = %identity.app_id, "could not set the process AppUserModelID: {e}")
        }
    }
    Some(Applied {
        app_id: identity.app_id.clone(),
        activator,
    })
}

mod sys {
    use std::path::{Path, PathBuf};

    use windows::core::{Interface, BSTR, GUID, HSTRING, PWSTR};
    use windows::Win32::Storage::EnhancedStorage::{
        PKEY_AppUserModel_ID, PKEY_AppUserModel_ToastActivatorCLSID,
    };
    use windows::Win32::System::Com::StructuredStorage::{
        InitPropVariantFromCLSID, PropVariantToGUID, PROPVARIANT,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STGM_READ, STGM_READWRITE,
    };
    use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
    use windows::Win32::UI::Shell::{
        FOLDERID_CommonPrograms, FOLDERID_Programs, GetCurrentProcessExplicitAppUserModelID,
        IShellLinkW, SHGetKnownFolderPath, SetCurrentProcessExplicitAppUserModelID, ShellLink,
        KF_FLAG_DEFAULT,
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

    fn known_folder(id: &GUID) -> Option<PathBuf> {
        // SAFETY: a known-folder id; the result is freed by `take`.
        take(unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) }.ok()?).map(PathBuf::from)
    }

    /// What a shortcut file points at, the id it carries and its toast
    /// activator.
    struct Link {
        target: PathBuf,
        id: Option<String>,
        clsid: Option<u128>,
    }

    fn read_link(path: &Path) -> windows::core::Result<Link> {
        // SAFETY: COM calls on an initialized apartment with valid arguments.
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.cast::<IPersistFile>()?
                .Load(&HSTRING::from(path), STGM_READ)?;
            let mut buf = [0u16; 1024];
            link.GetPath(&mut buf, std::ptr::null_mut(), 0)?;
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let target = PathBuf::from(String::from_utf16_lossy(&buf[..len]));
            let store = link.cast::<IPropertyStore>()?;
            let id = store
                .GetValue(&PKEY_AppUserModel_ID)
                .ok()
                .and_then(|v| BSTR::try_from(&v).ok())
                .map(|b| b.to_string())
                .filter(|s| !s.is_empty());
            let clsid = store
                .GetValue(&PKEY_AppUserModel_ToastActivatorCLSID)
                .ok()
                .and_then(|v| PropVariantToGUID(&v).ok())
                .map(|g| g.to_u128());
            Ok(Link { target, id, clsid })
        }
    }

    /// Name `clsid` as the toast activator of the shortcut at `path`,
    /// leaving everything else in it as it was.
    fn stamp_activator(path: &Path, clsid: u128) -> windows::core::Result<()> {
        // SAFETY: COM calls on an initialized apartment with valid arguments.
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            let file = link.cast::<IPersistFile>()?;
            file.Load(&HSTRING::from(path), STGM_READWRITE)?;
            let store: IPropertyStore = link.cast()?;
            store.SetValue(
                &PKEY_AppUserModel_ToastActivatorCLSID,
                &InitPropVariantFromCLSID(&GUID::from_u128(clsid))?,
            )?;
            store.Commit()?;
            file.Save(None, true)?;
        }
        Ok(())
    }

    fn write_link(
        path: &Path,
        target: &Path,
        app_id: &str,
        clsid: u128,
    ) -> windows::core::Result<()> {
        // SAFETY: COM calls on an initialized apartment with valid arguments.
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(&HSTRING::from(target))?;
            if let Some(dir) = target.parent() {
                link.SetWorkingDirectory(&HSTRING::from(dir))?;
            }
            let store: IPropertyStore = link.cast()?;
            store.SetValue(&PKEY_AppUserModel_ID, &PROPVARIANT::from(app_id))?;
            store.SetValue(
                &PKEY_AppUserModel_ToastActivatorCLSID,
                &InitPropVariantFromCLSID(&GUID::from_u128(clsid))?,
            )?;
            store.Commit()?;
            link.cast::<IPersistFile>()?
                .Save(&HSTRING::from(path), true)?;
        }
        Ok(())
    }

    fn is_link(path: &Path) -> bool {
        path.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
    }

    /// One file, however the two paths spell it (case, junctions, subst).
    fn same_file(a: &Path, b: &Path) -> bool {
        match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
            (Ok(a), Ok(b)) => {
                super::path_key(&a.to_string_lossy()) == super::path_key(&b.to_string_lossy())
            }
            _ => false,
        }
    }

    /// Find the installer's shortcut carrying `app_id` in the user's
    /// (per-user install) or all users' (per-machine install) Programs.
    /// `None` when there is none; otherwise whether it names the toast
    /// activator. Tauri's installer can't stamp one, so the app adds it to a
    /// shortcut it can write (a per-user install's); an all-users shortcut
    /// needs elevation and stays as it is.
    pub(super) fn installer_shortcut(
        app_id: &str,
        clsid: u128,
        link: &str,
    ) -> anyhow::Result<Option<bool>> {
        let _com = Com::init()?;
        for programs in [&FOLDERID_Programs, &FOLDERID_CommonPrograms]
            .into_iter()
            .filter_map(known_folder)
        {
            let path = programs.join(format!("{link}.lnk"));
            let Ok(found) = read_link(&path) else {
                continue;
            };
            if found.id.as_deref() != Some(app_id) {
                continue;
            }
            if found.clsid == Some(clsid) {
                return Ok(Some(true));
            }
            return Ok(Some(match stamp_activator(&path, clsid) {
                Ok(()) => {
                    tracing::info!(path = %path.display(), "named the toast activator on the installer's shortcut");
                    true
                }
                Err(e) => {
                    tracing::info!(path = %path.display(), "toast clicks in the notification centre go nowhere: {e}");
                    false
                }
            }));
        }
        Ok(None)
    }

    /// The exe path a shortcut should name: canonical, without `\\?\`.
    fn exe_path() -> std::io::Result<PathBuf> {
        let exe = std::fs::canonicalize(std::env::current_exe()?)?;
        let s = exe.to_string_lossy();
        Ok(match s.strip_prefix(r"\\?\") {
            Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
            _ => exe,
        })
    }

    /// Keep `<Start menu>\Programs\chimaera-dev\<folder>\<name>.lnk` pointing
    /// at this exe with `app_id`, and sweep the rest of `chimaera-dev`.
    /// Returns whether the shortcut was written.
    pub(super) fn ensure_shortcut(
        app_id: &str,
        clsid: u128,
        folder: &str,
        name: &str,
    ) -> anyhow::Result<bool> {
        // A debug build can be told to fail here, to see the fallback live.
        #[cfg(debug_assertions)]
        if std::env::var_os("CHIMAERA_DEBUG_TOAST_SHORTCUT_FAIL").is_some() {
            anyhow::bail!("failed on purpose (CHIMAERA_DEBUG_TOAST_SHORTCUT_FAIL)");
        }
        let _com = Com::init()?;
        let programs = known_folder(&FOLDERID_Programs)
            .ok_or_else(|| anyhow::anyhow!("no Start-menu Programs folder"))?;
        let root = programs.join(super::DEV_FOLDER);
        let own = root.join(folder);
        let path = own.join(format!("{name}.lnk"));
        let exe = exe_path()?;
        sweep(&root, &own, &path, app_id);

        if let Ok(link) = read_link(&path) {
            if link.id.as_deref() == Some(app_id)
                && link.clsid == Some(clsid)
                && same_file(&link.target, &exe)
            {
                return Ok(false);
            }
        }
        std::fs::create_dir_all(&own)?;
        write_link(&path, &exe, app_id, clsid)?;
        Ok(true)
    }

    /// In our own folder, any other shortcut (the checkout was renamed); in
    /// another build's, a shortcut whose exe is gone (then the empty folder);
    /// at the top, the layout before per-id folders: ours, or a dead one.
    fn sweep(root: &Path, own: &Path, path: &Path, app_id: &str) {
        let Ok(entries) = std::fs::read_dir(root) else {
            return;
        };
        for entry in entries.flatten() {
            let item = entry.path();
            if item.is_dir() {
                let Ok(links) = std::fs::read_dir(&item) else {
                    continue;
                };
                let mine = item == own;
                for link in links.flatten().map(|l| l.path()).filter(|l| is_link(l)) {
                    if mine {
                        if link != path {
                            let _ = std::fs::remove_file(&link);
                        }
                    } else if read_link(&link)
                        .is_ok_and(|l| !l.target.as_os_str().is_empty() && !l.target.exists())
                    {
                        let _ = std::fs::remove_file(&link);
                    }
                }
                if !mine {
                    // Fails unless empty, which is the point.
                    let _ = std::fs::remove_dir(&item);
                }
            } else if is_link(&item)
                && read_link(&item).is_ok_and(|l| {
                    l.id.as_deref() == Some(app_id)
                        || (!l.target.as_os_str().is_empty() && !l.target.exists())
                })
            {
                let _ = std::fs::remove_file(&item);
            }
        }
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
    fn the_installed_build_looks_for_the_installers_shortcut_and_writes_nothing() {
        let id = decide(RELEASE_ID, Some("chimaera"), true, Some("chimaera"));
        assert_eq!(id.app_id, RELEASE_ID);
        assert_eq!(
            id.shortcut,
            Shortcut::Installer {
                link: "chimaera".into()
            }
        );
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
        assert_eq!(
            id.shortcut,
            Shortcut::Own {
                folder: "dev.chimaera.app.dev.w123".into(),
                name: "chimaera-dev (win-toast)".into(),
            }
        );
    }

    #[test]
    fn checkouts_sharing_a_folder_name_never_share_a_shortcut_file() {
        let a = decide(
            "dev.chimaera.app.dev.w1",
            Some("chimaera-dev"),
            false,
            Some("chimaera"),
        );
        let b = decide(
            "dev.chimaera.app.dev.w2",
            Some("chimaera-dev"),
            false,
            Some("chimaera"),
        );
        let (
            Shortcut::Own {
                folder: fa,
                name: na,
            },
            Shortcut::Own {
                folder: fb,
                name: nb,
            },
        ) = (a.shortcut, b.shortcut)
        else {
            panic!("dev builds keep their own shortcut");
        };
        assert_eq!(na, nb);
        assert_ne!(fa, fb);
    }

    #[test]
    fn a_plain_unbundled_build_never_takes_the_release_id_or_name() {
        let id = decide(RELEASE_ID, Some("chimaera"), false, Some("chimaera"));
        assert_eq!(id.app_id, "dev.chimaera.app.dev");
        assert_eq!(
            id.shortcut,
            Shortcut::Own {
                folder: "dev.chimaera.app.dev".into(),
                name: "chimaera-dev (chimaera)".into(),
            }
        );

        // A custom identifier that still calls itself "chimaera" is listed
        // as a dev build, not as the installed app.
        let id = decide("dev.chimaera.app.other", Some("chimaera"), false, None);
        assert!(matches!(id.shortcut, Shortcut::Own { name, .. } if name == DEV_NAME));
    }

    #[test]
    fn each_app_id_has_its_own_stable_activator_clsid() {
        let release = activator_clsid(RELEASE_ID);
        assert_eq!(release, activator_clsid(RELEASE_ID));
        assert_ne!(release, activator_clsid("dev.chimaera.app.dev"));
        assert_ne!(
            activator_clsid("dev.chimaera.app.dev.w1"),
            activator_clsid("dev.chimaera.app.dev.w2")
        );
        // A version 4, RFC 4122 GUID: xxxxxxxx-xxxx-4xxx-[89ab]xxx-xxxxxxxxxxxx.
        assert_eq!((release >> 76) & 0xf, 4);
        assert_eq!((release >> 62) & 0x3, 0b10);
    }

    #[test]
    fn shortcut_names_are_valid_file_names() {
        let id = decide("x:y", Some("chimaera-dev"), false, Some("a:b/c?"));
        assert_eq!(
            id.shortcut,
            Shortcut::Own {
                folder: "x-y".into(),
                name: "chimaera-dev (a-b-c-)".into(),
            }
        );
    }

    #[test]
    fn path_keys_ignore_case_slashes_and_the_verbatim_prefix() {
        assert_eq!(
            path_key(r"\\?\C:\Users\Me\target\debug\chimaera-dev.exe"),
            path_key("c:/users/me/TARGET/debug/Chimaera-Dev.exe"),
        );
        assert_eq!(
            path_key(r"\\?\UNC\srv\share\a.exe"),
            path_key(r"\\SRV\share\A.exe")
        );
        assert_ne!(path_key(r"C:\a\b.exe"), path_key(r"C:\a\c.exe"));
    }
}
