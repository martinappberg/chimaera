//! Windows: which programs in an ending tree are spared because they are the
//! user's (`ProcessTree::end_except_windowed`).
//!
//! A program with windows is one whose executable names the GUI subsystem
//! and that shows a visible top-level window on the daemon's desktop. A
//! program that lives in the notification area shows none, so it is spared
//! only where Windows names it: Windows 11 (22H2 and later) keeps, per user,
//! `HKCU\Control Panel\NotifyIconSettings\<id>` with an `ExecutablePath` for
//! every program that has registered a notification-area icon. That list
//! outlives the program and holds anything that ever showed an icon, so it
//! alone spares nothing: the process must also be a GUI-subsystem program,
//! own at least one window (an icon's notifications go to a window, so a
//! process with none has no icon), and be neither the tree's own root (the
//! agent or shell), a console host, nor anything under Chimaera's own
//! folders (its managed agent runtimes, its builds, its install). Only a
//! daemon on the interactive window station (`WinSta0`, the signed-in
//! user's desktop) applies it: one in an SSH session or a service runs on a
//! window station no one sees, where its children's hidden windows would
//! otherwise qualify them. The legacy
//! `TrayNotify\IconStreams` blob of Windows 10 is obfuscated and changes
//! between releases, so it is not read: there a tray-only program is not
//! identifiable and ends with the tree. When in doubt a process ends, since
//! an agent's helper left running is the worse failure.
//!
//! The decision ([`spared`]) and the parsing of the registry's values
//! ([`TrayPrograms::from_entries`]) are pure; the registry, known-folder and
//! window reads are thin wrappers around them.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Where Windows 11 lists the programs with notification-area icons.
const NOTIFY_ICON_SETTINGS: &str = r"Control Panel\NotifyIconSettings";

/// The most entries read from [`NOTIFY_ICON_SETTINGS`]: one per program (and
/// per build of it) that ever showed an icon, a few dozen on a used desktop.
pub(super) const MAX_TRAY_ENTRIES: usize = 256;

/// The most message-only windows looked at; a desktop has a few hundred.
const MAX_MESSAGE_WINDOWS: usize = 8192;

/// GUI-subsystem programs never spared through the notification-area rule.
/// Console hosts serve a console the tree owns. The windowless script hosts
/// run whatever script they are handed: the list names an executable, so one
/// script that once showed an icon would keep every later background job of
/// that host alive (and COM alone gives such a job a hidden window).
/// Browsers likewise run whatever they are handed and are commonly listed: an
/// agent driving the installed one headless (Playwright's `chrome` channel)
/// owns hidden windows, and sparing it would keep it and every helper it
/// started. A browser with a visible window is still spared by that rule.
const NEVER_TRAY: [&str; 13] = [
    "conhost.exe",
    "openconsole.exe",
    "pythonw.exe",
    "javaw.exe",
    "wscript.exe",
    "chrome.exe",
    "chromium.exe",
    "msedge.exe",
    "msedgewebview2.exe",
    "firefox.exe",
    "brave.exe",
    "opera.exe",
    "vivaldi.exe",
];

/// What is known of one process when its tree ends.
pub(super) struct Facts<'a> {
    /// Its executable's full path, when it could be read.
    pub image: Option<&'a Path>,
    /// Its executable names the Windows GUI subsystem.
    pub gui: bool,
    /// It owns a visible top-level window on this desktop.
    pub shows_window: bool,
    /// It owns any window at all: top-level (shown or hidden) or
    /// message-only.
    pub owns_window: bool,
    /// It is the process the tree was started with (the agent or shell).
    pub is_root: bool,
    /// This process runs on the interactive window station (`WinSta0`).
    pub interactive: bool,
}

/// Whether the process is the user's and outlives its tree: a GUI program
/// with a visible window, or a GUI program Windows lists in the notification
/// area that owns a window and is not one of Chimaera's own, on the
/// interactive window station.
pub(super) fn spared(facts: &Facts<'_>, tray: &TrayPrograms, own_dirs: &[PathBuf]) -> bool {
    if spared_by_window(facts) {
        return true;
    }
    if !facts.gui || !facts.interactive || facts.is_root || !facts.owns_window || tray.is_empty() {
        return false;
    }
    let Some(image) = facts.image.and_then(Path::to_str) else {
        return false;
    };
    let image = normalize(image);
    let name = image.rsplit('\\').next().unwrap_or_default();
    if NEVER_TRAY.contains(&name) {
        return false;
    }
    if own_dirs
        .iter()
        .filter_map(|dir| dir.to_str())
        .map(normalize)
        .any(|dir| !dir.is_empty() && image.starts_with(&format!("{dir}\\")))
    {
        return false;
    }
    tray.0.contains(&image)
}

