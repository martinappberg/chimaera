//! The agent shim of a Chimaera terminal on Windows: `claude.exe`,
//! `codex.exe`, `agy.exe`, `cursor-agent.exe`, ... in the daemon's shim dir,
//! which leads the PATH of every terminal it starts. One program, copied
//! under each agent's name; what it runs is in `<name>.shim` beside it,
//! written by the daemon (`runtimes::windows_shims`).
//!
//! It resolves the real program the way the Unix shims do: the explicit
//! `agents.<kind>.path` setting, else the user's own install (PATH without
//! this folder and without any other Chimaera shim, with PATHEXT), else
//! Chimaera's managed install. Then it runs that program in this console,
//! waits, and exits with its exit code.
//!
//! Why a program and not a `.cmd`: cmd.exe parses a batch file's arguments
//! again (`&`, `|`, `%`, `^` change meaning, Rust refuses some outright),
//! and a Ctrl+C reaches cmd as well as the agent, which then asks
//! "Terminate batch job (Y/N)?". This program hands the agent its command
//! line as it was typed (the text after the program name, unparsed), and
//! ignores Ctrl+C and Ctrl+Break itself: every process on a console gets
//! them, so the agent still does and decides, and the shim exits when it
//! does. One `.exe` is found by cmd and PowerShell (PATHEXT) and by Git Bash
//! alike.
//!
//! Built by `build.rs` with rustc alone: std only, no crates.

use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{exit, Command};

#[link(name = "kernel32")]
extern "system" {
    fn GetCommandLineW() -> *const u16;
    fn SetConsoleCtrlHandler(
        handler: Option<unsafe extern "system" fn(u32) -> i32>,
        add: i32,
    ) -> i32;
}

/// The exit status of a name nothing runs, as a Unix shell reports it (the
/// Unix shim's own).
const NOT_INSTALLED: i32 = 127;

/// Handles Ctrl+C (0) and Ctrl+Break (1) by doing nothing: the agent on the
/// same console gets the event too. A close, log-off or shutdown is left to
/// the default handler, which ends this process along with the console.
unsafe extern "system" fn leave_interrupt_to_the_agent(event: u32) -> i32 {
    (event <= 1) as i32
}

/// What `<name>.shim` says. A line is `key=value`; the value runs to the
/// end of the line. Unknown keys are skipped, so an older shim reads a newer
/// daemon's file.
#[derive(Default)]
struct Config {
    /// The name the user typed, for messages: `cursor-agent`.
    name: String,
    /// The explicit `agents.<kind>.path` setting.
    explicit: Option<PathBuf>,
    /// The managed install's program, as detection resolves it.
    managed: Option<PathBuf>,
    /// What runs a managed install, when that is not `managed` itself
    /// (Cursor's bundled `node.exe`), then `managed_args` ahead of the
    /// user's own: the same start a spawn makes.
    managed_run: Option<PathBuf>,
    managed_args: Vec<OsString>,
    /// Set for a managed install whatever the terminal has (its updater
    /// pins).
    managed_env: Vec<(OsString, OsString)>,
    /// Set for a managed install unless the terminal has them.
    managed_env_default: Vec<(OsString, OsString)>,
    /// A user's own install whose real file has this stem is skipped (the
    /// Antigravity IDE's `agy` opens the IDE).
    skip_stem: Option<String>,
    /// Which user file decides that the theme is theirs: `claude` or `codex`.
    theme_check: Option<String>,
    theme_light: Vec<OsString>,
    theme_dark: Vec<OsString>,
}

impl Config {
    fn parse(text: &str) -> Config {
        let mut config = Config::default();
        for line in text.lines() {
            let line = line.strip_suffix('\r').unwrap_or(line);
            if line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let pair = || {
                value
                    .split_once('=')
                    .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            };
            match key {
                "name" => config.name = value.to_string(),
                "explicit" => config.explicit = Some(PathBuf::from(value)),
                "managed" => config.managed = Some(PathBuf::from(value)),
                "managed-run" => config.managed_run = Some(PathBuf::from(value)),
                "managed-arg" => config.managed_args.push(value.into()),
                "managed-env" => config.managed_env.extend(pair()),
                "managed-env-default" => config.managed_env_default.extend(pair()),
                "skip-stem" => config.skip_stem = Some(value.to_string()),
                "theme-check" => config.theme_check = Some(value.to_string()),
                "theme-light" => config.theme_light.push(value.into()),
                "theme-dark" => config.theme_dark.push(value.into()),
                _ => {}
            }
        }
        config
    }
}

