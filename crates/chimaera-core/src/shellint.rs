//! Shell integration: scripts that make interactive shells emit OSC 133
//! semantic prompts, OSC 633;E command-line reports, and OSC 7 cwd reports.
//!
//! Locally, [`shell_launch`] materializes the scripts under the runtime dir
//! and returns the argv + env that spawn the user's shell with the
//! integration injected (bash `--init-file`, zsh `ZDOTDIR` shim, fish
//! `vendor_conf.d`; on Windows, PowerShell dot-sources its script after the
//! user's profile, unless a Group Policy allows only signed scripts, which
//! starts it plain; Git Bash takes its own `--init-file`) while still
//! sourcing their normal rc files. The daemon picks which shell
//! ([`crate::login_shell`] unless the user chose one). For remote
//! hosts (where nothing is installed), [`snippet`] returns a self-contained
//! bash+zsh script the user can append to a remote rc file.
//!
//! A zsh or bash terminal is a **login** shell, as in Terminal.app, iTerm and
//! tmux: the daemon's own environment is often one no profile ever ran in
//! (launchd under the native app, `chimaera serve` over ssh, a batch job),
//! so the profile (`.zprofile`, `.bash_profile`) has to run in the terminal
//! or what it sets is missing there. zsh takes `-l`; bash drops `--init-file`
//! under `--login`, so its init file reads the login files itself
//! (`BASH_INIT`). The startup order, both shells: profile, rc, integration,
//! shim dir back in front of PATH, environment prelude.

use std::path::{Path, PathBuf};

use anyhow::Context;

pub const BASH: &str = include_str!("shellint/integration.bash");
pub const ZSH: &str = include_str!("shellint/integration.zsh");
pub const FISH: &str = include_str!("shellint/integration.fish");
pub const POWERSHELL: &str = include_str!("shellint/integration.ps1");

/// The environment-prelude sourcing block, POSIX syntax (bash and zsh both
/// source it verbatim; fish gets an env-capture handler in its integration
/// instead). Appended after the user's own rc so the prelude can override
/// it; also embedded in the server's agent login-wrapper — one source of
/// truth for the guard semantics. The DONE guard stops nested integrated
/// shells from re-running the prelude; `[ -r ]` makes a missing file a
/// no-op rather than a startup error.
pub const PRELUDE_SNIPPET_POSIX: &str = "\
# Chimaera environment prelude: user-configured startup commands, run once\n\
# per session (the DONE guard covers nested shells; reconnect never re-runs\n\
# it because reattach is not a spawn).\n\
if [ -n \"${CHIMAERA_PRELUDE:-}\" ] && [ -z \"${CHIMAERA_PRELUDE_DONE:-}\" ] && [ -r \"$CHIMAERA_PRELUDE\" ]; then\n\
  export CHIMAERA_PRELUDE_DONE=1\n\
  . \"$CHIMAERA_PRELUDE\"\n\
fi\n";