/// The first half of [`spared`]: a GUI program with a visible window, the
/// stronger evidence that the process is the user's.
pub(super) fn spared_by_window(facts: &Facts<'_>) -> bool {
    facts.gui && facts.shows_window
}

/// Whether the process `pid` created at `created` is the tree's root,
/// adopted as `root`: its pid, and its creation time when that could be
/// read. Without the time every process with that pid counts as the root, so
/// a recycled pid only loses the notification-area rule, never the root
/// gains it.
pub(super) fn is_root(root: (u32, Option<u64>), pid: u32, created: u64) -> bool {
    root.0 == pid && root.1.is_none_or(|at| at == created)
}

/// Whether a window station named `name` is the interactive one, the only
/// station whose windows a signed-in user sees.
fn is_interactive_station(name: &str) -> bool {
    name.eq_ignore_ascii_case("WinSta0")
}

/// Whether this process runs on the interactive window station. `false`
/// when its name can't be read: the notification-area rule then spares
/// nothing.
pub(super) fn on_interactive_station() -> bool {
    use windows_sys::Win32::System::StationsAndDesktops::{
        GetProcessWindowStation, GetUserObjectInformationW, UOI_NAME,
    };
    // SAFETY: plain call; the handle names this process's window station and
    // is not to be closed.
    let station = unsafe { GetProcessWindowStation() };
    if station.is_null() {
        return false;
    }
    let mut name = [0u16; 256];
    let mut needed = 0u32;
    // SAFETY: `station` is open for the process's life; `name` is writable
    // for the byte length passed and `needed` outlives the call. A longer
    // name fails the call, and is not `WinSta0`.
    let ok = unsafe {
        GetUserObjectInformationW(
            station,
            UOI_NAME,
            name.as_mut_ptr().cast(),
            std::mem::size_of_val(&name) as u32,
            &mut needed,
        )
    };
    if ok == 0 {
        return false;
    }
    let len = name
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(name.len());
    is_interactive_station(&String::from_utf16_lossy(&name[..len]))
}

/// The executables Windows lists as having notification-area icons, as
/// normalized full paths.
#[derive(Debug, Default)]
pub(super) struct TrayPrograms(HashSet<String>);

impl TrayPrograms {
    /// The list from `ExecutablePath` values as stored: a full path, or
    /// `{KNOWNFOLDERID}\rest`, whose folder `known` resolves (given the
    /// braced GUID). An entry in any other form, or naming a folder `known`
    /// can't resolve, is dropped. At most [`MAX_TRAY_ENTRIES`].
    pub fn from_entries<'a>(
        values: impl IntoIterator<Item = &'a str>,
        mut known: impl FnMut(&str) -> Option<String>,
    ) -> Self {
        let paths = values
            .into_iter()
            .take(MAX_TRAY_ENTRIES)
            .filter_map(|value| {
                let value = value.trim();
                if value.starts_with('{') {
                    let end = value.find('}')?;
                    let rest = value[end + 1..].strip_prefix('\\')?;
                    let folder = known(&value[..=end])?;
                    let folder = folder.trim_end_matches(['\\', '/']);
                    (!folder.is_empty() && !rest.is_empty())
                        .then(|| normalize(&format!("{folder}\\{rest}")))
                } else {
                    is_absolute(value).then(|| normalize(value))
                }
            })
            .collect();
        Self(paths)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// This user's list, read once per ending tree. Empty where Windows
    /// keeps none (Windows 10, or Windows 11 before 22H2).
    pub fn read() -> Self {
        use crate::win::{reg_string, reg_subkeys, Hive};
        let ids = reg_subkeys(Hive::CurrentUser, NOTIFY_ICON_SETTINGS, MAX_TRAY_ENTRIES);
        let values: Vec<String> = ids
            .iter()
            .filter_map(|id| {
                reg_string(
                    Hive::CurrentUser,
                    &format!(r"{NOTIFY_ICON_SETTINGS}\{id}"),
                    "ExecutablePath",
                )
            })
            .collect();
        let mut folders = std::collections::HashMap::new();
        Self::from_entries(values.iter().map(String::as_str), |guid| {
            folders
                .entry(guid.to_owned())
                .or_insert_with(|| known_folder(guid))
                .clone()
        })
    }
}

