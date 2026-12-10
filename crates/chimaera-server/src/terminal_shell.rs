//! Which shell a terminal starts, and the shells this host offers.
//!
//! A plain terminal runs the user's `terminal.shell` setting when it names a
//! shell that exists on this host, else the login shell
//! ([`chimaera_core::login_shell`]: pwsh, then Windows PowerShell, then
//! cmd.exe on Windows; `$SHELL`, then the passwd entry on Unix). The setting
//! is read per spawn, so a change applies to the next terminal; one that is
//! open keeps its shell. A terminal restored after a restart starts the shell
//! it ran before (the ledger keeps it, `ledger::LedgerEntry::shell`) while
//! that program still exists.
//!
//! [`shells`] answers `GET /api/v1/terminal/shells`: the shells Settings
//! offers, found on the daemon's own host (a remote workspace's daemon
//! looks on its host), whether each gets Chimaera's integration
//! ([`chimaera_core::shellint::Flavor`]), and whether the saved choice
//! still resolves.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::State;
use axum::response::{IntoResponse, Json, Response};
use serde::Serialize;

use chimaera_core::shellint::Flavor;

use crate::AppState;

/// One shell a terminal can start.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub(crate) struct ShellChoice {
    /// The program, in wire form (`C:/Program Files/Git/bin/bash.exe`): the
    /// value Settings saves.
    pub(crate) path: String,
    /// What people call it ("Git Bash", "Windows PowerShell", "zsh").
    pub(crate) name: String,
    /// Whether a terminal running it gets command marks and cwd reports.
    pub(crate) integrated: bool,
}

impl ShellChoice {
    fn of(path: &Path) -> Self {
        let raw = path.to_string_lossy();
        ShellChoice {
            path: chimaera_core::paths::wire_path(path),
            name: display_name(&raw),
            integrated: Flavor::of(&raw).integrated(),
        }
    }
}

/// The saved choice and what it resolves to on this host.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Configured {
    /// The setting's text as saved.
    pub(crate) value: String,
    /// The shell it names, or `None` when nothing on this host matches: new
    /// terminals then start the automatic shell.
    pub(crate) shell: Option<ShellChoice>,
}

/// The body of `GET /api/v1/terminal/shells`.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub(crate) struct ShellsReport {
    /// What "Automatic" starts here: the login shell.
    pub(crate) automatic: ShellChoice,
    /// Every shell found on this host, the automatic one included.
    pub(crate) shells: Vec<ShellChoice>,
    /// The saved `terminal.shell`, absent when it is Automatic.
    pub(crate) configured: Option<Configured>,
}

/// The program a plain terminal runs, and whether it was chosen rather
/// than automatic: `restored` (the shell a terminal ran before a restart)
/// while it still exists, else `terminal.shell`, else the login shell. A
/// choice that no longer resolves falls back, logged. The lookups (stats, a
/// `PATH` scan, Windows' search for PowerShell) run on a blocking thread.
pub(crate) async fn terminal_program(state: &AppState, restored: Option<&str>) -> (String, bool) {
    let setting = crate::lock(&state.settings).terminal_shell();
    let restored = restored.map(str::to_string);
    let path_var = login_path_for([restored.as_deref(), setting.as_deref()]).await;
    tokio::task::spawn_blocking(move || pick(restored.as_deref(), setting, path_var.as_deref()))
        .await
        .unwrap_or_else(|err| {
            tracing::error!(%err, "choosing a terminal's shell panicked");
            (chimaera_core::login_shell(), false)
        })
}

/// The login shell's `PATH` when one of `values` is a bare name to look up
/// on it (the only time it is worth waiting for).
async fn login_path_for<'a>(values: impl IntoIterator<Item = Option<&'a str>>) -> Option<String> {
    if values.into_iter().flatten().any(is_bare_name) {
        crate::shell_env::login_path().await
    } else {
        None
    }
}

/// Whether a `terminal.shell` value names a program by its name alone.
fn is_bare_name(value: &str) -> bool {
    let value = value.trim();
    !value.is_empty() && !value.contains(['/', '\\']) && !value.starts_with('~')
}

/// [`terminal_program`]'s choice, `path_var` the `PATH` a bare name is
/// looked up on.
fn pick(restored: Option<&str>, setting: Option<String>, path_var: Option<&str>) -> (String, bool) {
    if let Some(program) = restored {
        match resolve(program, path_var) {
            Some(path) => return (path.to_string_lossy().into_owned(), true),
            None => tracing::warn!(
                shell = %program,
                "a restored terminal's shell is gone; starting the configured one"
            ),
        }
    }
    match setting {
        None => (chimaera_core::login_shell(), false),
        Some(value) => match resolve(&value, path_var) {
            Some(path) => (path.to_string_lossy().into_owned(), true),
            None => {
                tracing::warn!(
                    shell = %value,
                    "terminal.shell names no program on this host; starting the login shell"
                );
                (chimaera_core::login_shell(), false)
            }
        },
    }
}

