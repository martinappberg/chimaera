//! Git Bash as Claude Code looks for it on Windows.
//!
//! Claude Code on Windows runs its shell tool, hooks and status line through
//! Git Bash when it finds one and through PowerShell when it does not
//! (claude 2.1.337, checked live with Git hidden: the `Bash` tool is
//! replaced by a `PowerShell` tool and the turn works). Git for Windows is
//! not on a fresh PC, so the PowerShell path is the common first run.
//!
//! Two things follow for Chimaera:
//!
//! - Every hook or status line command run in PowerShell without an explicit
//!   `"shell"` makes claude post, once per session, a warning that "a
//!   SessionStart hook ran in PowerShell" and that commands written for bash
//!   can fail there. Chimaera's own `agent-hook` commands are written to
//!   mean the same in every shell (`agent_hook::shell_word`), so with no Git
//!   Bash they carry `"shell": "powershell"` ([`hook_shell`]) and that
//!   warning is left to hooks that are really written for bash.
//! - The Claude Code row of the agent catalog says that commands will run in
//!   PowerShell and links to Git for Windows ([`catalog_notice`]).
//!
//! The lookup mirrors claude's own, in its order: `CLAUDE_CODE_GIT_BASH_PATH`
//! (a `bash`/`sh` program at an absolute path that exists; anything else is
//! ignored, as claude ignores it), Git's two default install folders, then
//! the `bin\bash.exe` beside the `git` on `PATH`. A settings file's `env`
//! block outranks the inherited variable, as it does in claude. The spawn
//! environment is the daemon's own (the PowerShell profile prelude may add to
//! it; not looked at): a miss only adds an explicit `"shell"` to commands
//! that run in PowerShell either way, so a wrong miss costs a slower shell,
//! never a broken hook.

use std::path::{Path, PathBuf};

/// The variable claude reads for a Git Bash outside the default folders.
const PATH_VAR: &str = "CLAUDE_CODE_GIT_BASH_PATH";

/// Where Git for Windows installs by default; claude looks at both.
const DEFAULT_BASH: [&str; 2] = [
    r"C:\Program Files\Git\bin\bash.exe",
    r"C:\Program Files (x86)\Git\bin\bash.exe",
];

/// The variable a DEBUG build reads in place of [`DEFAULT_BASH`] (a
/// `;`-separated list, empty for none): how a host that has Git is made to
/// look like one without it, for a live check. A release build has no such
/// switch.
#[cfg(debug_assertions)]
const DEFAULT_BASH_ENV: &str = "CHIMAERA_TEST_GIT_BASH_DEFAULTS";

/// The `"shell"` Chimaera's own claude commands carry: `Some("powershell")`
/// on Windows when claude would find no Git Bash, else `None` (claude's
/// default, bash where it has one). `settings` are the claude settings
/// files whose `env` may set [`PATH_VAR`], highest precedence first.
/// Blocking: stats and small reads.
pub(crate) fn hook_shell(settings: &[PathBuf]) -> Option<&'static str> {
    missing(settings).then_some("powershell")
}

/// Whether claude would find no Git Bash here: always false off Windows.
/// Blocking.
pub(crate) fn missing(settings: &[PathBuf]) -> bool {
    cfg!(windows) && find(settings).is_none()
}

/// The catalog's notice for the Claude Code row when Git Bash is missing:
/// what changes, and where to get it. Blocking.
pub(crate) fn catalog_notice(settings: &[PathBuf]) -> Option<serde_json::Value> {
    missing(settings).then(|| {
        serde_json::json!({
            "text": "Git for Windows isn't installed, so Claude Code runs commands in \
                     PowerShell. Hooks, skills and scripts written for bash may fail.",
            "command": crate::git::install::WINDOWS_COMMAND,
            "url": crate::git::install::WINDOWS_URL,
            "label": "Get Git for Windows",
        })
    })
}

/// The Git Bash claude would use as the daemon's environment stands (no
/// settings file's `env`), for the terminal's shell list
/// (`terminal_shell`), which names it first. Blocking.
#[cfg(windows)]
pub(crate) fn claude_finds() -> Option<PathBuf> {
    find(&[])
}

/// The Git Bash claude would use, or `None`.
fn find(settings: &[PathBuf]) -> Option<PathBuf> {
    let configured = settings
        .iter()
        .find_map(|file| settings_env_var(file))
        .or_else(|| std::env::var(PATH_VAR).ok());
    find_with(
        configured.as_deref(),
        &default_bash(),
        std::env::var_os("PATH").as_deref(),
        |p| p.is_file(),
    )
}

/// [`DEFAULT_BASH`], or a debug build's [`DEFAULT_BASH_ENV`].
fn default_bash() -> Vec<PathBuf> {
    #[cfg(debug_assertions)]
    if let Some(list) = std::env::var_os(DEFAULT_BASH_ENV) {
        return std::env::split_paths(&list)
            .filter(|p| !p.as_os_str().is_empty())
            .collect();
    }
    DEFAULT_BASH.iter().map(PathBuf::from).collect()
}