/// Chimaera's own folders on this host: its state home, data and runtime
/// folders (managed agent runtimes, builds) and the folder its executable
/// runs from (its install). Nothing under them is the user's program.
pub(super) fn own_dirs() -> Vec<PathBuf> {
    let home = crate::state_home();
    let mut dirs = vec![crate::data_dir_in(home.as_deref())];
    dirs.extend(home);
    dirs.extend(crate::env_dir(crate::cluster::ENV_DATA_DIR));
    dirs.extend(crate::env_dir(crate::cluster::ENV_RUNTIME_DIR));
    // `%LOCALAPPDATA%\chimaera`: the installed app and the runtime folder.
    dirs.extend(crate::default_runtime_dir().parent().map(Path::to_path_buf));
    dirs.extend(
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf)),
    );
    dirs
}

/// Lowercase, backslashes, no verbatim prefix and no trailing separator:
/// the form two paths are compared in. Windows paths compare without case.
fn normalize(path: &str) -> String {
    let path = path.replace('/', "\\");
    let path = path.strip_prefix(r"\\?\").unwrap_or(&path);
    path.trim_end_matches('\\').to_lowercase()
}

/// A drive path (`C:\...`) or a UNC path (`\\server\share\...`).
fn is_absolute(path: &str) -> bool {
    let bytes = path.as_bytes();
    (bytes.len() > 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/'))
        || path.starts_with(r"\\")
}

/// A braced GUID (`{F38BF404-1D43-42F2-9305-67DE0B28FC23}`) as its 128-bit
/// value, in the order `GUID::from_u128` takes.
fn parse_guid(braced: &str) -> Option<u128> {
    let inner = braced.strip_prefix('{')?.strip_suffix('}')?;
    let groups: Vec<&str> = inner.split('-').collect();
    let lengths: Vec<usize> = groups.iter().map(|g| g.len()).collect();
    if lengths != [8, 4, 4, 4, 12] || !inner.chars().all(|c| c == '-' || c.is_ascii_hexdigit()) {
        return None;
    }
    u128::from_str_radix(&groups.concat(), 16).ok()
}

/// The path of a known folder by its braced GUID, asked of Windows
/// (`SHGetKnownFolderPath`), so every folder an entry can name resolves as
/// Windows resolves it for this user.
fn known_folder(braced: &str) -> Option<String> {
    use windows_sys::core::{GUID, PWSTR};
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{SHGetKnownFolderPath, KF_FLAG_DONT_VERIFY};
    let id = GUID::from_u128(parse_guid(braced)?);
    let mut path: PWSTR = std::ptr::null_mut();
    // SAFETY: `id` and `path` outlive the call; a null token is this user.
    let hr = unsafe {
        SHGetKnownFolderPath(
            &id,
            KF_FLAG_DONT_VERIFY as u32,
            std::ptr::null_mut(),
            &mut path,
        )
    };
    let out = (hr >= 0 && !path.is_null()).then(|| {
        // SAFETY: on success `path` is a NUL-terminated string Windows
        // allocated; read up to its NUL.
        let len = (0..).take_while(|&i| unsafe { *path.add(i) } != 0).count();
        // SAFETY: as above, `len` units are readable.
        String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(path, len) })
    });
    // SAFETY: the caller frees the string whether the call succeeded or not;
    // null is allowed.
    unsafe { CoTaskMemFree(path.cast_const().cast()) };
    out
}