/// The program a `terminal.shell` value names: a path (`~` expanded) to an
/// executable file, or a bare name found on `path_var` (the login shell's
/// `PATH`), else on the daemon's own. Blocking: stats and a `PATH` scan.
fn resolve(value: &str, path_var: Option<&str>) -> Option<PathBuf> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    if !is_bare_name(value) {
        let path = chimaera_core::paths::expand_tilde(value);
        // Settings saves the wire form; Windows tools (and `Flavor`'s
        // WSL check) read the native one.
        #[cfg(windows)]
        let path = PathBuf::from(path.to_string_lossy().replace('/', "\\"));
        return chimaera_core::paths::is_executable(&path).then_some(path);
    }
    chimaera_core::paths::find_on_path(value, path_var.map(std::ffi::OsStr::new))
}

pub(crate) async fn shells(State(state): State<Arc<AppState>>) -> Response {
    let setting = crate::lock(&state.settings).terminal_shell();
    let path_var = login_path_for([setting.as_deref()]).await;
    let report = tokio::task::spawn_blocking(move || report(setting, path_var.as_deref())).await;
    match report {
        Ok(report) => Json(report).into_response(),
        Err(err) => {
            tracing::error!(%err, "shell detection panicked");
            axum::http::StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

fn report(setting: Option<String>, path_var: Option<&str>) -> ShellsReport {
    let login = PathBuf::from(chimaera_core::login_shell());
    let automatic = ShellChoice::of(&login);
    // The login shell leads under its own path, so a program `/etc/shells`
    // lists by another (`/bin/zsh` for `/usr/bin/zsh`) is listed once, as the
    // path Automatic names.
    let mut found = vec![login];
    for path in detect() {
        push_unique(&mut found, path);
    }
    ShellsReport {
        automatic,
        shells: found.iter().map(|p| ShellChoice::of(p)).collect(),
        configured: setting.map(|value| Configured {
            shell: resolve(&value, path_var).map(|p| ShellChoice::of(&p)),
            value,
        }),
    }
}

fn same_program(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        let native = |p: &Path| p.to_string_lossy().replace('/', "\\");
        native(a).eq_ignore_ascii_case(&native(b))
    } else {
        a == b
            || matches!(
                (std::fs::canonicalize(a), std::fs::canonicalize(b)),
                (Ok(x), Ok(y)) if x == y
            )
    }
}

/// Add `path` unless it is missing or already listed.
fn push_unique(found: &mut Vec<PathBuf>, path: PathBuf) {
    if path.is_file() && !found.iter().any(|p| same_program(p, &path)) {
        found.push(path);
    }
}

/// The name a shell goes by in Settings.
fn display_name(path: &str) -> String {
    let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
    if cfg!(windows) {
        let lower = file.to_ascii_lowercase();
        let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
        let in_git = path
            .replace('/', "\\")
            .to_ascii_lowercase()
            .contains("\\git\\");
        return match stem {
            "pwsh" => "PowerShell".to_string(),
            "powershell" => "Windows PowerShell".to_string(),
            "cmd" => "Command Prompt".to_string(),
            "wsl" => "WSL".to_string(),
            "bash" if in_git => "Git Bash".to_string(),
            "bash" if Flavor::of(path) == Flavor::Plain => "WSL bash".to_string(),
            _ => stem.to_string(),
        };
    }
    file.to_string()
}

/// The shells on this host, in the order Settings lists them.
#[cfg(windows)]
fn detect() -> Vec<PathBuf> {
    use chimaera_core::paths::find_on_path;
    let env_path = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let windir = env_path("SystemRoot")
        .or_else(|| env_path("windir"))
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let mut found = Vec::new();

    if let Some(pwsh) = find_on_path("pwsh.exe", None) {
        push_unique(&mut found, pwsh);
    }
    for var in ["ProgramFiles", "ProgramW6432"] {
        if let Some(base) = env_path(var) {
            push_unique(&mut found, base.join(r"PowerShell\7\pwsh.exe"));
        }
    }
    push_unique(
        &mut found,
        windir.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
    );
    let cmd = env_path("COMSPEC").unwrap_or_else(|| windir.join(r"System32\cmd.exe"));
    push_unique(&mut found, cmd);
    // Claude Code's own lookup first (`git_bash`), so the Git Bash Settings
    // lists is the one the Claude row's notice speaks of; then installs that
    // lookup misses ([`git_roots`]), which a terminal runs all the same but
    // Claude Code would not use.
    if let Some(bash) = crate::git_bash::claude_finds() {
        push_unique(&mut found, bash);
    }
    for root in git_roots() {
        push_unique(&mut found, root.join(r"bin\bash.exe"));
    }
    if wsl_has_distro() {
        push_unique(&mut found, windir.join(r"System32\wsl.exe"));
    }
    found
}

/// Where Git for Windows may be installed, more widely than Claude Code
/// looks (`git_bash::find_with`: two levels above `git.exe`, the two Program
/// Files folders): beside the `git.exe` on `PATH` (`<root>\cmd`,
/// `<root>\bin` or `<root>\mingw64\bin`), then the usual install folders,
/// a per-user install's under `%LOCALAPPDATA%` too. A terminal can run any
/// of them; only Claude Code's own answer decides its notice and the
/// hooks' `"shell"`.
#[cfg(windows)]
fn git_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(git) = chimaera_core::paths::find_on_path("git.exe", None) {
        let mut dir = git.parent().map(Path::to_path_buf);
        // Up to three levels: `mingw64\bin\git.exe` sits deepest.
        for _ in 0..3 {
            let Some(d) = dir else { break };
            if d.join(r"bin\bash.exe").is_file() {
                roots.push(d);
                break;
            }
            dir = d.parent().map(Path::to_path_buf);
        }
    }
    for (var, sub) in [
        ("ProgramFiles", "Git"),
        ("ProgramW6432", "Git"),
        ("ProgramFiles(x86)", "Git"),
        ("LOCALAPPDATA", r"Programs\Git"),
    ] {
        if let Some(base) = std::env::var_os(var) {
            roots.push(PathBuf::from(base).join(sub));
        }
    }
    roots
}

/// Whether WSL has a Linux distribution registered for this user: Windows
/// ships `wsl.exe` even where none is installed, and there it only prints
/// how to install one.
#[cfg(windows)]
fn wsl_has_distro() -> bool {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    };
    let path: Vec<u16> = r"Software\Microsoft\Windows\CurrentVersion\Lxss"
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: `path` is NUL-terminated and outlives the call; `key` is
    // written only on success.
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, KEY_READ, &mut key) };
    if rc != ERROR_SUCCESS {
        return false;
    }
    let mut name = [0u16; 256];
    let mut len = name.len() as u32;
    // SAFETY: `name` is as long as `len` says; the key is open.
    let rc = unsafe {
        RegEnumKeyExW(
            key,
            0,
            name.as_mut_ptr(),
            &mut len,
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    // SAFETY: opened above, closed once.
    unsafe { RegCloseKey(key) };
    rc == ERROR_SUCCESS
}

/// The shells on this host: `/etc/shells` (the OS's list of login shells),
/// then bash, zsh and fish from the package managers' folders that list
/// leaves out (Homebrew's bash on macOS, say).
#[cfg(not(windows))]
fn detect() -> Vec<PathBuf> {
    let mut found = Vec::new();
    for path in etc_shells(&read_capped("/etc/shells", 64 * 1024)) {
        push_unique(&mut found, path);
    }
    for dir in [
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/home/linuxbrew/.linuxbrew/bin",
    ] {
        for name in ["bash", "zsh", "fish"] {
            push_unique(&mut found, Path::new(dir).join(name));
        }
    }
    found.retain(|p| chimaera_core::paths::is_executable(p));
    found.truncate(MAX_SHELLS);
    found
}

/// Most shells listed: `/etc/shells` is short, but it is a file anyone with
/// root can fill.
#[cfg(not(windows))]
const MAX_SHELLS: usize = 32;

#[cfg(not(windows))]
fn read_capped(path: &str, cap: u64) -> String {
    use std::io::Read;
    let mut text = String::new();
    if let Ok(file) = std::fs::File::open(path) {
        let _ = file.take(cap).read_to_string(&mut text);
    }
    text
}

/// The absolute paths `/etc/shells` lists, comments and the shells that
/// refuse a login left out.
#[cfg_attr(windows, allow(dead_code))]
fn etc_shells(text: &str) -> Vec<PathBuf> {
    text.lines()
        .map(|line| line.split('#').next().unwrap_or("").trim())
        .filter(|line| line.starts_with('/'))
        .filter(|line| {
            let name = line.rsplit('/').next().unwrap_or("");
            !matches!(name, "nologin" | "false" | "true" | "git-shell")
        })
        .map(PathBuf::from)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn etc_shells_keeps_absolute_login_shells() {
        let text = "# /etc/shells: valid login shells\n/bin/sh\n/bin/bash  # bash\n\n\
                    /usr/bin/zsh\nrelative/fish\n/usr/sbin/nologin\n/usr/bin/git-shell\n";
        assert_eq!(
            etc_shells(text),
            ["/bin/sh", "/bin/bash", "/usr/bin/zsh"]
                .map(PathBuf::from)
                .to_vec()
        );
    }

    #[test]
    fn names_shells_the_way_people_do() {
        if cfg!(windows) {
            for (path, name) in [
                (r"C:\Program Files\PowerShell\7\pwsh.exe", "PowerShell"),
                (
                    r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
                    "Windows PowerShell",
                ),
                (r"C:\Windows\system32\cmd.exe", "Command Prompt"),
                ("C:/Program Files/Git/bin/bash.exe", "Git Bash"),
                (r"C:\msys64\usr\bin\bash.exe", "bash"),
                (r"C:\Windows\System32\wsl.exe", "WSL"),
                (r"C:\tools\nu.exe", "nu"),
            ] {
                assert_eq!(display_name(path), name, "{path}");
            }
        } else {
            assert_eq!(display_name("/opt/homebrew/bin/fish"), "fish");
            assert_eq!(display_name("/bin/zsh"), "zsh");
        }
    }

    #[test]
    fn resolve_takes_paths_and_names() {
        assert_eq!(resolve("", None), None);
        assert_eq!(resolve("   ", None), None);
        assert_eq!(resolve("/definitely/not/a/shell", None), None);
        assert_eq!(resolve("definitely-not-a-shell-name", None), None);
        let login = chimaera_core::login_shell();
        let found = resolve(&chimaera_core::paths::wire_path(Path::new(&login)), None)
            .expect("the login shell resolves from its wire form");
        assert!(same_program(&found, Path::new(&login)), "{found:?}");
    }

    #[test]
    fn report_lists_the_login_shell_and_the_saved_choice() {
        let report = report(Some("definitely-not-a-shell-name".into()), None);
        let login = chimaera_core::login_shell();
        assert_eq!(
            report.automatic.path,
            chimaera_core::paths::wire_path(Path::new(&login))
        );
        assert!(report.shells.contains(&report.automatic), "{report:?}");
        let configured = report.configured.expect("saved value reported");
        assert_eq!(configured.value, "definitely-not-a-shell-name");
        assert_eq!(configured.shell, None);
        assert_eq!(super::report(None, None).configured, None);
    }

    /// A file that cannot be run is no shell, and a bare name is looked up
    /// on the `PATH` it is given (the login shell's), not only the daemon's.
    #[test]
    fn resolve_takes_only_programs_and_the_path_it_is_given() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-term-shell-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let (program, plain) = if cfg!(windows) {
            ("only-here-shell.exe", "notes.txt")
        } else {
            ("only-here-shell", "notes")
        };
        std::fs::write(dir.join(program), b"").unwrap();
        std::fs::write(dir.join(plain), b"").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |m| std::fs::Permissions::from_mode(m);
            std::fs::set_permissions(dir.join(program), mode(0o755)).unwrap();
            std::fs::set_permissions(dir.join(plain), mode(0o644)).unwrap();
        }
        let wire = |name: &str| chimaera_core::paths::wire_path(&dir.join(name));
        assert!(resolve(&wire(program), None).is_some());
        assert_eq!(resolve(&wire(plain), None), None, "not executable");
        let path_var = dir.to_string_lossy().into_owned();
        let found = resolve("only-here-shell", Some(&path_var)).expect("on the given PATH");
        assert!(same_program(&found, &dir.join(program)), "{found:?}");
        assert_eq!(resolve("only-here-shell", None), None);
        assert!(is_bare_name("zsh") && !is_bare_name("~/bin/zsh") && !is_bare_name("C:/x"));
    }

    /// The paths Settings offers are the paths a spawn accepts.
    #[test]
    fn every_detected_shell_resolves() {
        for shell in report(None, None).shells {
            assert!(resolve(&shell.path, None).is_some(), "{shell:?}");
        }
    }

    /// Windows: every host has Windows PowerShell and the Command Prompt;
    /// a Git Bash Claude Code would use is listed, ahead of any other bash,
    /// so Settings and the Claude row speak of the same one.
    #[cfg(windows)]
    #[test]
    fn windows_lists_its_shells_and_claudes_git_bash_first() {
        let found = detect();
        let names: Vec<String> = found
            .iter()
            .map(|p| display_name(&p.to_string_lossy()))
            .collect();
        assert!(names.iter().any(|n| n == "Windows PowerShell"), "{names:?}");
        assert!(names.iter().any(|n| n == "Command Prompt"), "{names:?}");
        if let Some(claudes) = crate::git_bash::claude_finds() {
            let first_bash = found
                .iter()
                .find(|p| {
                    p.file_stem()
                        .is_some_and(|s| s.eq_ignore_ascii_case("bash"))
                })
                .expect("Claude Code's Git Bash is listed");
            assert!(same_program(first_bash, &claudes), "{found:?}");
        }
    }
}