/// Puts the session's shim dir (`CHIMAERA_SHIMS`, set by the daemon's spawn
/// env) back in front of PATH after the startup files, listed once: a login
/// profile reorders the PATH the spawn started with (macOS `path_helper`
/// moves the system directories to the front, which left the shim dir last),
/// and an rc may prepend its own. Nothing else in PATH moves. The loop is
/// for adjacent copies, which one substitution pass leaves behind. A PATH
/// that ends up empty yields the dir alone, never a trailing `:` (an empty
/// member is the cwd). bash 3.2 and zsh both run it verbatim.
const SHIMS_SNIPPET_POSIX: &str = r#"# The shim dir leads PATH again after the startup files reordered it.
if [ -n "${CHIMAERA_SHIMS:-}" ]; then
  __chimaera_path=":$PATH:"
  while :; do
    case "$__chimaera_path" in
      *":$CHIMAERA_SHIMS:"*) __chimaera_path=${__chimaera_path//":$CHIMAERA_SHIMS:"/:} ;;
      *) break ;;
    esac
  done
  __chimaera_path=${__chimaera_path#:}
  __chimaera_path=${__chimaera_path%:}
  PATH="$CHIMAERA_SHIMS${__chimaera_path:+:$__chimaera_path}"
  export PATH
  unset __chimaera_path
fi
"#;

/// The `--init-file` of a bash terminal, `@INTEGRATION@` standing for the
/// integration script's path as one single-quoted word ([`sh_quote`]), so a
/// `$`, a backtick or a quote in the path (a Windows user name may hold
/// them) is read as itself. bash reads no init file under `--login`, so
/// this file is the login startup: `/etc/profile`, then the first readable
/// of the three profiles, the files and order of a login bash. What it
/// cannot give: `shopt login_shell` stays off, `~/.bash_logout` is not run,
/// and bash has already read its system rc where it is built with one
/// (Debian's `/etc/bash.bashrc`), which `/etc/profile` then reads again.
///
/// `~/.bashrc` is then read unless that profile already sourced it, so it
/// runs once. Whether it did is read off the profile's text: a `.` or
/// `source` of a path ending in `/.bashrc`, outside a comment and outside a
/// quoted string, in the profile itself or in the `~/.profile` it sources.
/// Mentions that source nothing (an alias, a comment, an `echo` of a tip,
/// `/etc/bashrc`, `~/.bashrc.d`) don't count, because the two wrong guesses
/// are not equal: an rc read twice is what a shell opened inside a login
/// session does, an rc never read is a terminal without its aliases. Text
/// cannot tell a `source` on a branch the profile does not take.
///
/// The profile is sourced outside the loop that finds it, so a stray
/// `break` in one cannot end up steering this file.
const BASH_INIT: &str = r##"# Generated by chimaera: the --init-file for integrated bash sessions.
# bash reads no --init-file under --login, so this file reads what a login
# bash reads, in its order, then ~/.bashrc unless the profile sourced it.
if [ -r /etc/profile ]; then . /etc/profile; fi
__chimaera_sources() {
  command grep -Eq "^(([^#\"']|\"[^\"]*\"|'[^']*')*[;&|[:space:]])?(\\.|source)[[:space:]]+([^[:space:]]*/)?\\.$1([^[:alnum:]_.-]|\$)" "$2" 2>/dev/null
}
__chimaera_profile=
for __chimaera_p in "$HOME/.bash_profile" "$HOME/.bash_login" "$HOME/.profile"; do
  if [ -r "$__chimaera_p" ]; then __chimaera_profile=$__chimaera_p; break; fi
done
__chimaera_rc=1
if [ -n "$__chimaera_profile" ]; then
  if __chimaera_sources bashrc "$__chimaera_profile"; then
    __chimaera_rc=
  elif [ "$__chimaera_profile" != "$HOME/.profile" ] && __chimaera_sources profile "$__chimaera_profile" && __chimaera_sources bashrc "$HOME/.profile"; then
    __chimaera_rc=
  fi
fi
unset -f __chimaera_sources
unset __chimaera_p
if [ -n "$__chimaera_profile" ]; then . "$__chimaera_profile"; fi
if [ -n "$__chimaera_rc" ] && [ -r "$HOME/.bashrc" ]; then . "$HOME/.bashrc"; fi
unset __chimaera_profile __chimaera_rc
. @INTEGRATION@
"##;

/// `text` as one POSIX shell word that nothing inside expands: single
/// quotes, each `'` written as `'\''`. bash and zsh read it the same way
/// (zsh's `RC_QUOTES` changes only a doubled `''` inside quotes, which this
/// never writes).
fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// How to spawn a shell with integration injected.
#[derive(Clone, Debug)]
pub struct ShellLaunch {
    pub argv: Vec<String>,
    pub env: Vec<(String, String)>,
    /// The launch itself dot-sources the session's prelude file
    /// (`CHIMAERA_PRELUDE`) after the user's startup files: bash, zsh, fish
    /// (through its bash capture) and, on Windows, PowerShell after its
    /// profiles. A spawn that gets a launch without it (cmd.exe, an unknown
    /// shell) gets the prelude some other way or not at all.
    pub sources_prelude: bool,
}

/// The self-contained bash+zsh snippet for remote hosts.
pub fn snippet() -> String {
    format!(
        "# Chimaera shell integration (bash + zsh) — makes this shell report\n\
         # command boundaries, exit codes, and cwd to a chimaera terminal, so\n\
         # linked agents get a reliable command journal on this host too.\n\
         #\n\
         # Install on a remote host:\n\
         #   chimaera shell-integration | ssh HOST 'cat >> ~/.bashrc'   # bash\n\
         #   chimaera shell-integration | ssh HOST 'cat >> ~/.zshrc'    # zsh\n\
         if [ -n \"${{ZSH_VERSION:-}}\" ]; then\n{ZSH}\nelif [ -n \"${{BASH_VERSION:-}}\" ]; then\n{BASH}\nfi\n"
    )
}

/// Write `content` to `path` unless it already matches (keeps mtimes stable
/// and sourcing shells never see a half-written file thanks to the rename).
fn write_if_changed(path: &Path, content: &str) -> anyhow::Result<()> {
    if std::fs::read_to_string(path).is_ok_and(|cur| cur == content) {
        return Ok(());
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, content).with_context(|| format!("write {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("rename to {}", path.display()))?;
    Ok(())
}

/// A zsh ZDOTDIR-shim dotfile: source the user's counterpart (restoring
/// their ZDOTDIR while it runs, VS Code-style), then optionally the
/// integration.
fn zsh_shim(dotfile: &str, integration: Option<&Path>) -> String {
    let mut s = format!(
        "__chimaera_zdot=\"${{CHIMAERA_ORIG_ZDOTDIR:-$HOME}}\"\n\
         if [ -f \"$__chimaera_zdot/{dotfile}\" ]; then\n\
         \t__chimaera_own_zdotdir=\"$ZDOTDIR\"\n\
         \tZDOTDIR=\"$__chimaera_zdot\"\n\
         \t. \"$__chimaera_zdot/{dotfile}\"\n\
         \t# Respect an rc that intentionally re-homes ZDOTDIR; otherwise\n\
         \t# keep ours so the remaining startup files stay shimmed.\n\
         \tif [ \"$ZDOTDIR\" = \"$__chimaera_zdot\" ]; then\n\
         \t\tZDOTDIR=\"$__chimaera_own_zdotdir\"\n\
         \tfi\n\
         \tunset __chimaera_own_zdotdir\n\
         fi\n\
         unset __chimaera_zdot\n"
    );
    if let Some(integration) = integration {
        s.push_str(&format!(". {}\n", sh_quote(&integration.to_string_lossy())));
    }
    s
}

/// Materialize the integration files under `base` (normally the runtime
/// dir); idempotent. Returns the shell-integration directory.
pub fn materialize_in(base: &Path) -> anyhow::Result<PathBuf> {
    let dir = base.join("shell-integration");
    let zsh_dir = dir.join("zsh");
    let fish_dir = dir.join("fish-xdg").join("fish").join("vendor_conf.d");
    std::fs::create_dir_all(&zsh_dir).with_context(|| format!("mkdir {}", zsh_dir.display()))?;
    std::fs::create_dir_all(&fish_dir).with_context(|| format!("mkdir {}", fish_dir.display()))?;

    let bash_script = dir.join("integration.bash");
    let zsh_script = dir.join("integration.zsh");
    write_if_changed(&bash_script, BASH)?;
    write_if_changed(&zsh_script, ZSH)?;
    write_if_changed(&fish_dir.join("chimaera.fish"), FISH)?;
    if cfg!(windows) {
        write_if_changed(&dir.join("integration.ps1"), POWERSHELL)?;
        write_if_changed(
            &dir.join("bash-init-msys.sh"),
            &msys_bash_init(&bash_script),
        )?;
    }

    // Both shells end their startup the same way: the shim dir back in front
    // of PATH, then the environment prelude (last, so it can override the
    // startup files).
    let tail = format!("{SHIMS_SNIPPET_POSIX}{PRELUDE_SNIPPET_POSIX}");

    write_if_changed(
        &dir.join("bash-init.sh"),
        &format!(
            "{}{tail}",
            BASH_INIT.replace("@INTEGRATION@", &sh_quote(&bash_script.to_string_lossy()))
        ),
    )?;

    for dotfile in [".zshenv", ".zprofile", ".zlogout"] {
        write_if_changed(&zsh_dir.join(dotfile), &zsh_shim(dotfile, None))?;
    }
    // The tail belongs after the last startup file. In a login shell that is
    // .zlogin, which zsh reads after .zshrc; the .zshrc shim runs it only
    // when no .zlogin shim will: a shell that is not login (a `zsh` typed in
    // the terminal), or an rc that re-homed ZDOTDIR. Never from
    // .zshenv/.zprofile: those also run before the interactive rc. (A file
    // that `exec`s a new zsh while it is being sourced is out of reach, as
    // before: ZDOTDIR is the user's own for that moment, so the new shell
    // never sees the shim.)
    write_if_changed(
        &zsh_dir.join(".zshrc"),
        &format!(
            "{}if [[ ! -o login || \"$ZDOTDIR\" != {} ]]; then\n{tail}fi\n",
            zsh_shim(".zshrc", Some(&zsh_script)),
            sh_quote(&zsh_dir.to_string_lossy())
        ),
    )?;
    write_if_changed(
        &zsh_dir.join(".zlogin"),
        &format!("{}{tail}", zsh_shim(".zlogin", None)),
    )?;

    Ok(dir)
}

/// The variable that hands a PowerShell terminal its integration script's
/// path. The path never appears in PowerShell source, so it needs no
/// quoting: a single-quoted literal also ends at U+2018–U+201B, and a
/// profile folder like `O’Brien` would otherwise break the parse.
const PS_INTEGRATION_VAR: &str = "CHIMAERA_PS_INTEGRATION";

/// The PowerShell launch that dot-sources `script` after the user's profile
/// and stays interactive: the argv, and the variable that names the script
/// ([`PS_INTEGRATION_VAR`], removed once read so the shell's children never
/// see it).
///
/// The script is read as text and dot-sourced as a script block, so a
/// `RemoteSigned` or `Restricted` policy set by the person themselves (the
/// default on client Windows), which the process scope below outranks
/// anyway, never matters to it. `integration.ps1` loads the prelude the same
/// way. Its text is UTF-8 (Windows PowerShell reads a file without a BOM as
/// the ANSI code page). `-ExecutionPolicy Bypass`, process scope, is for the
/// user's own `$PROFILE`, a file the default policy on client Windows
/// refuses. A managed (Group Policy) policy that refuses unsigned scripts
/// outranks that flag, and then this launch is not used at all
/// ([`shell_launch_for`]): the shell starts plain, as the administrator's
/// policy says.
fn powershell_launch(shell: &str, script: &Path) -> (Vec<String>, (String, String)) {
    let argv = vec![
        shell.to_string(),
        "-NoLogo".to_string(),
        "-NoExit".to_string(),
        "-ExecutionPolicy".to_string(),
        "Bypass".to_string(),
        "-Command".to_string(),
        format!(
            "$__chimaera_ps = $env:{PS_INTEGRATION_VAR}; \
             Remove-Item -Path Env:{PS_INTEGRATION_VAR} -ErrorAction SilentlyContinue; \
             . ([ScriptBlock]::Create([string](Get-Content -LiteralPath $__chimaera_ps -Raw -Encoding UTF8))); \
             Remove-Variable -Name __chimaera_ps"
        ),
    ];
    let var = (
        PS_INTEGRATION_VAR.to_string(),
        script.to_string_lossy().into_owned(),
    );
    (argv, var)
}

/// cmd.exe's cwd report, OSC 7 in its prompt template: `$E` is ESC, `$P`
/// the current drive and folder (`C:\x y`; the pty's parser takes the
/// backslashes and raw spaces), and `$E\` the string terminator. Windows has
/// no other way to read a cmd tab's folder, which its name, link resolution
/// and restore follow.
const CMD_CWD_MARK: &str = "$E]7;file://localhost/$P$E\\";

/// The `PROMPT` a cmd.exe terminal gets: the cwd report ahead of the user's
/// own prompt (cmd's default `$P$G` when they set none), never twice when a
/// terminal's cmd starts another.
fn cmd_prompt(user: Option<&str>) -> String {
    let user = user.filter(|p| !p.is_empty()).unwrap_or("$P$G");
    if user.starts_with(CMD_CWD_MARK) {
        user.to_string()
    } else {
        format!("{CMD_CWD_MARK}{user}")
    }
}

/// The `--init-file` of a Git Bash (MSYS2, Cygwin) terminal on Windows: the
/// login startup of `BASH_INIT`, then the shim dir back in front of PATH.
/// Paths are written with forward slashes, which the MSYS runtime opens as
/// Windows paths. `CHIMAERA_SHIMS` is a Windows path while PATH inside the
/// shell is POSIX (`/c/...`), so the snippet runs on its `cygpath -u` form
/// and the variable gets its own value back afterwards. No prelude here: on
/// Windows the prelude is PowerShell, and the spawn lays its captured
/// environment over this shell's instead.
fn msys_bash_init(integration: &Path) -> String {
    let integration = integration.to_string_lossy().replace('\\', "/");
    let to_posix = r#"if [ -n "${CHIMAERA_SHIMS:-}" ] && command -v cygpath >/dev/null 2>&1; then
  __chimaera_shims_win="$CHIMAERA_SHIMS"
  CHIMAERA_SHIMS=$(cygpath -u "$CHIMAERA_SHIMS")
fi
"#;
    let back = r#"if [ -n "${__chimaera_shims_win:-}" ]; then
  CHIMAERA_SHIMS="$__chimaera_shims_win"
  unset __chimaera_shims_win
fi
"#;
    format!(
        "{}{to_posix}{SHIMS_SNIPPET_POSIX}{back}",
        BASH_INIT.replace("@INTEGRATION@", &sh_quote(&integration))
    )
}

/// Whether a Windows `bash.exe` is an MSYS2 or Cygwin bash (Git Bash), which
/// reads our init file, rather than WSL's `bash.exe` launcher in the Windows
/// directory: that one starts a Linux shell, which can't open a Windows path
/// and gets no integration. A bare `bash` (no folder) is taken for WSL's
/// too, since that is what `PATH` finds first on a stock system.
fn is_msys_bash(shell: &str) -> bool {
    let path = shell.replace('/', "\\").to_ascii_lowercase();
    if !path.contains('\\') {
        return false;
    }
    #[cfg(windows)]
    let windir = crate::win::windows_dir()
        .to_string_lossy()
        .to_ascii_lowercase();
    // Pure elsewhere: the Windows paths its tests name.
    #[cfg(not(windows))]
    let windir = r"c:\windows".to_string();
    !path.starts_with(&format!("{}\\", windir.trim_end_matches('\\')))
}

/// What Chimaera's integration does with a shell, read off its program path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flavor {
    /// Windows PowerShell or PowerShell 7, on Windows.
    PowerShell,
    /// Git Bash (MSYS2) or Cygwin bash, on Windows.
    MsysBash,
    Bash,
    Zsh,
    Fish,
    /// No integration: cmd.exe (its execs run in sentinel mode; only its
    /// cwd is reported, through `cmd_prompt`), WSL, and any shell the
    /// scripts don't cover. The terminal still works, with no command marks.
    Plain,
}

/// Whether `shell` is cmd.exe.
fn is_cmd(shell: &str) -> bool {
    let name = shell.rsplit(['/', '\\']).next().unwrap_or(shell);
    let name = name.to_ascii_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name) == "cmd"
}

impl Flavor {
    pub fn of(shell: &str) -> Flavor {
        let name = shell.rsplit(['/', '\\']).next().unwrap_or(shell);
        if cfg!(windows) {
            let name = name.to_ascii_lowercase();
            return match name.strip_suffix(".exe").unwrap_or(&name) {
                "powershell" | "pwsh" => Flavor::PowerShell,
                "bash" if is_msys_bash(shell) => Flavor::MsysBash,
                _ => Flavor::Plain,
            };
        }
        match name {
            "bash" => Flavor::Bash,
            "zsh" => Flavor::Zsh,
            "fish" => Flavor::Fish,
            _ => Flavor::Plain,
        }
    }

    /// Whether a terminal running this shell gets command marks and cwd
    /// reports.
    pub fn integrated(self) -> bool {
        self != Flavor::Plain
    }
}

/// Compose the launch for `shell` with integration injected, materializing
/// scripts under `base`. A [`Flavor::Plain`] shell launches as it is, except
/// cmd.exe, whose execs run in sentinel mode: it gets a `PROMPT` that reports
/// its cwd (`cmd_prompt`).
///
/// A PowerShell whose managed (Group Policy) execution policy refuses
/// unsigned scripts starts plain ([`powershell_refused`]). Blocking: it
/// writes the scripts when they changed and, on Windows, reads the policy.
pub fn shell_launch_for(shell: &str, base: &Path) -> anyhow::Result<ShellLaunch> {
    shell_launch_with(shell, base, powershell_refused(shell))
}

/// Whether `shell` is a PowerShell whose managed execution policy refuses
/// unsigned scripts (`win::powershell_policy_refuses`). Chimaera then loads
/// none of its own script text into that shell: the policy is the
/// administrator's, and the script block the launch would run steps around
/// it. Always false off Windows. Blocking (registry reads).
pub fn powershell_refused(shell: &str) -> bool {
    #[cfg(windows)]
    {
        Flavor::of(shell) == Flavor::PowerShell && crate::win::powershell_policy_refuses(shell)
    }
    #[cfg(not(windows))]
    {
        let _ = shell;
        false
    }
}

/// Whether a terminal running `shell` gets command marks and cwd reports:
/// its [`Flavor`] is integrated and, for PowerShell, the policy lets the
/// integration load. Blocking (registry reads on Windows).
pub fn integrates(shell: &str) -> bool {
    Flavor::of(shell).integrated() && !powershell_refused(shell)
}

/// [`shell_launch_for`] with the policy's answer given: `ps_refused` makes
/// a PowerShell start as itself (`-NoLogo` only), with no integration, no
/// prelude of its own and no `-ExecutionPolicy`, which no Group Policy
/// yields to. The spawn then lays a captured prelude over it as for cmd.exe
/// (none runs under that policy either).
fn shell_launch_with(shell: &str, base: &Path, ps_refused: bool) -> anyhow::Result<ShellLaunch> {
    let dir = materialize_in(base)?;
    let mut launch = ShellLaunch {
        argv: vec![shell.to_string()],
        env: Vec::new(),
        sources_prelude: false,
    };
    let flavor = Flavor::of(shell);
    match flavor {
        Flavor::PowerShell if ps_refused => {
            launch.argv.push("-NoLogo".to_string());
            return Ok(launch);
        }
        Flavor::PowerShell => {
            let (argv, var) = powershell_launch(shell, &dir.join("integration.ps1"));
            launch.argv = argv;
            launch.env.push(var);
        }
        // Git's `bin\bash.exe` is a launcher that sets MSYSTEM and PATH and
        // passes its arguments on to `usr\bin\bash.exe`.
        Flavor::MsysBash => {
            launch.argv.push("--init-file".to_string());
            launch.argv.push(
                dir.join("bash-init-msys.sh")
                    .to_string_lossy()
                    .replace('\\', "/"),
            );
        }
        Flavor::Bash => {
            // Not `--login`: bash would then ignore the init file, which
            // reads the login files itself (`BASH_INIT`).
            launch.argv.push("--init-file".to_string());
            launch
                .argv
                .push(dir.join("bash-init.sh").to_string_lossy().into_owned());
        }
        Flavor::Zsh => {
            launch.argv.push("-l".to_string());
            if let Some(orig) = std::env::var_os("ZDOTDIR") {
                launch.env.push((
                    "CHIMAERA_ORIG_ZDOTDIR".to_string(),
                    orig.to_string_lossy().into_owned(),
                ));
            }
            launch.env.push((
                "ZDOTDIR".to_string(),
                dir.join("zsh").to_string_lossy().into_owned(),
            ));
        }
        // fish stays as it was, not login: it has no profile file (every
        // fish reads `config.fish`), so only `status is-login` blocks and its
        // own macOS `/etc/paths` import are left out.
        Flavor::Fish => {
            let ours = dir.join("fish-xdg").to_string_lossy().into_owned();
            let value = match std::env::var("XDG_DATA_DIRS") {
                Ok(cur) if !cur.is_empty() => format!("{ours}:{cur}"),
                // fish falls back to its builtin defaults only when the var
                // is unset, so re-supply them alongside ours.
                _ => format!("{ours}:/usr/local/share:/usr/share"),
            };
            launch.env.push(("XDG_DATA_DIRS".to_string(), value));
        }
        Flavor::Plain if cfg!(windows) && is_cmd(shell) => {
            let user = std::env::var("PROMPT").ok();
            launch
                .env
                .push(("PROMPT".to_string(), cmd_prompt(user.as_deref())));
        }
        Flavor::Plain => {}
    }
    // Git Bash on Windows gets the captured prelude instead (it is
    // PowerShell there).
    launch.sources_prelude = matches!(
        flavor,
        Flavor::PowerShell | Flavor::Bash | Flavor::Zsh | Flavor::Fish
    );
    Ok(launch)
}

/// [`shell_launch_for`] on the user's real login shell under the runtime dir.
/// Resolved via [`crate::login_shell`] (passwd-backed) rather than raw
/// `$SHELL`, so a daemon launched from Finder/launchd — where `$SHELL` is
/// often absent — still opens the user's actual shell, not a `/bin/sh`/bash
/// stand-in.
pub fn shell_launch() -> anyhow::Result<ShellLaunch> {
    shell_launch_for(&crate::login_shell(), &crate::runtime_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_base(label: &str) -> PathBuf {
        let dir = crate::test_support::temp_path(format!(
            "chimaera-shellint-{label}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn materialize_is_idempotent_and_complete() {
        let base = test_base("mat");
        let dir = materialize_in(&base).unwrap();
        let first = std::fs::metadata(dir.join("integration.bash"))
            .unwrap()
            .modified()
            .unwrap();
        for f in [
            "integration.bash",
            "integration.zsh",
            "bash-init.sh",
            "zsh/.zshenv",
            "zsh/.zprofile",
            "zsh/.zshrc",
            "zsh/.zlogin",
            "zsh/.zlogout",
            "fish-xdg/fish/vendor_conf.d/chimaera.fish",
        ] {
            assert!(dir.join(f).is_file(), "{f} missing");
        }
        assert_eq!(dir.join("integration.ps1").is_file(), cfg!(windows));
        // Re-materializing rewrites nothing.
        materialize_in(&base).unwrap();
        let second = std::fs::metadata(dir.join("integration.bash"))
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(first, second);
        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn flavor_per_shell_and_os() {
        let windows = cfg!(windows);
        for (shell, unix, win) in [
            ("/bin/zsh", Flavor::Zsh, Flavor::Plain),
            ("/opt/homebrew/bin/bash", Flavor::Bash, Flavor::MsysBash),
            ("/usr/bin/fish", Flavor::Fish, Flavor::Plain),
            ("/bin/tcsh", Flavor::Plain, Flavor::Plain),
            ("/usr/local/bin/pwsh", Flavor::Plain, Flavor::PowerShell),
            (
                r"C:\Program Files\Git\bin\bash.exe",
                Flavor::Plain,
                Flavor::MsysBash,
            ),
            (r"C:\Windows\System32\cmd.exe", Flavor::Plain, Flavor::Plain),
            (r"C:\Windows\System32\wsl.exe", Flavor::Plain, Flavor::Plain),
            (
                r"C:\WINDOWS\system32\WindowsPowerShell\v1.0\PowerShell.EXE",
                Flavor::Plain,
                Flavor::PowerShell,
            ),
        ] {
            let want = if windows { win } else { unix };
            assert_eq!(Flavor::of(shell), want, "{shell}");
        }
        if windows {
            let windir = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
            let wsl_bash = format!(r"{windir}\System32\bash.exe");
            assert_eq!(Flavor::of(&wsl_bash), Flavor::Plain);
            assert_eq!(Flavor::of("bash.exe"), Flavor::Plain);
        }
        assert!(!Flavor::Plain.integrated());
        assert!(Flavor::MsysBash.integrated());
    }

    #[test]
    fn powershell_launch_names_the_script_outside_the_source() {
        // Every spelling of PowerShell's single quote: none reaches the argv.
        for name in [
            "O'Brien",
            "O\u{2018}Brien",
            "O’Brien",
            "O\u{201A}Brien",
            "O\u{201B}Brien",
        ] {
            let script = format!("C:/Users/{name}/rt/integration.ps1");
            let (argv, var) = powershell_launch("pwsh.exe", Path::new(&script));
            assert_eq!(
                argv[..6],
                [
                    "pwsh.exe",
                    "-NoLogo",
                    "-NoExit",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-Command",
                ]
            );
            assert!(!argv[6].contains("Brien"), "{argv:?}");
            assert!(argv[6].contains(&format!("$env:{PS_INTEGRATION_VAR}")));
            assert_eq!(var, (PS_INTEGRATION_VAR.to_string(), script));
        }
        assert!(POWERSHELL.contains("133;D;"));
        assert!(POWERSHELL.contains("633;E;"));
        assert!(POWERSHELL.contains("PSConsoleHostReadLine"));
    }

    #[test]
    #[cfg(windows)]
    fn windows_launch_shapes() {
        let base = test_base("winlaunch");
        let ps = r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe";
        let launch = shell_launch_with(ps, &base, false).unwrap();
        assert!(launch.sources_prelude);
        assert_eq!(launch.argv[0], ps);
        assert_eq!(launch.argv[5], "-Command");
        assert_eq!(launch.env.len(), 1);
        assert_eq!(launch.env[0].0, PS_INTEGRATION_VAR);
        assert!(launch.env[0].1.ends_with("integration.ps1"));
        let pwsh =
            shell_launch_with("C:/Program Files/PowerShell/7/PWSH.EXE", &base, false).unwrap();
        assert_eq!(pwsh.argv.len(), 7);
        let cmd = shell_launch_for(r"C:\Windows\system32\cmd.exe", &base).unwrap();
        assert_eq!(cmd.argv, vec![r"C:\Windows\system32\cmd.exe"]);
        assert_eq!(cmd.env.len(), 1);
        assert_eq!(cmd.env[0].0, "PROMPT");
        assert!(cmd.env[0].1.starts_with(CMD_CWD_MARK));
        assert!(!cmd.sources_prelude, "cmd.exe gets the captured prelude");
        let git_bash = r"C:\Program Files\Git\bin\bash.exe";
        let bash = shell_launch_for(git_bash, &base).unwrap();
        assert_eq!(bash.argv[..2], [git_bash, "--init-file"]);
        assert!(
            bash.argv[2].ends_with("/bash-init-msys.sh"),
            "{:?}",
            bash.argv
        );
        assert!(!bash.argv[2].contains('\\'));
        assert!(!bash.sources_prelude, "Git Bash gets the captured prelude");
        let init = std::fs::read_to_string(&bash.argv[2]).unwrap();
        assert!(init.contains("integration.bash'\n"), "{init}");
        assert!(init.contains("cygpath -u"));
        assert!(
            !init.contains("CHIMAERA_PRELUDE"),
            "no POSIX prelude on Windows"
        );
        // WSL's launchers start a Linux shell: plain.
        let windir = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        for wsl in [
            format!(r"{windir}\System32\bash.exe"),
            "bash.exe".to_string(),
        ] {
            let launch = shell_launch_for(&wsl, &base).unwrap();
            assert_eq!(launch.argv, vec![wsl.clone()]);
        }
        std::fs::remove_dir_all(&base).ok();
    }

    /// Under a managed policy that refuses unsigned scripts, PowerShell
    /// starts as itself: no script block, no variable naming a script, no
    /// `-ExecutionPolicy`, no prelude of its own. Every other shell's launch
    /// is unchanged by the answer.
    #[test]
    fn a_refusing_managed_policy_starts_powershell_plain() {
        let base = test_base("ps-refused");
        let shells = [
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
            "C:/Program Files/PowerShell/7/pwsh.exe",
            r"C:\Windows\system32\cmd.exe",
            r"C:\Program Files\Git\bin\bash.exe",
            "/bin/zsh",
            "/bin/bash",
        ];
        for shell in shells {
            let plain = shell_launch_with(shell, &base, true).unwrap();
            let open = shell_launch_with(shell, &base, false).unwrap();
            if Flavor::of(shell) == Flavor::PowerShell {
                assert_eq!(plain.argv, [shell, "-NoLogo"]);
                assert!(plain.env.is_empty(), "{:?}", plain.env);
                assert!(!plain.sources_prelude);
                assert!(open.argv.len() > 2 && open.sources_prelude);
            } else {
                assert_eq!(plain.argv, open.argv, "{shell}");
                assert_eq!(plain.env, open.env, "{shell}");
                assert_eq!(plain.sources_prelude, open.sources_prelude, "{shell}");
            }
        }
        if !cfg!(windows) {
            assert!(shells.iter().all(|s| !powershell_refused(s)));
        }
        std::fs::remove_dir_all(&base).ok();
    }

    /// The init files name the integration script as one single-quoted
    /// word: a `$`, a backtick or a quote in the path (a Windows user name
    /// may hold the first two) is never expanded.
    #[test]
    fn init_files_quote_the_integration_path_as_one_literal_word() {
        assert_eq!(sh_quote("C:/Users/Jo$h"), "'C:/Users/Jo$h'");
        assert_eq!(sh_quote("a'b"), r"'a'\''b'");
        let init = msys_bash_init(Path::new(r"C:\Users\Jo$h `x` O'Neil\rt\integration.bash"));
        assert!(
            init.contains("\n. 'C:/Users/Jo$h `x` O'\\''Neil/rt/integration.bash'\n"),
            "{init}"
        );
        assert!(!init.contains("@INTEGRATION@"));
    }

    #[test]
    fn cmd_prompt_reports_the_cwd_ahead_of_the_users_prompt() {
        assert_eq!(cmd_prompt(None), format!("{CMD_CWD_MARK}$P$G"));
        assert_eq!(cmd_prompt(Some("")), format!("{CMD_CWD_MARK}$P$G"));
        assert_eq!(
            cmd_prompt(Some("$T $P$G")),
            format!("{CMD_CWD_MARK}$T $P$G")
        );
        // A terminal's cmd that starts another keeps one report.
        let ours = cmd_prompt(None);
        assert_eq!(cmd_prompt(Some(&ours)), ours);
    }

    /// cmd.exe expands the template into an OSC 7 the pty's parser reads:
    /// ESC ] 7 ; file://localhost/<cwd> ESC \.
    #[test]
    #[cfg(windows)]
    fn cmd_prompt_expands_to_osc7() {
        let dir = crate::paths::canonicalize(&std::env::temp_dir()).unwrap();
        // An interactive cmd reading a closed stdin prints one prompt, then ends.
        let out = crate::proc::command("cmd.exe")
            .arg("/d")
            .env("PROMPT", cmd_prompt(None))
            .current_dir(&dir)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        let want = format!(
            "\x1b]7;file://localhost/{}\x1b\\",
            dir.display().to_string().trim_end_matches('\\')
        );
        assert!(text.contains(&want), "{text:?}");
    }

    /// The script parses and runs under the PowerShell this machine has
    /// (5.1 at least): with redirected stdin PSReadLine is absent, so the
    /// wrapped prompt reports only the cwd, in the drive-URL form.
    #[test]
    #[cfg(windows)]
    fn powershell_prompt_reports_cwd() {
        let base = test_base("psprompt");
        let dir = materialize_in(&base).unwrap();
        let script = dir.join("integration.ps1");
        let out = std::process::Command::new("powershell.exe")
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
            ])
            .arg(format!(
                ". '{}'; . '{}'; Set-Location C:\\Windows; [Console]::Out.Write((prompt))",
                script.display(),
                script.display()
            ))
            .output()
            .expect("run powershell");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.trim().is_empty(), "stderr: {stderr}");
        assert!(stdout.contains("\x1b]7;file://"), "{stdout:?}");
        assert!(stdout.contains("/C:/Windows\x07"), "{stdout:?}");
        assert!(stdout.contains("PS C:\\Windows>"), "{stdout:?}");
        assert!(
            !stdout.contains("133;A"),
            "no PSReadLine, no prompt marks: {stdout:?}"
        );
        std::fs::remove_dir_all(&base).ok();
    }

    /// A runtime dir under a profile like `O’Brien` (PowerShell reads U+2019
    /// as a single quote): the terminal's launch still dot-sources the
    /// integration script, and the variable that named it is gone after.
    #[test]
    #[cfg(windows)]
    fn powershell_launch_survives_a_curly_apostrophe_in_the_path() {
        let base = test_base("ps-O\u{2019}Brien \u{2018}x\u{201B}");
        let launch = shell_launch_with("powershell.exe", &base, false).unwrap();
        assert!(launch.env[0].1.contains('\u{2019}'));
        let command = launch.argv.last().unwrap();
        let out = std::process::Command::new("powershell.exe")
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
            ])
            .arg(format!(
                "{command}; [Console]::Out.Write([string]$global:__chimaera_integration + '|' + \
                 [string](Test-Path Env:{PS_INTEGRATION_VAR}) + '|' + \
                 [string](Test-Path Variable:__chimaera_ps))"
            ))
            .envs(launch.env.iter().map(|(k, v)| (k, v)))
            .stdin(std::process::Stdio::null())
            .output()
            .expect("run powershell");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.trim().is_empty(), "stderr: {stderr}");
        assert_eq!(
            stdout.lines().last().unwrap_or_default(),
            "True|False|False",
            "{stdout:?}"
        );
        std::fs::remove_dir_all(&base).ok();
    }

    /// A policy that refuses unsigned script files at process scope
    /// (`PSExecutionPolicyPreference`), not a managed one, with
    /// `-ExecutionPolicy` left out: the integration script and the prelude
    /// still load, because they run as script blocks read from their text,
    /// not as files. (A managed policy that refuses them starts the shell
    /// plain instead: `a_refusing_managed_policy_starts_powershell_plain`.)
    #[test]
    #[cfg(windows)]
    fn powershell_integration_loads_where_the_policy_refuses_script_files() {
        let base = test_base("ps-allsigned");
        let launch = shell_launch_with("powershell.exe", &base, false).unwrap();
        let prelude = base.join("prelude.ps1");
        std::fs::write(&prelude, "\u{FEFF}$env:FROM_PRELUDE = 'caf\u{e9}'\n").unwrap();
        let command = launch.argv.last().unwrap();
        let out = std::process::Command::new("powershell.exe")
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"])
            .arg(format!(
                "{command}; [Console]::Out.Write([string](Get-ExecutionPolicy) + '|' + \
                 [string]$global:__chimaera_integration + '|' + \
                 [string][int][char]$env:FROM_PRELUDE[3])"
            ))
            .envs(launch.env.iter().map(|(k, v)| (k, v)))
            .env("PSExecutionPolicyPreference", "AllSigned")
            // Under a PowerShell 7 parent (CI's shell) the inherited value
            // names PowerShell 7's modules, and Windows PowerShell then
            // cannot load the one `Get-ExecutionPolicy` lives in. Unset, it
            // builds its own.
            .env_remove("PSModulePath")
            .env("CHIMAERA_PRELUDE", &prelude)
            .env_remove("CHIMAERA_PRELUDE_DONE")
            .stdin(std::process::Stdio::null())
            .output()
            .expect("run powershell");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stdout.contains("AllSigned|True|233"),
            "stdout: {stdout:?} stderr: {stderr}"
        );
        std::fs::remove_dir_all(&base).ok();
    }

    /// A PowerShell terminal: after the profile (here dot-sourced first, as
    /// the shell loads it before `-Command`), the integration script puts
    /// the shim dir back in front of PATH and dot-sources the prelude once,
    /// so it overrides what the profile set and its functions stay; a
    /// prelude that throws is reported and the shell goes on.
    #[test]
    #[cfg(windows)]
    fn powershell_sources_the_prelude_after_the_profile() {
        let base = test_base("psprelude");
        let dir = materialize_in(&base).unwrap();
        let script = dir.join("integration.ps1");
        let profile = base.join("profile.ps1");
        std::fs::write(
            &profile,
            "$env:JAVA_HOME = 'from-profile'\n$env:Path = 'C:\\profile-first;' + $env:Path\n",
        )
        .unwrap();
        let prelude = base.join("prelude.ps1");
        std::fs::write(
            &prelude,
            "\u{FEFF}$env:JAVA_HOME = 'from-prelude'\nfunction global:Get-FromPrelude { 'hello' }\n$env:RUNS = [string]([int]$env:RUNS + 1)\nthrow 'late'\n",
        )
        .unwrap();
        let out = std::process::Command::new("powershell.exe")
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
            ])
            .arg(format!(
                ". '{}'; . '{}'; $global:__chimaera_integration = $null; . '{}'; \
                 [Console]::Out.Write($env:JAVA_HOME + '|' + (Get-FromPrelude) + '|' + $env:RUNS + '|' + ($env:Path -split ';')[0])",
                profile.display(),
                script.display(),
                script.display()
            ))
            .env("CHIMAERA_PRELUDE", &prelude)
            .env_remove("CHIMAERA_PRELUDE_DONE")
            .env("CHIMAERA_SHIMS", r"C:\chimaera-shims")
            .output()
            .expect("run powershell");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            stdout.lines().last().unwrap_or_default(),
            r"from-prelude|hello|1|C:\chimaera-shims",
            "stderr: {stderr}"
        );
        assert!(stderr.contains("late"), "the throw is reported: {stderr}");
        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    #[cfg(unix)]
    fn launch_shapes_per_shell() {
        let base = test_base("launch");

        // bash: interactive with our init file, never `--login` (bash would
        // then ignore the init file, which reads the login files itself).
        let bash = shell_launch_for("/bin/bash", &base).unwrap();
        assert_eq!(bash.argv.len(), 3, "{:?}", bash.argv);
        assert_eq!(bash.argv[0], "/bin/bash");
        assert_eq!(bash.argv[1], "--init-file");
        assert!(bash.argv[2].ends_with("bash-init.sh"));
        assert!(bash.env.is_empty());

        // zsh: a login shell through the ZDOTDIR shim.
        let zsh = shell_launch_for("/bin/zsh", &base).unwrap();
        assert_eq!(zsh.argv, vec!["/bin/zsh", "-l"]);
        assert!(zsh
            .env
            .iter()
            .any(|(k, v)| k == "ZDOTDIR" && v.ends_with("shell-integration/zsh")));

        // fish: unchanged, not login.
        let fish = shell_launch_for("/opt/homebrew/bin/fish", &base).unwrap();
        assert_eq!(fish.argv, vec!["/opt/homebrew/bin/fish"]);
        assert!(fish
            .env
            .iter()
            .any(|(k, v)| k == "XDG_DATA_DIRS" && v.contains("fish-xdg")));

        // Unknown shells spawn plain.
        let other = shell_launch_for("/bin/tcsh", &base).unwrap();
        assert_eq!(other.argv, vec!["/bin/tcsh"]);
        assert!(other.env.is_empty());

        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn snippet_contains_both_shells_and_dispatch() {
        let s = snippet();
        assert!(s.contains("ZSH_VERSION"));
        assert!(s.contains("BASH_VERSION"));
        assert!(s.contains("add-zsh-hook"));
        assert!(s.contains("PROMPT_COMMAND"));
        assert!(s.contains("133;D"));
    }

    #[test]
    fn prelude_hook_reaches_every_shell() {
        // bash + zsh source the POSIX snippet after the user's rc; fish
        // carries its own env-capture handler. All three must be guarded.
        let base = test_base("prelude");
        let dir = materialize_in(&base).unwrap();

        let bash_init = std::fs::read_to_string(dir.join("bash-init.sh")).unwrap();
        let zshrc = std::fs::read_to_string(dir.join("zsh/.zshrc")).unwrap();
        let zlogin = std::fs::read_to_string(dir.join("zsh/.zlogin")).unwrap();
        // The last thing a terminal's startup does: the shim dir back in
        // front of PATH, then the prelude. For a login zsh that is the end
        // of .zlogin, the last startup file it reads.
        let tail = format!("{SHIMS_SNIPPET_POSIX}{PRELUDE_SNIPPET_POSIX}");
        for (label, content) in [("bash-init.sh", &bash_init), ("zsh/.zlogin", &zlogin)] {
            assert!(
                content.ends_with(&tail),
                "{label} must end with the shim dir + prelude block"
            );
        }
        // .zshrc carries the same tail for a shell with no .zlogin shim to
        // come (not login, or ZDOTDIR re-homed), and only for that one.
        let guard = zshrc
            .find("if [[ ! -o login || \"$ZDOTDIR\" != ")
            .expect("the .zshrc tail is guarded");
        assert!(zshrc.ends_with(&format!("{tail}fi\n")), "{zshrc}");
        assert!(zshrc.find("integration.zsh").unwrap() < guard);
        assert!(guard < zshrc.find("CHIMAERA_PRELUDE").unwrap());
        // The user's own files source BEFORE the tail (order is the contract).
        let at = |hay: &str, needle: &str| hay.find(needle).unwrap_or_else(|| panic!("{needle}"));
        assert!(at(&bash_init, ". /etc/profile") < at(&bash_init, ". \"$__chimaera_profile\""));
        assert!(
            at(&bash_init, ". \"$__chimaera_profile\"") < at(&bash_init, ". \"$HOME/.bashrc\"")
        );
        assert!(at(&bash_init, ". \"$HOME/.bashrc\"") < at(&bash_init, "integration.bash"));
        assert!(at(&bash_init, "integration.bash") < at(&bash_init, "CHIMAERA_SHIMS"));
        assert!(at(&zshrc, ".zshrc") < at(&zshrc, "CHIMAERA_PRELUDE"));
        assert!(at(&zlogin, ".zlogin") < at(&zlogin, "CHIMAERA_PRELUDE"));
        // The other zsh files are forwarded, never given the tail.
        for other in [".zshenv", ".zprofile", ".zlogout"] {
            let content = std::fs::read_to_string(dir.join("zsh").join(other)).unwrap();
            assert!(content.contains(other), "{other} must forward");
            assert!(!content.contains("CHIMAERA_PRELUDE"), "{other}");
        }

        for probe in ["CHIMAERA_PRELUDE", "CHIMAERA_PRELUDE_DONE"] {
            assert!(PRELUDE_SNIPPET_POSIX.contains(probe));
            assert!(FISH.contains(probe), "fish handler missing {probe}");
        }
        // fish must defer past config.fish (conf.d loads first) and
        // self-erase so the prelude runs exactly once.
        assert!(FISH.contains("--on-event fish_prompt"));
        assert!(FISH.contains("functions -e __chimaera_prelude"));

        std::fs::remove_dir_all(&base).ok();
    }

    /// A Git Bash terminal's startup runs on Windows: the init file loads,
    /// the integration marks a command, and the cwd report is the Windows
    /// path (`/c:/…`, which the daemon reads as `C:/…`), not MSYS's `/c/…`.
    /// The runtime dir's path holds a `$`, a backtick and a quote, as a
    /// profile folder may: the init file still finds the integration.
    /// Skipped where Git isn't installed, except under CI, whose Windows
    /// image has it: a missing Git there fails rather than passing silently.
    #[test]
    #[cfg(windows)]
    fn git_bash_reports_a_windows_cwd() {
        use std::io::Write;
        use std::process::{Command, Stdio};

        let git_bash = std::env::var("ProgramFiles")
            .map(|p| PathBuf::from(p).join(r"Git\bin\bash.exe"))
            .ok()
            .filter(|p| p.is_file());
        let Some(git_bash) = git_bash else {
            assert!(
                std::env::var_os("CI").is_none(),
                "no Git Bash under %ProgramFiles%\\Git on a CI runner"
            );
            eprintln!("skipped: no Git Bash");
            return;
        };
        let base = test_base("gitbash-$x `y` O'Neil");
        let launch = shell_launch_for(&git_bash.to_string_lossy(), &base).unwrap();
        let mut child = Command::new(&launch.argv[0])
            .args(&launch.argv[1..])
            .arg("-i")
            .env("CHIMAERA_SHIMS", base.to_string_lossy().as_ref())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"cd /c/Windows\necho shims=$CHIMAERA_SHIMS\nexit\n")
            .unwrap();
        let out = child.wait_with_output().unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(text.contains("/c%3A/Windows\x07"), "{text}");
        assert!(text.contains("\x1b]133;D;0\x07"), "{text}");
        // The variable keeps its Windows form for what the shell starts.
        let want = format!("shims={}", base.to_string_lossy());
        assert!(text.contains(&want), "{text}");
        std::fs::remove_dir_all(&base).ok();
    }

    /// Drive a real interactive bash (`-i`, piped stdin — PROMPT_COMMAND and
    /// the DEBUG trap run without a pty) with `prelude` sourced before the
    /// integration and `epilogue` after (both simulate a user rc), typing
    /// `commands`. Returns combined stdout+stderr (marks land on both).
    #[cfg(unix)]
    fn bash_probe(label: &str, prelude: &str, epilogue: &str, commands: &str) -> String {
        use std::io::Write;
        use std::process::{Command, Stdio};

        let dir = test_base(label);
        std::fs::write(dir.join("integration.bash"), BASH).unwrap();
        let rc = dir.join("rc.sh");
        std::fs::write(
            &rc,
            format!(
                "{prelude}\n. \"{}\"\n{epilogue}\n",
                dir.join("integration.bash").display()
            ),
        )
        .unwrap();
        let mut child = Command::new("bash")
            .args(["--noprofile", "--init-file"])
            .arg(&rc)
            .arg("-i")
            .env_remove("PROMPT_COMMAND")
            .env_remove("CHIMAERA_INTEGRATION")
            .env_remove("BASH_ENV")
            .env("TERM", "xterm-256color")
            .env("HISTFILE", "")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn bash");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(commands.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        std::fs::remove_dir_all(&dir).ok();
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    }

    /// The command-start hook must be the DEBUG trap (works on every bash
    /// since 3.2, unlike PS0 which needs 4.4), installed at source time
    /// and re-armed from PROMPT_COMMAND — asserted against the running
    /// bash, whatever version the host has.
    #[test]
    #[cfg(unix)]
    fn bash_debug_hook_installed_and_rearmed() {
        let out = bash_probe(
            "hook",
            "",
            "",
            "trap -p DEBUG\nprintf 'PC=%s\\n' \"$PROMPT_COMMAND\"\n",
        );
        assert!(out.contains("__chimaera_preexec"), "hook missing: {out}");
        assert!(
            out.contains(r#"trap "$__chimaera_debug_chain" DEBUG"#),
            "re-arm missing from PROMPT_COMMAND: {out}"
        );
    }

    /// The login-node scenario on a production cluster: a site rc has already installed a
    /// DEBUG trap whose handler calls functions (user-audit shells). The
    /// integration must still emit command-start/done marks — on bash < 4.4
    /// that takes the prompt-time re-arm, because trap changes made while an
    /// rc is sourced get silently reverted there — and the site's handler
    /// must keep running (chained).
    #[test]
    #[cfg(unix)]
    fn bash_marks_survive_hostile_audit_trap() {
        let prelude = r#"
user_audit() { local CMD; CMD=$(HISTTIMEFORMAT='' builtin history 1); : "$CMD"; }
debug_trap() { local _orig=$1; user_audit; echo AUDIT-RAN; : "$_orig"; }
trap 'debug_trap "$_"' DEBUG
PROMPT_COMMAND='RET=$?; : logger-standin'
"#;
        let out = bash_probe("hostile", prelude, "", "echo mark-test\n");
        assert!(out.contains("\x1b]133;C"), "no command-start mark: {out}");
        assert!(out.contains("\x1b]133;D;0"), "no done mark: {out}");
        assert!(
            out.contains("\x1b]633;E;echo mark-test"),
            "no command report: {out}"
        );
        assert!(out.contains("AUDIT-RAN"), "prior trap not chained: {out}");
    }

    /// A prior PROMPT_COMMAND that re-traps DEBUG at every prompt (site rc
    /// machinery runs before the integration wraps around it): the per-
    /// prompt re-arm executes after it, so the hook must win on every bash
    /// — commands still carry a command-start mark directly before their
    /// output. Without the re-arm, the thief keeps the trap on bash >= 4.4.
    #[test]
    #[cfg(unix)]
    fn bash_rearm_beats_prompt_time_trap_thief() {
        let prelude = "PROMPT_COMMAND='trap : DEBUG'";
        let out = bash_probe("thief", prelude, "", "echo first\necho recovered\n");
        assert!(
            out.contains("\x1b]133;C\x07recovered"),
            "re-arm did not keep the hook: {out:?}"
        );
    }

    /// Off MSYS and Cygwin the cwd report is `$PWD` as it is, chosen when the
    /// script is sourced: the helper sets a variable and runs no command
    /// substitution, so a prompt forks once (the URL encoding), not twice.
    #[test]
    #[cfg(unix)]
    fn bash_cwd_report_is_pwd_with_no_extra_fork() {
        let out = bash_probe("cwd", "", "", "declare -f __chimaera_cwd\ncd /tmp\n");
        let body = out
            .split("__chimaera_cwd ()")
            .nth(1)
            .unwrap_or_else(|| panic!("no helper: {out}"));
        let body = &body[..body.find('}').unwrap_or(body.len())];
        assert!(!body.contains("$("), "a substitution in the helper: {body}");
        assert!(
            !body.contains("cygpath"),
            "the MSYS helper off Windows: {body}"
        );
        assert!(out.contains("\x1b]7;file://"), "no cwd report: {out:?}");
        assert!(out.contains("/tmp\x07"), "{out:?}");
    }

    /// A bash terminal whose runtime dir's path holds a `$`, a backtick and
    /// a quote still sources the integration from its init file.
    #[test]
    #[cfg(unix)]
    fn bash_terminal_sources_the_integration_from_a_path_with_shell_characters() {
        let s = startup_probe(
            "bash-$x `y` O'Neil",
            "/bin/bash",
            &[(".bashrc", &mark("rc"))],
        )
        .expect("bash");
        assert_eq!(s.order, ">rc>prelude", "{s:?}");
        assert!(s.out.contains("\x1b]133;A"), "no prompt mark: {s:?}");
    }

    /// A scalar PROMPT_COMMAND ending in `;` (common in rc files: `history
    /// -a;`) or in a `# comment` must not break the chain: a `; ` separator
    /// made `;;` a syntax error at every prompt, or let the comment swallow
    /// the re-arm, so no command ever got its C/D marks.
    #[test]
    #[cfg(unix)]
    fn bash_scalar_prompt_command_with_trailing_semicolon_or_comment_keeps_marks() {
        for prelude in [
            r#"PROMPT_COMMAND='printf "PC-RAN\n";'"#,
            r#"PROMPT_COMMAND='printf "PC-RAN\n" # trailing comment'"#,
        ] {
            let out = bash_probe(
                "prompt-scalar-tail",
                prelude,
                "",
                "(exit 5)\nprintf '\\nCOMMAND_OUTPUT\\n'\n",
            );
            assert!(!out.contains("syntax error"), "{prelude}: {out:?}");
            assert!(out.contains("PC-RAN"), "{prelude}: {out:?}");
            assert!(out.contains("\x1b]133;D;5\x07"), "{prelude}: {out:?}");
            assert!(out.lines().any(|line| line == "COMMAND_OUTPUT"), "{out:?}");
        }
    }

    /// Modern distro rc files use indexed PROMPT_COMMAND arrays. A scalar
    /// replacement only changes index zero, so a later entry would consume the
    /// preexec arm while the prompt is still rendering. Preserve sparse entries
    /// in execution order and the status observed by their first handler.
    #[test]
    #[cfg(unix)]
    fn bash_prompt_command_array_keeps_order_status_and_final_arm() {
        let prelude = r#"
first_prompt() { local status=$?; printf 'FIRST:%s\n' "$status"; return "$status"; }
second_prompt() { printf 'SECOND\n'; }
PROMPT_COMMAND=([0]="first_prompt # keep this comment" [5]=second_prompt)
"#;
        let out = bash_probe(
            "prompt-array",
            prelude,
            "",
            r#"if [[ ${#PROMPT_COMMAND[@]} = 1 && $PROMPT_COMMAND = '__chimaera_precmd'*'first_prompt # keep this comment'*'second_prompt'*'trap "$__chimaera_debug_chain" DEBUG; __chimaera_arm' ]]; then printf '\nARRAY_LAYOUT_OK\n'; fi
(exit 7)
printf '\nCOMMAND_OUTPUT\n'
"#,
        );
        assert!(out.lines().any(|line| line == "ARRAY_LAYOUT_OK"), "{out:?}");
        assert!(out.contains("FIRST:7\nSECOND\n"), "{out:?}");
        assert!(out.contains("\x1b]133;D;7\x07"), "{out:?}");
        assert!(out.lines().any(|line| line == "COMMAND_OUTPUT"), "{out:?}");
    }

    /// What a startup run left behind, read back from one `RESULT:` line.
    #[cfg(unix)]
    #[derive(Debug)]
    struct Startup {
        /// The order the fixture startup files ran in, `>`-separated.
        order: String,
        path: Vec<String>,
        prelude_done: String,
        out: String,
    }

    /// Start `shell` the way a terminal starts it (`shell_launch_for`), on a
    /// throwaway HOME holding `files`, from an environment no profile ran in,
    /// and report what its startup files left. Each fixture file appends its
    /// name to `ORDER`; the prelude appends `prelude`. `None` when the shell
    /// is not installed (zsh on a CI image).
    #[cfg(unix)]
    fn startup_probe(label: &str, shell: &str, files: &[(&str, &str)]) -> Option<Startup> {
        use std::io::Write;
        use std::process::{Command, Stdio};

        if !Path::new(shell).is_file() {
            return None;
        }
        let base = test_base(label);
        let home = base.join("home");
        std::fs::create_dir_all(&home).unwrap();
        for (name, body) in files {
            std::fs::write(home.join(name), body).unwrap();
        }
        let prelude = base.join("prelude.sh");
        std::fs::write(&prelude, "export ORDER=\"${ORDER:-}>prelude\"\n").unwrap();
        let shims = base.join("shims");
        std::fs::create_dir_all(&shims).unwrap();

        let launch = shell_launch_for(shell, &base).unwrap();
        let mut child = Command::new(&launch.argv[0])
            .args(&launch.argv[1..])
            .arg("-i")
            .env_clear()
            .envs(launch.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .env("HOME", &home)
            .env("TERM", "xterm-256color")
            .env("HISTFILE", "")
            // What the daemon's spawn env sets: the shim dir leads PATH.
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", shims.display()),
            )
            .env("CHIMAERA_SHIMS", &shims)
            .env("CHIMAERA_PRELUDE", &prelude)
            .current_dir(&base)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn shell");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(
                b"printf '\\nRESULT:%s|%s|%s\\n' \"$ORDER\" \"$PATH\" \"$CHIMAERA_PRELUDE_DONE\"\nexit\n",
            )
            .unwrap();
        let output = child.wait_with_output().unwrap();
        let out = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let line = out
            .lines()
            .find_map(|l| l.strip_prefix("RESULT:"))
            .unwrap_or_else(|| panic!("no result line: {out}"));
        let mut parts = line.split('|');
        let order = parts.next().unwrap().to_string();
        let shims = shims.to_string_lossy().into_owned();
        let home = home.to_string_lossy().into_owned();
        let path = parts
            .next()
            .unwrap()
            .split(':')
            .map(|p| {
                if p == shims {
                    "SHIMS".to_string()
                } else {
                    p.replace(&home, "~")
                }
            })
            .collect();
        let prelude_done = parts.next().unwrap().to_string();
        std::fs::remove_dir_all(&base).ok();
        Some(Startup {
            order,
            path,
            prelude_done,
            out,
        })
    }

    /// A fixture startup file: records that it ran and prepends a PATH entry.
    #[cfg(unix)]
    fn mark(name: &str) -> String {
        format!("export ORDER=\"${{ORDER:-}}>{name}\"\nexport PATH=\"$HOME/{name}-bin:$PATH\"\n")
    }

    /// The shim dir leads PATH exactly once, and what the startup files
    /// prepended follows in the order they ran (latest first).
    #[cfg(unix)]
    fn assert_path(s: &Startup, prepended: &[&str]) {
        assert_eq!(s.path[0], "SHIMS", "{s:?}");
        assert_eq!(
            s.path.iter().filter(|p| *p == "SHIMS").count(),
            1,
            "shim dir listed twice: {s:?}"
        );
        let want: Vec<String> = prepended.iter().map(|n| format!("~/{n}-bin")).collect();
        assert_eq!(&s.path[1..=want.len()], &want[..], "{s:?}");
        assert!(s.path.iter().any(|p| p == "/usr/bin"), "{s:?}");
        assert!(s.path.iter().all(|p| !p.is_empty()), "empty member: {s:?}");
    }

    /// A bash terminal reads the profile a login bash reads, then `~/.bashrc`,
    /// then the prelude: a variable set only in `.bash_profile` used to be
    /// absent from the terminal.
    #[test]
    #[cfg(unix)]
    fn bash_terminal_reads_profile_then_rc_then_prelude() {
        let s = startup_probe(
            "bash-plain",
            "/bin/bash",
            &[
                (".bash_profile", &mark("profile")),
                (".bashrc", &mark("rc")),
            ],
        )
        .expect("bash");
        assert_eq!(s.order, ">profile>rc>prelude", "{s:?}");
        assert_eq!(s.prelude_done, "1", "{s:?}");
        assert_path(&s, &["rc", "profile"]);
    }

    /// The stock profiles source `~/.bashrc` themselves; it must run once,
    /// not again after the profile. Covered: the profile bash reads, and the
    /// `~/.profile` a `.bash_profile` hands over to.
    #[test]
    #[cfg(unix)]
    fn bash_terminal_reads_an_rc_the_profile_sources_once() {
        let stock = format!(
            "if [ -f ~/.bashrc ]; then\n\t. ~/.bashrc\nfi\n{}",
            mark("profile")
        );
        let s = startup_probe(
            "bash-stock",
            "/bin/bash",
            &[(".bash_profile", &stock), (".bashrc", &mark("rc"))],
        )
        .expect("bash");
        assert_eq!(s.order, ">rc>profile>prelude", "{s:?}");
        assert_path(&s, &["profile", "rc"]);

        let debian = format!(
            "if [ -n \"$BASH_VERSION\" ]; then\n    if [ -f \"$HOME/.bashrc\" ]; then\n\t. \"$HOME/.bashrc\"\n    fi\nfi\n{}",
            mark("dotprofile")
        );
        // Quoted paths and a `#` inside a string are still a real source.
        let hands_over = format!(
            "[ -r \"$HOME/.profile\" ] && echo \"#\" >/dev/null && source \"$HOME/.profile\"\n{}",
            mark("profile")
        );
        let s = startup_probe(
            "bash-chain",
            "/bin/bash",
            &[
                (".bash_profile", &hands_over),
                (".profile", &debian),
                (".bashrc", &mark("rc")),
            ],
        )
        .expect("bash");
        assert_eq!(s.order, ">rc>dotprofile>profile>prelude", "{s:?}");
    }

    /// bash reads the first readable profile only, and a profile that merely
    /// mentions `.bashrc` (a comment, an alias, another file of a similar
    /// name) has not sourced it: the terminal must still read it, as every
    /// terminal did before terminals read profiles.
    #[test]
    #[cfg(unix)]
    fn bash_terminal_keeps_the_rc_when_the_profile_only_mentions_it() {
        let mentions = format!(
            "# . ~/.bashrc is read later\nalias erc='vi ~/.bashrc'\necho \"tip: source ~/.bashrc\" >/dev/null\n[ -f /etc/bashrc.none ] && . /etc/bashrc.none\n[ -f ~/.bashrc.d/none ] && . ~/.bashrc.d/none\n{}",
            mark("login")
        );
        let s = startup_probe(
            "bash-mention",
            "/bin/bash",
            &[
                (".bash_login", &mentions),
                (".profile", &mark("dotprofile")),
                (".bashrc", &mark("rc")),
            ],
        )
        .expect("bash");
        assert_eq!(s.order, ">login>rc>prelude", "{s:?}");

        // No profile at all: the rc alone, as before. An rc that leaves the
        // shim dir in PATH several times over, adjacent copies included,
        // still ends with it listed once.
        let repeats = format!(
            "{}export PATH=\"$CHIMAERA_SHIMS:$CHIMAERA_SHIMS:$PATH:$CHIMAERA_SHIMS\"\n",
            mark("rc")
        );
        let s = startup_probe("bash-rc-only", "/bin/bash", &[(".bashrc", &repeats)]).expect("bash");
        assert_eq!(s.order, ">rc>prelude", "{s:?}");
        assert_path(&s, &["rc"]);
    }

    /// A zsh terminal is a login shell behind the ZDOTDIR shim: `.zprofile`,
    /// `.zshrc`, `.zlogin` in zsh's own order, the prelude after the last of
    /// them, and `.zlogout` when it ends.
    #[test]
    #[cfg(unix)]
    fn zsh_terminal_is_a_login_shell_with_the_prelude_last() {
        let Some(s) = startup_probe(
            "zsh-login",
            "/bin/zsh",
            &[
                (".zshenv", &mark("env")),
                (".zprofile", &mark("profile")),
                (".zshrc", &mark("rc")),
                (
                    ".zlogin",
                    &format!(
                        "{}export PATH=\"$PATH:$CHIMAERA_SHIMS:$CHIMAERA_SHIMS\"\n",
                        mark("login")
                    ),
                ),
                (".zlogout", "print LOGOUT-RAN\n"),
            ],
        ) else {
            return;
        };
        assert_eq!(s.order, ">env>profile>rc>login>prelude", "{s:?}");
        assert_eq!(s.prelude_done, "1", "{s:?}");
        assert_path(&s, &["login", "rc", "profile"]);
        assert!(s.out.contains("LOGOUT-RAN"), "{s:?}");
    }

    /// An rc that re-homes `ZDOTDIR` takes the rest of the startup away from
    /// the shim (zsh reads `.zlogin` from the new place), so the `.zshrc`
    /// shim must end the startup itself or the prelude would never run.
    #[test]
    #[cfg(unix)]
    fn zsh_rc_that_rehomes_zdotdir_still_gets_the_prelude() {
        let rehome = format!(
            "{}mkdir -p \"$HOME/zd\"\nZDOTDIR=\"$HOME/zd\"\n",
            mark("rc")
        );
        let Some(s) = startup_probe(
            "zsh-rehome",
            "/bin/zsh",
            &[(".zprofile", &mark("profile")), (".zshrc", &rehome)],
        ) else {
            return;
        };
        assert_eq!(s.order, ">profile>rc>prelude", "{s:?}");
        assert_path(&s, &["rc", "profile"]);
    }

    /// The `.zshrc` shim still ends a startup that no `.zlogin` shim will: a
    /// zsh that is not login (one typed in a terminal) runs the prelude
    /// there, once, and reads no profile.
    #[test]
    #[cfg(unix)]
    fn zsh_nonlogin_shell_runs_the_prelude_from_the_rc_shim() {
        use std::process::Command;

        if !Path::new("/bin/zsh").is_file() {
            return;
        }
        let base = test_base("zsh-nonlogin");
        let home = base.join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join(".zshrc"), mark("rc")).unwrap();
        std::fs::write(home.join(".zprofile"), mark("profile")).unwrap();
        let prelude = base.join("prelude.sh");
        std::fs::write(&prelude, "export ORDER=\"${ORDER:-}>prelude\"\n").unwrap();
        let launch = shell_launch_for("/bin/zsh", &base).unwrap();
        let out = Command::new("/bin/zsh")
            .args(["-i", "-c", "print -r -- RESULT:$ORDER"])
            .env_clear()
            .envs(launch.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .env("CHIMAERA_PRELUDE", &prelude)
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(out.contains("RESULT:>rc>prelude"), "{out}");
        std::fs::remove_dir_all(&base).ok();
    }
}