/// The pids that own any window: every top-level window (shown or hidden)
/// and every message-only one, the two kinds a notification icon's window
/// can be.
pub(super) fn window_owners() -> HashSet<u32> {
    use windows_sys::core::BOOL;
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, FindWindowExW, GetWindowThreadProcessId, HWND_MESSAGE,
    };
    unsafe extern "system" fn each(window: HWND, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the set passed to `EnumWindows` below, alive and
        // borrowed by nothing else for the whole enumeration.
        let pids = unsafe { &mut *(data as *mut HashSet<u32>) };
        let mut pid = 0u32;
        // SAFETY: `window` is a live top-level window handed to us by the
        // enumeration; `pid` outlives the call, which fills it.
        unsafe { GetWindowThreadProcessId(window, &mut pid) };
        if pid != 0 {
            pids.insert(pid);
        }
        1
    }
    let mut pids = HashSet::new();
    // SAFETY: the callback runs only during this call, while `pids` is
    // alive; a failure leaves the set as far as it got.
    unsafe { EnumWindows(Some(each), std::ptr::from_mut(&mut pids) as LPARAM) };
    let mut after: HWND = std::ptr::null_mut();
    for _ in 0..MAX_MESSAGE_WINDOWS {
        // SAFETY: plain call; `after` is null or a window this loop was
        // handed, and null class and title match every window.
        after = unsafe { FindWindowExW(HWND_MESSAGE, after, std::ptr::null(), std::ptr::null()) };
        if after.is_null() {
            break;
        }
        let mut pid = 0u32;
        // SAFETY: as in `each`; a window gone meanwhile leaves `pid` 0.
        unsafe { GetWindowThreadProcessId(after, &mut pid) };
        if pid != 0 {
            pids.insert(pid);
        }
    }
    pids
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOWS: &str = "{F38BF404-1D43-42F2-9305-67DE0B28FC23}";

    fn tray() -> TrayPrograms {
        TrayPrograms::from_entries(
            [
                r"C:\Tools\Tray\TrayApp.exe",
                r"C:\Tools\node.exe",
                r"C:\Users\me\.chimaera\agents\helper\Helper.exe",
                r"{F38BF404-1D43-42F2-9305-67DE0B28FC23}\System32\conhost.exe",
            ],
            |guid| (guid == WINDOWS).then(|| r"C:\Windows".to_owned()),
        )
    }

    fn own() -> Vec<PathBuf> {
        vec![PathBuf::from(r"C:\Users\me\.chimaera")]
    }

    fn facts(image: &Path) -> Facts<'_> {
        Facts {
            image: Some(image),
            gui: true,
            shows_window: false,
            owns_window: true,
            is_root: false,
            interactive: true,
        }
    }

    #[test]
    fn a_gui_tray_program_is_spared_whatever_the_case_of_its_path() {
        let image = Path::new(r"c:\tools\TRAY\trayapp.exe");
        assert!(spared(&facts(image), &tray(), &own()));
    }

    #[test]
    fn a_console_program_listed_in_the_tray_is_not_spared() {
        let image = Path::new(r"C:\Tools\node.exe");
        let console = Facts {
            gui: false,
            ..facts(image)
        };
        assert!(!spared(&console, &tray(), &own()));
    }

    #[test]
    fn a_gui_program_neither_listed_nor_showing_a_window_ends() {
        let image = Path::new(r"C:\Tools\Other\Background.exe");
        assert!(!spared(&facts(image), &tray(), &own()));
    }

    #[test]
    fn a_program_with_a_visible_window_is_spared_as_before() {
        let image = Path::new(r"C:\Tools\Editor\editor.exe");
        let shown = Facts {
            shows_window: true,
            ..facts(image)
        };
        assert!(spared(&shown, &TrayPrograms::default(), &[]));
        // A console program never counts, window or not.
        let console = Facts {
            gui: false,
            ..shown
        };
        assert!(!spared(&console, &TrayPrograms::default(), &[]));
    }

    #[test]
    fn chimaeras_own_programs_the_root_and_console_hosts_are_never_spared() {
        let managed = Path::new(r"C:\Users\me\.chimaera\agents\helper\Helper.exe");
        assert!(!spared(&facts(managed), &tray(), &own()));
        let tray_app = Path::new(r"C:\Tools\Tray\TrayApp.exe");
        let root = Facts {
            is_root: true,
            ..facts(tray_app)
        };
        assert!(!spared(&root, &tray(), &own()));
        let conhost = Path::new(r"C:\Windows\System32\conhost.exe");
        assert!(!spared(&facts(conhost), &tray(), &own()));
        // A script host is listed for one script's icon, not for this job.
        let listed = TrayPrograms::from_entries([r"C:\Python312\pythonw.exe"], |_| None);
        let pythonw = Path::new(r"C:\Python312\pythonw.exe");
        assert!(!spared(&facts(pythonw), &listed, &own()));
    }

    #[test]
    fn a_listed_browser_with_only_hidden_windows_ends() {
        let browsers = [
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files (x86)\Microsoft\EdgeWebView\Application\1\msedgewebview2.exe",
            r"C:\Program Files\Mozilla Firefox\firefox.exe",
            r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe",
            r"C:\Users\me\AppData\Local\Programs\Opera\opera.exe",
            r"C:\Users\me\AppData\Local\Vivaldi\Application\vivaldi.exe",
            r"C:\Users\me\AppData\Local\Chromium\Application\CHROMIUM.EXE",
        ];
        let listed = TrayPrograms::from_entries(browsers, |_| None);
        for browser in browsers {
            let image = Path::new(browser);
            assert!(!spared(&facts(image), &listed, &own()), "{browser}");
            // The user's own browser window keeps it, as for any program.
            let shown = Facts {
                shows_window: true,
                ..facts(image)
            };
            assert!(spared(&shown, &listed, &own()), "{browser}");
        }
    }

    #[test]
    fn off_the_interactive_station_the_tray_rule_spares_nothing() {
        let image = Path::new(r"C:\Tools\Tray\TrayApp.exe");
        let service = Facts {
            interactive: false,
            ..facts(image)
        };
        assert!(!spared(&service, &tray(), &own()));
        assert!(spared(&facts(image), &tray(), &own()));
        assert!(is_interactive_station("WinSta0"));
        assert!(is_interactive_station("winsta0"));
        assert!(!is_interactive_station("Service-0x0-3e7$"));
        assert!(!is_interactive_station(""));
    }

    #[test]
    fn the_root_is_known_by_pid_alone_when_its_start_was_unread() {
        assert!(is_root((7, Some(100)), 7, 100));
        assert!(!is_root((7, Some(100)), 7, 101), "a recycled pid");
        assert!(!is_root((7, Some(100)), 8, 100));
        assert!(is_root((7, None), 7, 123));
        assert!(!is_root((7, None), 8, 123));
        let image = Path::new(r"C:\Tools\Tray\TrayApp.exe");
        let root = Facts {
            is_root: is_root((7, None), 7, 123),
            ..facts(image)
        };
        assert!(!spared(&root, &tray(), &own()));
    }

    #[test]
    fn a_listed_program_that_owns_no_window_has_no_icon_and_ends() {
        let image = Path::new(r"C:\Tools\Tray\TrayApp.exe");
        let windowless = Facts {
            owns_window: false,
            ..facts(image)
        };
        assert!(!spared(&windowless, &tray(), &own()));
        let unknown = Facts {
            image: None,
            ..facts(image)
        };
        assert!(!spared(&unknown, &tray(), &own()));
    }

    #[test]
    fn registry_entries_resolve_known_folders_and_drop_other_forms() {
        let list = TrayPrograms::from_entries(
            [
                r"{F38BF404-1D43-42F2-9305-67DE0B28FC23}\explorer.exe",
                r"{6D809377-6AF0-444B-8957-A3773F02200E}\Vendor\app.exe",
                r"C:/Program Files/Other/Other.exe",
                r"\\?\D:\Apps\Verbatim.exe",
                r"\\server\share\Net.exe",
                r"relative\app.exe",
                r"%ProgramFiles%\Env\env.exe",
                r"{F38BF404-1D43-42F2-9305-67DE0B28FC23}",
                "{not a guid}\\x.exe",
            ],
            |guid| (guid == WINDOWS).then(|| r"C:\Windows\".to_owned()),
        );
        let mut got: Vec<&str> = list.0.iter().map(String::as_str).collect();
        got.sort_unstable();
        assert_eq!(
            got,
            [
                r"\\server\share\net.exe",
                r"c:\program files\other\other.exe",
                r"c:\windows\explorer.exe",
                r"d:\apps\verbatim.exe",
            ]
        );
    }

    #[test]
    fn the_registry_list_is_capped() {
        let many: Vec<String> = (0..MAX_TRAY_ENTRIES + 10)
            .map(|i| format!(r"C:\Apps\{i}.exe"))
            .collect();
        let list = TrayPrograms::from_entries(many.iter().map(String::as_str), |_| None);
        assert_eq!(list.0.len(), MAX_TRAY_ENTRIES);
    }

    #[test]
    fn guids_parse_only_in_their_braced_form() {
        assert_eq!(
            parse_guid("{F38BF404-1D43-42F2-9305-67DE0B28FC23}"),
            Some(0xF38BF404_1D43_42F2_9305_67DE0B28FC23)
        );
        assert_eq!(parse_guid("F38BF404-1D43-42F2-9305-67DE0B28FC23"), None);
        assert_eq!(parse_guid("{F38BF404-1D43-42F2-9305-67DE0B28FC2}"), None);
        assert_eq!(parse_guid("{G38BF404-1D43-42F2-9305-67DE0B28FC23}"), None);
    }

    /// The real wrappers on this machine: the Windows known folder resolves
    /// to the Windows folder, and reading the list never fails (it is empty
    /// where Windows keeps none).
    #[test]
    fn the_windows_known_folder_resolves_and_the_list_reads() {
        let folder = known_folder(WINDOWS).expect("the Windows known folder");
        assert_eq!(
            normalize(&folder),
            normalize(crate::win::windows_dir().to_str().expect("utf-8"))
        );
        assert!(TrayPrograms::read().0.len() <= MAX_TRAY_ENTRIES);
        let _ = window_owners();
        let _ = on_interactive_station();
    }
}