fn main() {
    let me = std::env::current_exe().unwrap_or_default();
    let dir = me.parent().map(Path::to_path_buf).unwrap_or_default();
    let stem = me
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut config = std::fs::read_to_string(dir.join(format!("{stem}.shim")))
        .map(|text| Config::parse(&text))
        .unwrap_or_default();
    if config.name.is_empty() {
        config.name = stem;
    }
    let name = config.name.clone();

    let user = || user_install(&name, &dir, config.skip_stem.as_deref());
    let real = match config.explicit.as_deref().and_then(runnable) {
        Some(path) => path,
        None => match user().or_else(|| config.managed.clone().filter(|p| p.is_file())) {
            Some(path) => path,
            None => {
                eprintln!("chimaera: {name} is not installed.");
                eprintln!(
                    "  add your own {name} to your PATH, or install one from the agent launcher (+ new agent)."
                );
                exit(NOT_INSTALLED);
            }
        },
    };
    let managed = config
        .managed
        .as_deref()
        .is_some_and(|m| same_file(m, &real));

    // Its own updater finds no package manager in the managed layout and
    // would install a second copy elsewhere, leaving this one stale.
    if managed && std::env::args_os().nth(1).as_deref() == Some(OsStr::new("update")) {
        eprintln!(
            "chimaera: this {name} is managed by chimaera — its own updater cannot update it."
        );
        eprintln!(
            "  update it in chimaera instead: the agent launcher (+ new agent) or Settings > Agents."
        );
        exit(1);
    }

    let program = match (&config.managed_run, managed) {
        (Some(run), true) => run.clone(),
        _ => real.clone(),
    };
    let mut command = Command::new(&program);
    if managed {
        command.args(&config.managed_args);
        for (key, value) in &config.managed_env_default {
            if std::env::var_os(key).is_none() {
                command.env(key, value);
            }
        }
        for (key, value) in &config.managed_env {
            command.env(key, value);
        }
    }
    command.args(theme_args(&config));
    if is_batch(&program) {
        // cmd.exe runs it: std quotes each argument for cmd, and refuses
        // one it cannot pass safely (a user's own npm `.cmd`).
        command.args(std::env::args_os().skip(1));
    } else {
        // The command line as typed, so the agent parses exactly what it
        // would have without the shim.
        let tail = raw_arguments();
        if !tail.is_empty() {
            command.raw_arg(tail);
        }
    }

    // SAFETY: registers a handler function that touches no state.
    unsafe {
        SetConsoleCtrlHandler(Some(leave_interrupt_to_the_agent), 1);
    }
    match command.status() {
        Ok(status) => exit(status.code().unwrap_or(1)),
        Err(err) => {
            eprintln!("chimaera: could not start {}: {err}", program.display());
            exit(NOT_INSTALLED - 1);
        }
    }
}

/// The text of this process's command line after its program name and the
/// blanks that follow it, the way the C runtime finds where `argv[1]`
/// starts: a quoted name runs to the next quote, an unquoted one to the
/// first blank.
fn raw_arguments() -> OsString {
    // SAFETY: the process's command line, NUL-terminated, valid for the
    // process's life.
    let line = unsafe {
        let start = GetCommandLineW();
        let mut len = 0;
        while *start.add(len) != 0 {
            len += 1;
        }
        std::slice::from_raw_parts(start, len)
    };
    OsString::from_wide(after_program_name(line))
}

fn after_program_name(line: &[u16]) -> &[u16] {
    const QUOTE: u16 = b'"' as u16;
    let blank = |c: u16| c == b' ' as u16 || c == b'\t' as u16;
    let mut i = 0;
    if line.first() == Some(&QUOTE) {
        i = 1;
        while i < line.len() && line[i] != QUOTE {
            i += 1;
        }
        i = (i + 1).min(line.len());
    } else {
        while i < line.len() && !blank(line[i]) {
            i += 1;
        }
    }
    while i < line.len() && blank(line[i]) {
        i += 1;
    }
    &line[i..]
}