/// [`PATH_VAR`] from a claude settings file's `env` block, if it sets one.
fn settings_env_var(file: &Path) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value
        .get("env")?
        .get(PATH_VAR)?
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// claude's lookup, with the file system behind `exists`.
fn find_with(
    configured: Option<&str>,
    defaults: &[PathBuf],
    path_var: Option<&std::ffi::OsStr>,
    exists: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    if let Some(configured) = configured {
        let path = Path::new(configured);
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_ascii_lowercase);
        let shell_named = matches!(name.as_deref(), Some("bash.exe" | "sh.exe" | "bash" | "sh"));
        if shell_named && path.is_absolute() && exists(path) {
            return Some(path.to_path_buf());
        }
    }
    if let Some(fixed) = defaults.iter().find(|p| exists(p)) {
        return Some(fixed.clone());
    }
    // claude takes the first `git` on PATH and looks two levels up from the
    // program (`<git>\..\..\bin\bash.exe`: `Git\cmd\git.exe` → `Git\bin`).
    let git_dir = std::env::split_paths(path_var?)
        .filter(|dir| !dir.as_os_str().is_empty())
        .find(|dir| exists(&dir.join("git.exe")))?;
    let bash = git_dir.parent()?.join("bin").join("bash.exe");
    exists(&bash).then_some(bash)
}

// Windows paths: `is_absolute`, `split_paths` and the separators are the
// host's, so the cases only mean what they say on Windows.
#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::ffi::OsStr;

    fn defaults() -> Vec<PathBuf> {
        DEFAULT_BASH.iter().map(PathBuf::from).collect()
    }

    fn fs(files: &[&str]) -> impl Fn(&Path) -> bool {
        let set: HashSet<String> = files.iter().map(|f| f.to_ascii_lowercase()).collect();
        move |p: &Path| set.contains(&p.to_string_lossy().to_ascii_lowercase())
    }

    #[test]
    fn the_default_folder_is_found_first_after_the_variable() {
        let files = fs(&[r"C:\Program Files\Git\bin\bash.exe", r"D:\tools\bash.exe"]);
        assert_eq!(
            find_with(None, &defaults(), None, &files),
            Some(PathBuf::from(r"C:\Program Files\Git\bin\bash.exe"))
        );
        assert_eq!(
            find_with(Some(r"D:\tools\bash.exe"), &defaults(), None, &files),
            Some(PathBuf::from(r"D:\tools\bash.exe"))
        );
    }

    #[test]
    fn a_variable_claude_would_ignore_falls_back_to_the_lookup() {
        let files = fs(&[r"D:\tools\zsh.exe", r"D:\tools\bash.exe"]);
        // Not a bash/sh program, relative, or missing: ignored.
        assert_eq!(
            find_with(Some(r"D:\tools\zsh.exe"), &defaults(), None, &files),
            None
        );
        assert_eq!(
            find_with(Some(r"tools\bash.exe"), &defaults(), None, &files),
            None
        );
        assert_eq!(
            find_with(Some(r"D:\nowhere\bash.exe"), &defaults(), None, &files),
            None
        );
    }

    #[test]
    fn git_on_path_points_at_the_bash_two_levels_up() {
        let files = fs(&[r"E:\Git\cmd\git.exe", r"E:\Git\bin\bash.exe"]);
        let path = OsStr::new(r"C:\Windows\system32;E:\Git\cmd");
        assert_eq!(
            find_with(None, &defaults(), Some(path), &files),
            Some(PathBuf::from(r"E:\Git\bin\bash.exe"))
        );
        // A git without its bash (MinGit, another distribution) is no Git Bash.
        let files = fs(&[r"E:\Git\cmd\git.exe"]);
        assert_eq!(find_with(None, &defaults(), Some(path), &files), None);
    }

    #[test]
    fn nothing_found_means_powershell() {
        let files = fs(&[]);
        assert_eq!(
            find_with(
                None,
                &defaults(),
                Some(OsStr::new(r"C:\Windows\system32")),
                &files
            ),
            None
        );
    }

    #[test]
    fn a_settings_env_block_outranks_the_inherited_variable() {
        let dir = chimaera_core::test_support::temp_path("chimaera-git-bash-settings");
        std::fs::create_dir_all(&dir).unwrap();
        let settings = dir.join("settings.json");
        std::fs::write(
            &settings,
            r#"{"env":{"CLAUDE_CODE_GIT_BASH_PATH":"D:\\tools\\bash.exe"}}"#,
        )
        .unwrap();
        assert_eq!(
            settings_env_var(&settings).as_deref(),
            Some(r"D:\tools\bash.exe")
        );
        std::fs::write(&settings, r#"{"env":{}}"#).unwrap();
        assert_eq!(settings_env_var(&settings), None);
        assert_eq!(settings_env_var(&dir.join("absent.json")), None);
    }
}