/// The arguments that theme the agent to match its pane, inside a Chimaera
/// session only, and only when the user's own settings pick no theme.
fn theme_args(config: &Config) -> Vec<OsString> {
    let in_session = std::env::var_os("CHIMAERA_SESSION").is_some_and(|v| !v.is_empty());
    let Some(check) = config.theme_check.as_deref().filter(|_| in_session) else {
        return Vec::new();
    };
    let home = || std::env::var_os("USERPROFILE").map(PathBuf::from);
    let theirs = match check {
        "claude" => home()
            .and_then(|h| std::fs::read_to_string(h.join(".claude").join("settings.json")).ok())
            .is_some_and(|text| text.contains("\"theme\"")),
        "codex" => std::env::var_os("CODEX_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| home().map(|h| h.join(".codex")))
            .and_then(|d| std::fs::read_to_string(d.join("config.toml")).ok())
            .is_some_and(|text| text.lines().any(sets_a_toml_theme)),
        _ => true,
    };
    if theirs {
        return Vec::new();
    }
    match std::env::var("CHIMAERA_THEME").as_deref() {
        Ok("light") => config.theme_light.clone(),
        _ => config.theme_dark.clone(),
    }
}

/// `theme = ...` or `tui.theme = ...` at the start of a line (the Unix
/// shim's `^[[:space:]]*(tui\.)?theme[[:space:]]*=`).
fn sets_a_toml_theme(line: &str) -> bool {
    let line = line.trim_start();
    let rest = line.strip_prefix("tui.").unwrap_or(line);
    rest.strip_prefix("theme")
        .is_some_and(|r| r.trim_start().starts_with('='))
}

/// The user's own `name` on PATH, as cmd.exe would find it, minus this
/// folder (and any other Chimaera shim) and any relative entry.
fn user_install(name: &str, own_dir: &Path, skip_stem: Option<&str>) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let exts = extensions();
    for dir in std::env::split_paths(&path) {
        if !dir.is_absolute() || same_dir(&dir, own_dir) {
            continue;
        }
        for ext in &exts {
            let candidate = dir.join(format!("{name}{ext}"));
            if !candidate.is_file() || is_chimaera_shim(&candidate) {
                continue;
            }
            if skip_stem.is_some_and(|stem| real_stem_is(&candidate, stem)) {
                continue;
            }
            return Some(candidate);
        }
    }
    None
}

/// PATHEXT's extensions, lower-case, `.COM;.EXE;.BAT;.CMD` when unset.
fn extensions() -> Vec<String> {
    let pathext = std::env::var("PATHEXT")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".to_string());
    pathext
        .split(';')
        .map(str::trim)
        .filter(|e| e.starts_with('.') && e.len() > 1)
        .map(str::to_ascii_lowercase)
        .collect()
}

/// `path` as given when it is a file, else with each PATHEXT extension.
fn runnable(path: &Path) -> Option<PathBuf> {
    if path.is_file() {
        return Some(path.to_path_buf());
    }
    extensions().into_iter().find_map(|ext| {
        let mut with = path.as_os_str().to_owned();
        with.push(ext);
        let with = PathBuf::from(with);
        with.is_file().then_some(with)
    })
}

/// An `.exe` with a `.shim` beside it: another Chimaera daemon's shim (a
/// daemon started from a Chimaera terminal puts its parent's on PATH too).
fn is_chimaera_shim(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
        && path.with_extension("shim").is_file()
}

fn real_stem_is(path: &Path, stem: &str) -> bool {
    let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    real.file_stem()
        .is_some_and(|s| s.to_string_lossy().eq_ignore_ascii_case(stem))
}

fn is_batch(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
}

/// Windows paths compare without case, separators or a trailing `\`, and
/// by their real location when both exist.
fn same_dir(a: &Path, b: &Path) -> bool {
    let plain = |p: &Path| {
        p.to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase()
    };
    plain(a) == plain(b)
        || matches!(
            (std::fs::canonicalize(a), std::fs::canonicalize(b)),
            (Ok(x), Ok(y)) if x == y
        )
}

fn same_file(a: &Path, b: &Path) -> bool {
    same_dir(a, b)
}
