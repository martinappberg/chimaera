//! Environment preludes on Windows: PowerShell text, run once and captured.
//!
//! Unix sources the prelude inside each session's own login shell. A Windows
//! session has no login shell to source it in: an agent is started directly,
//! and a chat agent speaks its protocol on stdout, which a prelude could
//! print into. So the prelude runs apart from every spawn, in one PowerShell
//! (`pwsh.exe` when it is on PATH, else Windows PowerShell — the shell a
//! terminal gets, `chimaera_core::login_shell`), and the environment it
//! leaves is laid over terminals, agents, probes and plugin jobs
//! ([`PreludeEnv::overlay`]). Functions and aliases stay in that PowerShell;
//! only environment variables carry over.
//!
//! What carries over is the difference the prelude made: the shell dumps its
//! environment right before the prelude and again right after, so whatever
//! PowerShell itself sets at startup (`PSModulePath`, the
//! `PSExecutionPolicyPreference` its `-ExecutionPolicy Bypass` sets) never
//! reaches a session. A variable the prelude removes is not carried: a
//! spawn's environment is built by adding to the daemon's.
//!
//! Bounds: [`BUDGET`] for the whole run, [`OUTPUT_CAP`] on what it prints, the
//! process tree ended through `chimaera_core::proc::ProcessTree` when either
//! runs out. The prelude's own output is discarded: the dump sits between
//! nonce lines, base64 so no console code page can mangle it. A prelude that
//! throws applies nothing of its own, but what the profiles set still
//! applies (the shell dumps its environment after them too), and the throw
//! is logged; an ordinary error (a missing command, a failed cmdlet) is
//! reported to its stderr, which nobody reads, and the next line runs, as in
//! a shell. `exit` in a dot-sourced script leaves that script only, so it
//! ends the prelude there and what ran before it applies.
//!
//! **A Group Policy that allows only signed scripts is respected.** The
//! capture's script is Chimaera's own unsigned text, sent as an encoded
//! command no policy governs, so where the managed policy for the shell is
//! `AllSigned` or `Restricted` (`chimaera_core::win::powershell_policy_refuses`,
//! read from the registry) no prelude file is written ([`refused_here`])
//! and no capture runs: sessions, probes and plugin jobs start as with no
//! prelude, the warning is logged once, and Settings → Environment says why
//! ([`not_run_reason`]).
//!
//! **The user's profile runs first**, as a Unix prelude runs after the rc
//! files: the PowerShell profiles a terminal of this shell loads
//! (`$PROFILE`'s four, all users then current user), dot-sourced in that
//! order before the prelude, so a `conda init` block, an `fnm env` line or a
//! PATH tweak there is in place for the prelude and reaches every session —
//! with no code for any one tool. The first dump is taken before the
//! profiles, so what they set carries over like what the prelude sets. A
//! profile's output is discarded with the prelude's; the shell is
//! non-interactive with no stdin, so a prompt in a profile fails rather than
//! waits. A profile that throws stops there (what it set so far stays, as in
//! a terminal, where PowerShell prints the error and goes on), its path is
//! logged without the error's text, and the prelude still runs. While the
//! profiles run, `CHIMAERA_PROFILE_CAPTURE` is set, so a profile can skip
//! what makes no sense outside a terminal.
//!
//! A capture is reused while its inputs stand (the shell, the folder, the
//! prelude's text, the profiles' size and modification time, the daemon's
//! own environment), up to [`KEEP`]; a failed one for [`FAILED_RETRY`], one
//! that ran out of time for [`TIMEOUT_RETRY`], so a hung prelude costs its
//! budget once, not per spawn. Each key has at most one run under way, on a
//! task of its own that every spawn asking meanwhile shares; runs for other
//! keys go on beside it (up to [`AT_ONCE`] PowerShells). The folder is the
//! workspace root for sessions (the home folder for probes), not each
//! terminal's current directory: that is where a relative `. .\env.ps1`
//! resolves, and restoring ten terminals then costs one run, not ten.
//!
//! **Values are the user's secrets** (a prelude may export a token): held in
//! memory only, never logged; [`PreludeEnv`]'s `Debug` prints counts, a
//! failure names a reason and an exit code, never output.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use sha2::Digest;

/// The whole run: PowerShell's startup, the profiles, the prelude, the dump. Windows
/// PowerShell alone took 9 s to start on a loaded 8-core host (measured), and
/// a mistyped command costs a module search on top; the login-shell capture
/// gets the same (`shell_env`).
const BUDGET: Duration = Duration::from_secs(30);
/// What the shell may print, prelude chatter included, before it is ended.
const OUTPUT_CAP: usize = 512 * 1024;
/// How long one capture serves.
const KEEP: Duration = Duration::from_secs(30 * 60);
/// How long a failed capture sends spawns on without the prelude.
const FAILED_RETRY: Duration = Duration::from_secs(60);
/// The same after a capture that ran out of [`BUDGET`]: a prelude stuck on an
/// unreachable proxy would otherwise hold each spawn for the whole budget
/// about once a minute.
const TIMEOUT_RETRY: Duration = Duration::from_secs(5 * 60);
/// Captures kept (one per prelude text and folder in use).
const KEPT_MAX: usize = 16;
/// Captures under way at once (distinct keys); past it a spawn starts
/// without its prelude rather than queue an unbounded number of runs.
const RUNNING_MAX: usize = 16;
/// PowerShells running at once; further runs wait for one to end.
const AT_ONCE: usize = 4;
/// The composed prelude file: four 32 KB scopes and their headers fit.
const PRELUDE_READ_CAP: u64 = 256 * 1024;

/// What a prelude set. No `Debug` derive: see the module doc.
pub(crate) struct PreludeEnv {
    vars: Vec<(String, String)>,
    /// The prelude's PATH, when it changed it.
    path: Option<String>,
}

impl std::fmt::Debug for PreludeEnv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreludeEnv")
            .field("vars", &self.vars.len())
            .field("path", &self.path.is_some())
            .finish()
    }
}

/// Two PATH entries name one folder: Windows compares names without case,
/// and a trailing separator changes nothing.
pub(super) fn same_dir(a: &str, b: &str) -> bool {
    a.trim_end_matches(['\\', '/'])
        .eq_ignore_ascii_case(b.trim_end_matches(['\\', '/']))
}

fn position(env: &[(String, String)], name: &str) -> Option<usize> {
    env.iter().position(|(k, _)| k.eq_ignore_ascii_case(name))
}

impl PreludeEnv {
    /// The variables the prelude added or changed, `before` → `after`.
    /// Windows names are case-insensitive, so `Path` and `PATH` are one.
    fn diff(before: Vec<(String, String)>, after: Vec<(String, String)>) -> Self {
        let before: HashMap<String, String> = before
            .into_iter()
            .map(|(k, v)| (k.to_ascii_uppercase(), v))
            .collect();
        let mut env = PreludeEnv {
            vars: Vec::new(),
            path: None,
        };
        for (name, value) in after {
            let upper = name.to_ascii_uppercase();
            if before.get(&upper) == Some(&value) {
                continue;
            }
            if upper == "PATH" {
                env.path = Some(value).filter(|p| !p.is_empty());
                continue;
            }
            // Chimaera's own variables are the spawn's to set.
            if upper.starts_with("CHIMAERA_") {
                continue;
            }
            env.vars.push((name, value));
        }
        env
    }

    /// Lay the prelude over a spawn's additions `env`. What the spawn sets
    /// itself wins (as with `shell_env::ShellEnv::overlay`), the prelude
    /// comes next, the daemon's inherited environment last. PATH: the shim
    /// dir first, then any directory the spawn itself put on PATH beyond
    /// what every session starts with (`api::spawn_path`: the shim dir and
    /// `daemon_path`), then the prelude's PATH, which was built from
    /// `daemon_path` and so keeps whatever the prelude put in front.
    pub(crate) fn overlay(&self, env: &mut Vec<(String, String)>, daemon_path: &str) {
        for (name, value) in &self.vars {
            if position(env, name).is_none() {
                env.push((name.clone(), value.clone()));
            }
        }
        let Some(path) = &self.path else {
            return;
        };
        let value_of = |name: &str| position(env, name).map(|i| env[i].1.clone());
        let shims = value_of("CHIMAERA_SHIMS").unwrap_or_default();
        let current = value_of("PATH").unwrap_or_default();
        let known = |dir: &str| {
            (!shims.is_empty() && same_dir(dir, &shims))
                || daemon_path.split(';').any(|d| same_dir(d, dir))
                || path.split(';').any(|d| same_dir(d, dir))
        };
        let mut entries: Vec<&str> = Vec::new();
        if !shims.is_empty() {
            entries.push(&shims);
        }
        entries.extend(current.split(';').filter(|d| !d.is_empty() && !known(d)));
        entries.push(path);
        let joined = entries.join(";");
        match position(env, "PATH") {
            Some(i) => env[i].1 = joined,
            None => env.push(("PATH".to_string(), joined)),
        }
    }

    /// Lay the prelude over a whole environment (a probe's, a plugin job's,
    /// both built from the daemon's own): here the prelude's values win, as
    /// they did in the shell that ran it.
    pub(crate) fn apply_to(&self, env: &mut Vec<(String, String)>) {
        let path = self.path.iter().map(|p| ("PATH", p.as_str()));
        for (name, value) in self
            .vars
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .chain(path)
        {
            match position(env, name) {
                Some(i) => env[i].1 = value.to_string(),
                None => env.push((name.to_string(), value.to_string())),
            }
        }
    }
}

/// The PowerShell a prelude runs in: the one a terminal starts (`pwsh.exe`
/// on PATH, else Windows PowerShell), never cmd.exe, which can't run it.
/// Blocking: it stats PATH.
pub(crate) fn powershell() -> Option<String> {
    let shell = chimaera_core::login_shell();
    let name = Path::new(&shell)
        .file_stem()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if name == "pwsh" || name == "powershell" {
        return Some(shell);
    }
    let inbox = inbox_powershell()?;
    Path::new(&inbox).is_file().then_some(inbox)
}

/// Windows PowerShell 5.1, which every Windows ships, by its full System32
/// path (`chimaera_core::win::windows_powershell`): never a `powershell.exe`
/// some folder on PATH holds. Does not look whether the file is there.
#[cfg(windows)]
pub(crate) fn inbox_powershell() -> Option<String> {
    Some(
        chimaera_core::win::windows_powershell()
            .to_string_lossy()
            .into_owned(),
    )
}

#[cfg(not(windows))]
pub(crate) fn inbox_powershell() -> Option<String> {
    None
}

/// Which profiles a capture dot-sources before the prelude.
enum Profiles {
    /// The ones a terminal of this shell loads: `$PROFILE`'s four, read by
    /// the shell itself so they are the very files a terminal runs.
    #[cfg(not(test))]
    User,
    /// These files, in order (tests: never the developer's own profile).
    #[cfg(test)]
    Files(Vec<PathBuf>),
    /// None at all.
    #[cfg(test)]
    Skip,
}

/// The profile files a terminal of `shell` loads, in the order it loads
/// them: all users then the current user, all hosts then this host
/// (`$PROFILE.AllUsersAllHosts` … `CurrentUserCurrentHost`). Only for the
/// capture's key and to tell whether there is a profile at all: the capture
/// asks the shell for `$PROFILE` itself. `$PSHOME` is the shell's own
/// folder; the current user's are under Documents, in `PowerShell` for
/// pwsh and `WindowsPowerShell` for Windows PowerShell 5.1.
fn profile_files(shell: &str) -> Vec<PathBuf> {
    let exe = Path::new(shell);
    let pwsh = exe
        .file_stem()
        .is_some_and(|s| s.to_string_lossy().eq_ignore_ascii_case("pwsh"));
    let mut files = Vec::new();
    for dir in [
        exe.parent().map(Path::to_path_buf),
        documents_dir().map(|d| {
            d.join(if pwsh {
                "PowerShell"
            } else {
                "WindowsPowerShell"
            })
        }),
    ]
    .into_iter()
    .flatten()
    {
        files.push(dir.join("profile.ps1"));
        files.push(dir.join("Microsoft.PowerShell_profile.ps1"));
    }
    files
}

#[cfg(windows)]
fn documents_dir() -> Option<PathBuf> {
    dirs::document_dir()
}

#[cfg(not(windows))]
fn documents_dir() -> Option<PathBuf> {
    None
}

/// Whether the user has a PowerShell profile a capture would run: then a
/// session gets a capture even with no prelude text, as on Unix every agent
/// gets what the rc files set. Tests never read the developer's own profile.
/// Blocking: it stats PATH and the profile files.
pub(crate) fn profile_present() -> bool {
    if cfg!(test) {
        return false;
    }
    powershell().is_some_and(|shell| profile_files(&shell).iter().any(|f| f.is_file()))
}

/// What a capture depends on beyond its shell, folder and text, as bytes for
/// [`key`]: each profile file's size and modification time (an edit is
/// another capture) and the daemon's own environment, which the profiles and
/// the prelude start from and which follows the registry while the daemon
/// runs (`environment::registry`). Blocking: it stats the profiles.
pub(crate) fn capture_inputs(shell: &str) -> Vec<u8> {
    // Tests never read the developer's own profile.
    let profiles = if cfg!(test) {
        Vec::new()
    } else {
        profile_files(shell)
    };
    inputs_of(&profiles, std::env::vars_os().collect())
}

/// [`capture_inputs`] for these profile files and this environment.
fn inputs_of(profiles: &[PathBuf], mut vars: Vec<(OsString, OsString)>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut push = |part: &[u8]| {
        out.extend_from_slice(&(part.len() as u64).to_le_bytes());
        out.extend_from_slice(part);
    };
    for file in profiles {
        push(file.as_os_str().as_encoded_bytes());
        match std::fs::metadata(file) {
            Ok(meta) if meta.is_file() => {
                let modified = meta
                    .modified()
                    .ok()
                    .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_nanos());
                push(&modified.to_le_bytes());
                push(&meta.len().to_le_bytes());
            }
            _ => push(b"-"),
        }
    }
    vars.sort();
    let mut env = sha2::Sha256::new();
    for (name, value) in vars {
        for part in [name, value] {
            let bytes = part.as_encoded_bytes();
            env.update((bytes.len() as u64).to_le_bytes());
            env.update(bytes);
        }
    }
    push(&env.finalize());
    out
}

fn markers(nonce: &str) -> [String; 6] {
    ["start", "mid", "profiles", "prelude", "after", "end"]
        .map(|m| format!("chimaera-prelude-{nonce}-{m}"))
}

/// The prelude file the capturing shell dot-sources, handed over in its
/// environment rather than spliced into the script: no path then needs
/// PowerShell quoting, whose single quote has five spellings (`'` and
/// U+2018–U+201B), and a name like `O’Brien` can't end a literal early.
const RUN_VAR: &str = "CHIMAERA_PRELUDE_RUN";
/// Which profiles to run, handed over the same way: `*` for `$PROFILE`'s
/// four, else the files one per line; absent for none.
const PROFILES_VAR: &str = "CHIMAERA_PRELUDE_PROFILES";
/// Set while the profiles run, so a profile can tell a capture from a
/// terminal. `CHIMAERA_` like every name a capture never carries over.
pub(crate) const PROFILE_CAPTURE_VAR: &str = "CHIMAERA_PROFILE_CAPTURE";

/// The script the capturing PowerShell runs: dump, the profiles, dump and
/// the profiles that threw (base64, one path per line), all printed before
/// the prelude runs; then the prelude (dot-sourced, its output discarded)
/// and the last dump. The prelude runs outside any `try` or `trap`: either
/// would make a missing command or a failed cmdlet end the whole prelude,
/// where a terminal goes on to the next line. A `throw` there ends the
/// shell instead, before the last dump and with [`THREW_EXIT`], which is how
/// [`parse`] and [`without_last_dump`] tell it.
/// The hand-over variables leave the environment before the first dump.
fn script(nonce: &str) -> String {
    let [start, mid, profiles, prelude, after, end] = markers(nonce);
    format!(
        "$ErrorActionPreference = 'Continue'\n\
         $ProgressPreference = 'SilentlyContinue'\n\
         $__chimaera_file = $env:{RUN_VAR}\n\
         $__chimaera_which = $env:{PROFILES_VAR}\n\
         Remove-Item -Path Env:{RUN_VAR}, Env:{PROFILES_VAR} -ErrorAction SilentlyContinue\n\
         function __chimaera_b64([string]$text) {{\n\
         \x20 [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($text))\n\
         }}\n\
         function __chimaera_env {{\n\
         \x20 $b = New-Object System.Text.StringBuilder\n\
         \x20 foreach ($e in [Environment]::GetEnvironmentVariables().GetEnumerator()) {{\n\
         \x20   [void]$b.Append($e.Key).Append('=').Append($e.Value).Append([char]0)\n\
         \x20 }}\n\
         \x20 __chimaera_b64 $b.ToString()\n\
         }}\n\
         $__chimaera_profiles = @(\n\
         \x20 if ($__chimaera_which -eq '*') {{\n\
         \x20   $PROFILE.AllUsersAllHosts; $PROFILE.AllUsersCurrentHost\n\
         \x20   $PROFILE.CurrentUserAllHosts; $PROFILE.CurrentUserCurrentHost\n\
         \x20 }} elseif ($__chimaera_which) {{ $__chimaera_which -split \"`n\" }}\n\
         )\n\
         $__chimaera_threw = New-Object System.Collections.Generic.List[string]\n\
         $__chimaera_before = __chimaera_env\n\
         $env:{PROFILE_CAPTURE_VAR} = '1'\n\
         foreach ($__chimaera_profile in $__chimaera_profiles) {{\n\
         \x20 if ($__chimaera_profile -and (Test-Path -LiteralPath $__chimaera_profile -PathType Leaf)) {{\n\
         \x20   try {{ $null = . $__chimaera_profile }} catch {{ $__chimaera_threw.Add($__chimaera_profile) }}\n\
         \x20 }}\n\
         }}\n\
         Remove-Item -Path Env:{PROFILE_CAPTURE_VAR} -ErrorAction SilentlyContinue\n\
         $__chimaera_profiled = __chimaera_env\n\
         [Console]::Out.Write(\"`n{start}`n\" + $__chimaera_before + \"`n{mid}`n\" + $__chimaera_profiled + \"`n{profiles}`n\" + (__chimaera_b64 ($__chimaera_threw -join \"`n\")) + \"`n{prelude}`n\")\n\
         [Console]::Out.Flush()\n\
         $null = . $__chimaera_file\n\
         [Console]::Out.Write(\"`n{after}`n\" + (__chimaera_env) + \"`n{end}`n\")\n\
         [Console]::Out.Flush()\n\
         exit 0\n",
    )
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn decode_block(block: &[u8]) -> Option<Vec<(String, String)>> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(block.trim_ascii())
        .ok()?;
    let text = String::from_utf8(bytes).ok()?;
    Some(
        text.split('\0')
            .filter_map(|entry| entry.split_once('='))
            // `=C:` and friends (per-drive directories) have no name here.
            .filter(|(name, _)| !name.is_empty())
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
    )
}

/// What a capture found: the environment, the profiles that threw, and
/// whether the prelude threw (then `env` is what the profiles set alone).
/// `Debug` like [`PreludeEnv`]'s: counts, no values.
#[derive(Debug)]
struct Found {
    env: PreludeEnv,
    threw: Vec<String>,
    prelude_threw: bool,
}

/// The dumps and the list of profiles that threw, between the markers.
/// Everything before the start line is the profiles' chatter, and
/// everything between the prelude and after lines the prelude's: ignored.
/// Output that stops after the prelude line, with no complete last dump, is
/// `prelude_threw` with the dump taken after the profiles standing for it;
/// only the shell's exit code says it was a throw ([`without_last_dump`]).
fn parse(bytes: &[u8], nonce: &str) -> Option<Found> {
    let [start, mid, profiles, prelude, after_line, end] =
        markers(nonce).map(|m| format!("\n{m}\n"));
    let from = find(bytes, start.as_bytes())? + start.len();
    let rest = &bytes[from..];
    let mid_at = find(rest, mid.as_bytes())?;
    let profiled = &rest[mid_at + mid.len()..];
    let profiles_at = find(profiled, profiles.as_bytes())?;
    let threw = &profiled[profiles_at + profiles.len()..];
    let prelude_at = find(threw, prelude.as_bytes())?;
    let ran = &threw[prelude_at + prelude.len()..];
    let last = find(ran, after_line.as_bytes()).and_then(|at| {
        let dump = &ran[at + after_line.len()..];
        find(dump, end.as_bytes()).map(|end_at| &dump[..end_at])
    });
    let prelude_threw = last.is_none();
    let before = decode_block(&rest[..mid_at])?;
    let after = decode_block(last.unwrap_or(&profiled[..profiles_at]))?;
    let threw = base64::engine::general_purpose::STANDARD
        .decode(threw[..prelude_at].trim_ascii())
        .ok()?;
    let threw = String::from_utf8(threw)
        .ok()?
        .lines()
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect();
    // An empty dump is a shell that could not read its environment.
    (!before.is_empty() && !after.is_empty()).then(|| Found {
        env: PreludeEnv::diff(before, after),
        threw,
        prelude_threw,
    })
}

/// Why a capture produced nothing. Carries no output: the shell's words may
/// hold the very values this module must not log.
#[derive(Debug)]
enum Failure {
    Start(std::io::ErrorKind),
    /// The shell could not be put in a Job Object, so nothing would end a
    /// process the prelude starts: it is ended at once instead.
    Uncontained(std::io::ErrorKind),
    /// The run's own copy of the prelude file could not be written.
    Write(std::io::ErrorKind),
    Timeout,
    TooLarge,
    /// The shell ended before its last dump.
    Stopped(Option<i32>),
    /// The daemon is stopping (`end_all`): not started, or ended mid-run.
    DaemonStopping,
    /// A Group Policy allows only signed scripts in this PowerShell: not
    /// started (`policy_refuses`). Its words are what Settings shows.
    PolicyRefuses,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Start(kind) => write!(f, "PowerShell did not start ({kind})"),
            Self::Uncontained(kind) => {
                write!(f, "its process tree could not be contained ({kind})")
            }
            Self::Write(kind) => write!(f, "its file could not be written ({kind})"),
            Self::Timeout => write!(f, "it ran past {} seconds", BUDGET.as_secs()),
            Self::TooLarge => write!(f, "it printed more than {OUTPUT_CAP} bytes"),
            Self::Stopped(Some(code)) => write!(f, "it stopped early (exit code {code})"),
            Self::Stopped(None) => f.write_str("it stopped early"),
            Self::DaemonStopping => f.write_str("the daemon is stopping"),
            Self::PolicyRefuses => f.write_str(
                "This computer's PowerShell policy allows only signed scripts, so the \
                 environment setup was not run.",
            ),
        }
    }
}

/// Read `stdout` until the end line, end of file, or past the cap.
#[cfg(windows)]
fn read_dump(mut stdout: impl std::io::Read, end_line: &[u8]) -> Result<Vec<u8>, Failure> {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        let n = match stdout.read(&mut chunk) {
            Ok(0) | Err(_) => return Ok(bytes),
            Ok(n) => n,
        };
        let scan_from = bytes.len().saturating_sub(end_line.len());
        bytes.extend_from_slice(&chunk[..n]);
        if bytes.len() > OUTPUT_CAP {
            return Err(Failure::TooLarge);
        }
        if find(&bytes[scan_from..], end_line).is_some() {
            return Ok(bytes);
        }
    }
}

/// Run `profiles`, then `prelude`, in `shell` from `cwd` and read what they
/// changed. Blocking, up to `budget` (plus a short grace for the shell to
/// exit).
#[cfg(windows)]
fn capture_blocking(
    shell: &str,
    prelude: &Path,
    cwd: &Path,
    profiles: Profiles,
    budget: Duration,
) -> Result<Found, Failure> {
    let nonce = chimaera_core::generate_token();
    let mut cmd = chimaera_core::proc::command(shell);
    cmd.args([
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        // This process only: the default policy on client Windows refuses
        // every script file. A Group Policy outranks it; where that one
        // refuses unsigned scripts no capture starts (`policy_refuses`).
        "-ExecutionPolicy",
        "Bypass",
        "-EncodedCommand",
    ])
    .arg(chimaera_core::win::encoded_command(&script(&nonce)))
    .current_dir(cwd)
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::null());
    // Without the job, ending the shell at the deadline would leave a
    // process the prelude started holding stdout open, and the reader
    // thread blocked on it for good; without kill-on-close, a daemon killed
    // mid-capture would leave a hung prelude running for good. Contained:
    // suspended until it is in its job, so nothing the prelude starts runs
    // outside it. A tree that can't be held so is not run at all.
    let policy = chimaera_core::proc::TreePolicy {
        end_with_owner: true,
        contain: true,
        ..chimaera_core::proc::TreePolicy::default()
    };
    policy.prepare(&mut cmd);
    // The daemon's launcher markers and any prelude pair it inherited are
    // no more the prelude's than a session's (`api::spawn_env_remove`).
    for name in crate::api::spawn_env_remove(&[]) {
        cmd.env_remove(name);
    }
    cmd.env(RUN_VAR, prelude);
    cmd.env_remove(PROFILE_CAPTURE_VAR);
    match profiles {
        #[cfg(not(test))]
        Profiles::User => cmd.env(PROFILES_VAR, "*"),
        #[cfg(test)]
        Profiles::Files(files) => {
            let lines: Vec<String> = files.iter().map(|f| f.display().to_string()).collect();
            cmd.env(PROFILES_VAR, lines.join("\n"))
        }
        #[cfg(test)]
        Profiles::Skip => cmd.env_remove(PROFILES_VAR),
    };
    if STOPPING.load(Ordering::Acquire) {
        return Err(Failure::DaemonStopping);
    }
    let mut child = cmd.spawn().map_err(|e| Failure::Start(e.kind()))?;
    let tree = match policy.take(child.id()) {
        Ok(tree) => Arc::new(tree),
        Err(err) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Failure::Uncontained(err.kind()));
        }
    };
    let _live = LiveTree::enter(Arc::clone(&tree));
    // An `end_all` between the check above and `enter` found no tree to
    // end: this run ends itself rather than hold the stop for its budget.
    // (`enter` and `end_all` both take `LIVE`'s lock, so one of the two
    // sees the other.)
    if STOPPING.load(Ordering::Acquire) {
        tree.kill();
        let _ = child.kill();
        let _ = child.wait();
        return Err(Failure::DaemonStopping);
    }
    let Some(stdout) = child.stdout.take() else {
        tree.kill();
        let _ = child.kill();
        let _ = child.wait();
        return Err(Failure::Stopped(None));
    };
    let end_line = format!("\n{}\n", markers(&nonce)[5]).into_bytes();
    let (tx, rx) = std::sync::mpsc::channel();
    // Its own thread, so the budget bounds a prelude that never prints; it
    // ends when the pipe closes, which ending the tree makes sure of.
    let reader = std::thread::Builder::new()
        .name("prelude-capture".into())
        .spawn(move || {
            let _ = tx.send(read_dump(stdout, &end_line));
        });
    let read = match reader {
        Ok(_) => rx.recv_timeout(budget).unwrap_or(Err(Failure::Timeout)),
        Err(err) => Err(Failure::Start(err.kind())),
    };
    let found = read.and_then(|bytes| {
        // Short of the last dump the shell has stopped (end of file) or is
        // about to: its code says how, never what it printed.
        let found = match parse(&bytes, &nonce) {
            Some(found) if !found.prelude_threw => return Ok(found),
            found => found,
        };
        let code = wait_briefly(&mut child).and_then(|s| s.code());
        match found {
            Some(found) => without_last_dump(found, code),
            None => Err(Failure::Stopped(code)),
        }
    });
    // A shell that has printed its dump exits at once; past a short grace
    // it is ended. Whatever the prelude started ends with the capture too
    // (the job's kill-on-close would end it as `tree` drops; this is the
    // same, said out loud): a prelude is for setting variables, and a
    // process it left would belong to no session and nothing would stop it.
    if found.is_ok() {
        wait_briefly(&mut child);
    }
    tree.kill();
    let _ = child.kill();
    let _ = child.wait();
    match found {
        // `end_all` ended it: the shell's exit code would blame the prelude
        // (ending a tree gives the same code as a throw).
        Err(_) if STOPPING.load(Ordering::Acquire) => Err(Failure::DaemonStopping),
        Ok(found) if found.prelude_threw && STOPPING.load(Ordering::Acquire) => {
            Err(Failure::DaemonStopping)
        }
        found => found,
    }
}

/// The exit code PowerShell gives a `-EncodedCommand` script an uncaught
/// `throw` ended. Ending the tree from outside gives the same code
/// (`TerminateJobObject(job, 1)`); the daemon's own stop is told apart by
/// [`STOPPING`].
const THREW_EXIT: i32 = 1;

/// A capture whose output stops after the profiles' dump, by how the shell
/// ended: a prelude that threw ([`THREW_EXIT`]) leaves what the profiles
/// set, which then applies. Anything else (`[Environment]::Exit(0)`, another
/// code, no code) is a run that stopped: a failure, retried on the failure
/// timer, never kept as a capture.
fn without_last_dump(found: Found, code: Option<i32>) -> Result<Found, Failure> {
    if code == Some(THREW_EXIT) {
        Ok(found)
    } else {
        Err(Failure::Stopped(code))
    }
}

/// Set once the daemon is stopping: no new capture starts.
static STOPPING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The capture trees running now, so a stop can end them at once rather
/// than wait out their budget (a blocking task the runtime's shutdown would
/// otherwise wait for).
static LIVE: LazyLock<Mutex<HashMap<u64, Arc<chimaera_core::proc::ProcessTree>>>> =
    LazyLock::new(Mutex::default);
static LIVE_SEQ: AtomicU64 = AtomicU64::new(0);

/// One running capture's entry in [`LIVE`], gone when the capture ends.
struct LiveTree(u64);

impl LiveTree {
    fn enter(tree: Arc<chimaera_core::proc::ProcessTree>) -> Self {
        let id = LIVE_SEQ.fetch_add(1, Ordering::Relaxed);
        crate::lock(&LIVE).insert(id, tree);
        LiveTree(id)
    }
}

impl Drop for LiveTree {
    fn drop(&mut self) {
        crate::lock(&LIVE).remove(&self.0);
    }
}

/// The daemon is stopping: start no capture, and end the running ones (their
/// waiting spawns go on without the prelude, the blocking tasks return).
pub(crate) fn end_all() {
    STOPPING.store(true, Ordering::Release);
    for tree in crate::lock(&LIVE).values() {
        tree.kill();
    }
}

/// The shell's exit status within a short grace, if it exits.
#[cfg(windows)]
fn wait_briefly(child: &mut std::process::Child) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25));
            }
            _ => return None,
        }
    }
}

/// The composed prelude's text, capped (a key needs it whole).
fn read_capped(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(PRELUDE_READ_CAP + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= PRELUDE_READ_CAP).then(|| String::from_utf8_lossy(&bytes).into_owned())
}

use super::kept::Key;

/// What a capture depends on, as a digest (the text may carry secrets):
/// `inputs` is [`capture_inputs`].
fn key(shell: &str, cwd: &Path, text: &str, inputs: &[u8]) -> Key {
    let mut hash = sha2::Sha256::new();
    for part in [
        shell.as_bytes(),
        cwd.as_os_str().as_encoded_bytes(),
        text.as_bytes(),
        inputs,
    ] {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    hash.finalize().into()
}

/// How a capture ended, as kept for the spawns after it.
#[derive(Clone)]
enum Outcome {
    Env(Arc<PreludeEnv>),
    /// Quick to find out again: it threw, printed too much, did not start.
    Failed,
    /// It used its whole budget, which every spawn waiting on a retry would
    /// pay again: retried less often.
    TimedOut,
}

impl Outcome {
    fn env(&self) -> Option<Arc<PreludeEnv>> {
        match self {
            Self::Env(env) => Some(Arc::clone(env)),
            Self::Failed | Self::TimedOut => None,
        }
    }

    /// How long it serves.
    fn keep(&self) -> Duration {
        match self {
            Self::Env(_) => KEEP,
            Self::Failed => FAILED_RETRY,
            Self::TimedOut => TIMEOUT_RETRY,
        }
    }
}

/// What a run's waiters see: `Some` once it ended (its environment, or
/// None when it did not apply).
type Waiter = tokio::sync::watch::Receiver<Option<Option<Arc<PreludeEnv>>>>;

/// A capture under way.
struct Running {
    /// Which run: a later run for the same key (after a re-check) replaces
    /// this entry, and only the run that made an entry removes it.
    run: u64,
    /// The [`Captures::generation`] it began in: a spawn of a later one never
    /// joins it.
    generation: u64,
    waiter: Waiter,
}

struct Captures {
    kept: Mutex<super::kept::Kept<Outcome>>,
    /// One capture per key at a time, each owned by its own task: unrelated
    /// preludes never wait on each other, spawns racing on one prelude share
    /// its PowerShell, and a caller that goes away (a client disconnect)
    /// leaves the run to finish and be kept rather than start a second.
    running: Mutex<HashMap<Key, Running>>,
    /// PowerShells running at once, across keys (each is tens of MB).
    at_once: Arc<tokio::sync::Semaphore>,
    /// Bumped by [`Captures::forget`] under the `kept` lock: a run that
    /// began before the re-check still answers its own waiters, but is
    /// neither kept nor joined.
    generation: AtomicU64,
    /// Run ids, for [`Running::run`].
    runs: AtomicU64,
    /// Tests: how many spawns joined a run under way.
    #[cfg(test)]
    joined: std::sync::atomic::AtomicUsize,
}

impl Default for Captures {
    fn default() -> Self {
        Captures {
            kept: Mutex::new(super::kept::Kept::new(KEPT_MAX, Outcome::keep)),
            running: Mutex::default(),
            at_once: Arc::new(tokio::sync::Semaphore::new(AT_ONCE)),
            generation: AtomicU64::new(0),
            runs: AtomicU64::new(0),
            #[cfg(test)]
            joined: std::sync::atomic::AtomicUsize::new(0),
        }
    }
}

/// A run's entry in `running`, removed when its task ends by any path —
/// finished, panicked, or dropped unfinished by a runtime shutting down — so
/// a dead run neither counts toward [`RUNNING_MAX`] nor takes joins. Owned
/// by the run's task from the moment it is spawned.
struct RunEntry {
    captures: Arc<Captures>,
    key: Key,
    run: u64,
}

impl Drop for RunEntry {
    fn drop(&mut self) {
        let mut running = crate::lock(&self.captures.running);
        if running.get(&self.key).is_some_and(|r| r.run == self.run) {
            running.remove(&self.key);
        }
    }
}

impl Captures {
    /// What is kept for `key` as of `now`: Some(None) is a failure still
    /// waited out.
    fn lookup(&self, key: &Key, now: Instant) -> Option<Option<Arc<PreludeEnv>>> {
        crate::lock(&self.kept).get(key, now).map(Outcome::env)
    }

    /// Keep `outcome` for `key`, unless a re-check came since the run began
    /// in `generation`: compared under the `kept` lock, where
    /// [`Captures::forget`] bumps it, so a re-check can never land between
    /// the comparison and the store.
    fn store(&self, key: Key, outcome: Outcome, generation: u64) {
        let mut kept = crate::lock(&self.kept);
        if self.generation.load(Ordering::Acquire) != generation {
            return;
        }
        kept.insert(key, outcome);
    }

    /// The user asked to look again: nothing kept serves, no run under way
    /// is joined or kept.
    fn forget(&self) {
        let mut kept = crate::lock(&self.kept);
        self.generation.fetch_add(1, Ordering::AcqRel);
        kept.clear();
    }

    /// What `run`, the capture for `key`, leaves: kept from before, the run
    /// under way joined (same generation), or a new one started on its own
    /// task. Lock order: `running`, then `kept`; nothing else takes both.
    async fn get<F>(self: &Arc<Self>, key: Key, run: F) -> Option<Arc<PreludeEnv>>
    where
        F: FnOnce() -> Result<PreludeEnv, Failure> + Send + 'static,
    {
        if let Some(hit) = self.lookup(&key, Instant::now()) {
            return hit;
        }
        let mut waiter = {
            let mut running = crate::lock(&self.running);
            // A run may have ended between the look and the lock.
            if let Some(hit) = self.lookup(&key, Instant::now()) {
                return hit;
            }
            let generation = self.generation.load(Ordering::Acquire);
            match running.get(&key) {
                // Joined: begun since the last re-check, its task alive.
                Some(r) if r.generation == generation && r.waiter.has_changed().is_ok() => {
                    #[cfg(test)]
                    self.joined.fetch_add(1, Ordering::SeqCst);
                    r.waiter.clone()
                }
                None if running.len() >= RUNNING_MAX => {
                    // Reported as a prelude that did not apply, in the same
                    // words, since that is what the session gets.
                    tracing::warn!(
                        reason = "too many preludes are being captured at once",
                        "the environment prelude did not apply; sessions start without it"
                    );
                    return None;
                }
                _ => {
                    let id = self.runs.fetch_add(1, Ordering::Relaxed);
                    let (tx, waiter) = tokio::sync::watch::channel(None);
                    running.insert(
                        key,
                        Running {
                            run: id,
                            generation,
                            waiter: waiter.clone(),
                        },
                    );
                    let entry = RunEntry {
                        captures: Arc::clone(self),
                        key,
                        run: id,
                    };
                    tokio::spawn(Arc::clone(self).finish(entry, generation, run, tx));
                    waiter
                }
            }
        };
        let ended = waiter.wait_for(Option::is_some).await.ok()?.clone();
        ended.flatten()
    }

    /// One run for `entry`'s key, on its own task: run, keep (if no
    /// re-check came), leave `running`, tell the waiters.
    async fn finish<F>(
        self: Arc<Self>,
        entry: RunEntry,
        generation: u64,
        run: F,
        tx: tokio::sync::watch::Sender<Option<Option<Arc<PreludeEnv>>>>,
    ) where
        F: FnOnce() -> Result<PreludeEnv, Failure> + Send + 'static,
    {
        let started = Instant::now();
        let result = match Arc::clone(&self.at_once).acquire_owned().await {
            Ok(permit) => tokio::task::spawn_blocking(move || {
                let _permit = permit;
                run()
            })
            .await
            .map_err(|err| err.to_string()),
            Err(err) => Err(err.to_string()),
        };
        let outcome = match result {
            Ok(Ok(env)) => {
                tracing::debug!(
                    ms = started.elapsed().as_millis() as u64,
                    "environment prelude captured"
                );
                Outcome::Env(Arc::new(env))
            }
            Ok(Err(reason)) => {
                tracing::warn!(%reason, "the environment prelude did not apply; sessions start without it");
                if matches!(reason, Failure::Timeout) {
                    Outcome::TimedOut
                } else {
                    Outcome::Failed
                }
            }
            Err(err) => {
                tracing::warn!(%err, "the environment prelude capture did not finish");
                Outcome::Failed
            }
        };
        self.store(entry.key, outcome.clone(), generation);
        drop(entry);
        tx.send_replace(Some(outcome.env()));
    }
}

static CAPTURES: LazyLock<Arc<Captures>> = LazyLock::new(Arc::default);

/// The environment the prelude in `prelude` leaves when run from `cwd`:
/// reused while it stands, else captured (bounded; one run per prelude and
/// folder, shared by every spawn that asks meanwhile). None when the file is
/// gone or the capture failed — the spawn then starts without the prelude,
/// as a failed prelude file write does on Unix.
/// Not run at all where a managed policy refuses unsigned scripts
/// (`policy_refuses`): the spawn starts without it, nothing is kept, so
/// nothing is retried on a timer, and the warning is logged once.
#[cfg(windows)]
pub(crate) async fn captured(prelude: &Path, cwd: &Path) -> Option<Arc<PreludeEnv>> {
    captured_with(prelude, cwd, policy_refuses).await
}

/// [`captured`] with the policy's answer for a shell given (tests force it).
#[cfg(windows)]
async fn captured_with(
    prelude: &Path,
    cwd: &Path,
    refuses: fn(&str) -> bool,
) -> Option<Arc<PreludeEnv>> {
    let path = prelude.to_path_buf();
    let (shell, text, inputs) = tokio::task::spawn_blocking(move || {
        let shell = powershell()?;
        if refuses(&shell) {
            note_refused(true);
            return None;
        }
        note_refused(false);
        let text = read_capped(&path)?;
        let inputs = capture_inputs(&shell);
        Some((shell, text, inputs))
    })
    .await
    .ok()
    .flatten()?;
    let key = key(&shell, cwd, &text, &inputs);
    let dir = prelude.parent()?.to_path_buf();
    let cwd = cwd.to_path_buf();
    CAPTURES
        .get(key, move || {
            // A copy of its own: the caller's file goes when the caller is
            // done with it, which may be before this run ends (a caller that
            // went away, or one that joined another caller's run).
            let copy = dir.join(format!("capture-{}.ps1", chimaera_core::generate_token()));
            std::fs::write(&copy, &text).map_err(|e| Failure::Write(e.kind()))?;
            // Tests never run the developer's own profile.
            #[cfg(test)]
            let profiles = Profiles::Skip;
            #[cfg(not(test))]
            let profiles = Profiles::User;
            let found = capture_blocking(&shell, &copy, &cwd, profiles, BUDGET);
            super::remove_prelude_path(&copy);
            let found = found?;
            for profile in &found.threw {
                // Its path only: the error's words may quote a value.
                tracing::warn!(
                    %profile,
                    "a PowerShell profile stopped with an error; what it set before that, and the prelude, still apply"
                );
            }
            if found.prelude_threw {
                // Not the error's words: they may quote a value.
                tracing::warn!(
                    "the environment prelude stopped with an error; sessions get what the PowerShell profiles set, without the prelude"
                );
            }
            Ok(found.env)
        })
        .await
}

/// Whether the managed (Group Policy) execution policy refuses unsigned
/// scripts for `shell`. The capture's script is Chimaera's own unsigned
/// text, sent as an encoded command no policy governs: running it there
/// would step around the administrator's policy, so it is not run.
/// Blocking: registry reads, no process.
#[cfg(windows)]
fn policy_refuses(shell: &str) -> bool {
    chimaera_core::win::powershell_policy_refuses(shell)
}

/// Whether the last look found the policy refusing: the warning is logged
/// when that starts, not at every spawn.
static REFUSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn note_refused(refused: bool) {
    if REFUSED.swap(refused, Ordering::AcqRel) != refused && refused {
        tracing::warn!(
            reason = %Failure::PolicyRefuses,
            "the environment prelude did not apply; sessions start without it"
        );
    }
}

/// Whether the PowerShell a prelude would run in is refused unsigned
/// scripts by a managed policy now: then no prelude file is written at all
/// (`environment::write_prelude`), so terminals, agents, probes and plugin
/// jobs all start as with no prelude rather than as with a failed one (a
/// probe or a job treats a failed capture as an error). Logged once when
/// it starts. Always false off Windows. Blocking: registry reads.
pub(crate) fn refused_here() -> bool {
    #[cfg(windows)]
    if let Some(shell) = powershell() {
        let refused = policy_refuses(&shell);
        note_refused(refused);
        return refused;
    }
    false
}

/// Why no prelude runs on this host, when that is a standing fact rather
/// than one run's failure: Settings → Environment shows it. None when
/// preludes run (or this is not Windows). Blocking: registry reads.
pub(crate) fn not_run_reason() -> Option<String> {
    refused_here().then(|| Failure::PolicyRefuses.to_string())
}

/// The user asked to look again (Extensions' re-check): the next spawn runs
/// the prelude afresh — it may compute values.
pub(crate) fn forget() {
    CAPTURES.forget();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn dump(list: &[(&str, &str)]) -> String {
        let text: String = list.iter().map(|(k, v)| format!("{k}={v}\0")).collect();
        base64::engine::general_purpose::STANDARD.encode(text)
    }

    #[test]
    fn only_what_the_prelude_changed_is_kept() {
        let env = PreludeEnv::diff(
            pairs(&[
                ("Path", r"C:\Windows"),
                ("PSModulePath", "ps-own"),
                ("KEEP", "same"),
                ("CHANGED", "old"),
            ]),
            pairs(&[
                ("Path", r"C:\tools;C:\Windows"),
                ("PSModulePath", "ps-own"),
                ("KEEP", "same"),
                ("CHANGED", "new"),
                ("ADDED", "1"),
                ("CHIMAERA_SESSION", "s-x"),
            ]),
        );
        assert_eq!(env.path.as_deref(), Some(r"C:\tools;C:\Windows"));
        assert_eq!(env.vars, pairs(&[("CHANGED", "new"), ("ADDED", "1")]));
        // Case only differs: Windows sees one variable, unchanged.
        let same = PreludeEnv::diff(pairs(&[("Path", "a")]), pairs(&[("PATH", "a")]));
        assert!(same.path.is_none() && same.vars.is_empty());
    }

    #[test]
    fn the_dump_is_read_between_the_markers_only() {
        let nonce = "n1";
        let [start, mid, profiles, prelude, after, end] = markers(nonce);
        let threw = base64::engine::general_purpose::STANDARD.encode("C:\\p\\a.ps1\nC:\\p\\b.ps1");
        let head = format!(
            "chatter {end}\nWrite-Host noise\n\n{start}\n{}\n{mid}\n{}\n{profiles}\n{threw}\n{prelude}\n",
            dump(&[("A", "1"), ("Path", r"C:\w"), ("=C:", r"C:\x")]),
            dump(&[("A", "2"), ("Path", r"C:\p;C:\w")]),
        );
        let out = format!(
            "{head}prelude says {after} hi\n\n{after}\n{}\n{end}\n",
            dump(&[("A", "3"), ("Path", r"C:\q;C:\p;C:\w"), ("V", "x=y\nz")]),
        );
        let found = parse(out.as_bytes(), nonce).expect("parsed");
        assert_eq!(found.env.vars, pairs(&[("A", "3"), ("V", "x=y\nz")]));
        assert_eq!(found.env.path.as_deref(), Some(r"C:\q;C:\p;C:\w"));
        assert_eq!(found.threw, [r"C:\p\a.ps1", r"C:\p\b.ps1"]);
        assert!(!found.prelude_threw);
        // The shell ended in the prelude (a throw), or mid-way through the
        // last dump: what the profiles set stands, and the throw is said.
        for cut in [
            head.clone(),
            format!("{head}noise\n{after}\n{}", dump(&[("A", "3")])),
        ] {
            let cut = parse(cut.as_bytes(), nonce).expect("parsed");
            assert_eq!(cut.env.vars, pairs(&[("A", "2")]));
            assert_eq!(cut.env.path.as_deref(), Some(r"C:\p;C:\w"));
            assert!(cut.prelude_threw);
        }
        // Only a throw's exit code makes the cut a throw; any other end
        // (`[Environment]::Exit(0)`, a shell ended from outside) stopped it.
        let cut = || parse(head.as_bytes(), nonce).expect("parsed");
        let threw = without_last_dump(cut(), Some(THREW_EXIT));
        assert!(threw.is_ok_and(|f| f.prelude_threw));
        for code in [Some(0), Some(3), None] {
            let stopped = without_last_dump(cut(), code);
            assert!(
                matches!(stopped, Err(Failure::Stopped(c)) if c == code),
                "{code:?}"
            );
        }
        // None threw: an empty list.
        let calm = format!(
            "\n{start}\n{}\n{mid}\n{}\n{profiles}\n\n{prelude}\n\n{after}\n{}\n{end}\n",
            dump(&[("A", "1")]),
            dump(&[("A", "1")]),
            dump(&[("A", "1")]),
        );
        assert!(parse(calm.as_bytes(), nonce)
            .expect("parsed")
            .threw
            .is_empty());
        // Ended before the profiles' dump was out: nothing to go on.
        let early = format!("\n{start}\n{}\n{mid}\n", dump(&[("A", "1")]));
        assert!(parse(early.as_bytes(), nonce).is_none());
        // Another run's markers are not this one's.
        assert!(parse(out.as_bytes(), "n2").is_none());
        // Not base64: a shell that printed something else between them.
        let junk = format!(
            "\n{start}\nnot base64!\n{mid}\nx\n{profiles}\n\n{prelude}\n\n{after}\nx\n{end}\n"
        );
        assert!(parse(junk.as_bytes(), nonce).is_none());
        let junk_last = format!(
            "\n{start}\n{}\n{mid}\n{}\n{profiles}\n\n{prelude}\n\n{after}\nnot base64!\n{end}\n",
            dump(&[("A", "1")]),
            dump(&[("A", "1")]),
        );
        assert!(parse(junk_last.as_bytes(), nonce).is_none());
    }

    #[test]
    fn a_spawn_keeps_its_own_values_and_path_order() {
        let prelude = PreludeEnv {
            vars: pairs(&[("CONDA_PREFIX", r"C:\c\envs\x"), ("CHIMAERA_THEME", "no")]),
            path: Some(r"C:\c\envs\x;C:\Windows\system32".to_string()),
        };
        let daemon = r"C:\Windows\system32";
        let mut env = pairs(&[
            ("PATH", r"C:\shims;C:\agent-runtime;C:\Windows\system32"),
            ("CHIMAERA_SHIMS", r"C:\shims"),
            ("chimaera_theme", "dark"),
        ]);
        prelude.overlay(&mut env, daemon);
        let get = |n: &str| env.iter().find(|(k, _)| k == n).map(|(_, v)| v.as_str());
        assert_eq!(
            get("PATH"),
            Some(r"C:\shims;C:\agent-runtime;C:\c\envs\x;C:\Windows\system32")
        );
        assert_eq!(get("CONDA_PREFIX"), Some(r"C:\c\envs\x"));
        assert_eq!(
            get("CHIMAERA_THEME"),
            None,
            "the spawn's own spelling stays"
        );
        assert_eq!(get("chimaera_theme"), Some("dark"));

        // A whole environment takes the prelude's values.
        let mut full = pairs(&[("Path", daemon), ("CONDA_PREFIX", "old")]);
        prelude.apply_to(&mut full);
        assert_eq!(
            full,
            pairs(&[
                ("Path", r"C:\c\envs\x;C:\Windows\system32"),
                ("CONDA_PREFIX", r"C:\c\envs\x"),
                ("CHIMAERA_THEME", "no"),
            ])
        );
    }

    #[test]
    fn the_script_carries_no_path_and_runs_the_profiles_first() {
        let s = script("n");
        // Paths arrive in the environment, so none needs quoting.
        assert!(s.contains(&format!("$__chimaera_file = $env:{RUN_VAR}")));
        assert!(s.contains(&format!("$__chimaera_which = $env:{PROFILES_VAR}")));
        assert!(s.contains("$PROFILE.CurrentUserCurrentHost"));
        // The hand-over variables leave before the first dump; the profiles
        // run after it (what they set carries over) and before the prelude.
        let before = s.find("$__chimaera_before = ").unwrap();
        let profiles = s.find("$null = . $__chimaera_profile").unwrap();
        let profiled = s.find("$__chimaera_profiled = ").unwrap();
        let prelude = s.find("$null = . $__chimaera_file").unwrap();
        assert!(s.find("Remove-Item -Path Env:").unwrap() < before);
        assert!(before < profiles && profiles < profiled && profiled < prelude);
        // The profiles' dump is out before the prelude runs, and nothing
        // traps the prelude's errors: one would end it at its first.
        let first_write = s.find("[Console]::Out.Write(").unwrap();
        assert!(profiled < first_write && first_write < prelude);
        assert!(!s.contains("trap") && !s.contains("try { $null = . $__chimaera_file"));
        assert!(!s.contains("conda"), "no tool has code of its own");
        // UTF-16LE, as -EncodedCommand reads it.
        #[cfg(windows)]
        {
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(chimaera_core::win::encoded_command("é"))
                .unwrap();
            assert_eq!(decoded, vec![0xE9, 0x00]);
        }
    }

    fn one_var(value: &str) -> PreludeEnv {
        PreludeEnv {
            vars: pairs(&[("V", value)]),
            path: None,
        }
    }

    /// Wait (up to 10 s) until `count` reaches `n`; whether it did.
    fn wait_count(count: &(Mutex<usize>, std::sync::Condvar), n: usize) -> bool {
        let (lock, cv) = count;
        let guard = crate::lock(lock);
        let (guard, _) = cv
            .wait_timeout_while(guard, Duration::from_secs(10), |c| *c < n)
            .unwrap();
        *guard >= n
    }

    fn bump(count: &(Mutex<usize>, std::sync::Condvar)) {
        *crate::lock(&count.0) += 1;
        count.1.notify_all();
    }

    /// Two preludes (two keys) run side by side: each run waits until both
    /// have started, which only happens if neither waits on the other.
    #[tokio::test]
    async fn captures_of_different_preludes_run_side_by_side() {
        let captures = Arc::new(Captures::default());
        let started = Arc::new((Mutex::new(0), std::sync::Condvar::new()));
        let run = |v: &'static str| {
            let started = Arc::clone(&started);
            move || {
                bump(&started);
                if wait_count(&started, 2) {
                    Ok(one_var(v))
                } else {
                    Err(Failure::Timeout)
                }
            }
        };
        let (a, b) = tokio::join!(
            captures.get([1; 32], run("a")),
            captures.get([2; 32], run("b")),
        );
        assert_eq!(a.expect("a ran beside b").vars, pairs(&[("V", "a")]));
        assert_eq!(b.expect("b ran beside a").vars, pairs(&[("V", "b")]));
    }

    /// Spawns racing on one prelude share one run; the next is answered
    /// from what it kept.
    #[tokio::test]
    async fn spawns_asking_for_one_prelude_share_its_run() {
        let captures = Arc::new(Captures::default());
        let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let run = || {
            let runs = Arc::clone(&runs);
            move || {
                runs.fetch_add(1, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(200));
                Ok(one_var("x"))
            }
        };
        let (a, b, c) = tokio::join!(
            captures.get([3; 32], run()),
            captures.get([3; 32], run()),
            captures.get([3; 32], run()),
        );
        assert!(a.is_some() && b.is_some() && c.is_some());
        assert!(captures.get([3; 32], run()).await.is_some());
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }

    /// A caller that goes away mid-run (a client disconnect) leaves the run
    /// to finish and be kept: no second PowerShell for the same prelude.
    #[tokio::test]
    async fn a_caller_that_goes_away_leaves_the_run_to_finish() {
        let captures = Arc::new(Captures::default());
        let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let started = Arc::new((Mutex::new(0), std::sync::Condvar::new()));
        let release = Arc::new((Mutex::new(0), std::sync::Condvar::new()));
        let run = || {
            let (runs, started, release) = (
                Arc::clone(&runs),
                Arc::clone(&started),
                Arc::clone(&release),
            );
            move || {
                runs.fetch_add(1, Ordering::SeqCst);
                bump(&started);
                wait_count(&release, 1);
                Ok(one_var("kept"))
            }
        };
        let caller = tokio::spawn({
            let captures = Arc::clone(&captures);
            let run = run();
            async move { captures.get([4; 32], run).await }
        });
        let probe = Arc::clone(&started);
        assert!(tokio::task::spawn_blocking(move || wait_count(&probe, 1))
            .await
            .unwrap());
        caller.abort();
        assert!(caller.await.unwrap_err().is_cancelled());
        // Asked again while it still runs: joined, not started anew. The run
        // is released only once the new caller has joined it, so this can't
        // pass through the cache instead.
        let again = tokio::spawn({
            let captures = Arc::clone(&captures);
            let run = run();
            async move { captures.get([4; 32], run).await }
        });
        assert!(until(|| captures.joined.load(Ordering::SeqCst) == 1).await);
        bump(&release);
        let env = again.await.unwrap().expect("the first run's result");
        assert_eq!(env.vars, pairs(&[("V", "kept")]));
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }

    /// Yield to the runtime until `done`, at most a bounded number of turns;
    /// whether it came true.
    async fn until(done: impl Fn() -> bool) -> bool {
        for _ in 0..100_000 {
            if done() {
                return true;
            }
            tokio::task::yield_now().await;
        }
        done()
    }

    /// A prelude that ran out of time is tried again only after
    /// [`TIMEOUT_RETRY`], one that failed fast after [`FAILED_RETRY`]; the
    /// clock is the caller's, so this holds on a host booted a moment ago.
    #[test]
    fn a_timed_out_capture_waits_longer_before_a_retry() {
        assert!(TIMEOUT_RETRY >= 4 * FAILED_RETRY);
        let captures = Captures::default();
        let at = Instant::now();
        for (key, outcome) in [([5; 32], Outcome::Failed), ([6; 32], Outcome::TimedOut)] {
            crate::lock(&captures.kept).insert_at(key, outcome, at);
        }
        assert!(matches!(captures.lookup(&[5; 32], at), Some(None)));
        let later = at + Duration::from_secs(120);
        assert!(
            captures.lookup(&[5; 32], later).is_none(),
            "a fast failure retries"
        );
        assert!(
            matches!(captures.lookup(&[6; 32], later), Some(None)),
            "a timeout is still waited out"
        );
        assert!(captures
            .lookup(&[6; 32], at + TIMEOUT_RETRY + Duration::from_secs(1))
            .is_none());
    }

    /// A run that ran out of time is kept as one (and so waited out longer).
    #[tokio::test]
    async fn a_timeout_is_kept_as_one() {
        let captures = Arc::new(Captures::default());
        assert!(captures
            .get([7; 32], || Err(Failure::Timeout))
            .await
            .is_none());
        let kept = crate::lock(&captures.kept);
        assert!(matches!(
            kept.get(&[7; 32], Instant::now()),
            Some(Outcome::TimedOut)
        ));
    }

    type Gate = Arc<(Mutex<usize>, std::sync::Condvar)>;

    fn gate() -> Gate {
        Arc::new((Mutex::new(0), std::sync::Condvar::new()))
    }

    /// A run that says it started, waits for `release`, and leaves `value`.
    fn gated(
        started: &Gate,
        release: &Gate,
        value: &'static str,
    ) -> impl FnOnce() -> Result<PreludeEnv, Failure> + Send + 'static {
        let (started, release) = (Arc::clone(started), Arc::clone(release));
        move || {
            bump(&started);
            if wait_count(&release, 1) {
                Ok(one_var(value))
            } else {
                Err(Failure::Timeout)
            }
        }
    }

    async fn started(gate: &Gate, n: usize) -> bool {
        let gate = Arc::clone(gate);
        tokio::task::spawn_blocking(move || wait_count(&gate, n))
            .await
            .unwrap()
    }

    /// A re-check that lands while a run is under way: the run answers its
    /// own waiter, but what it found is not kept for the spawns after.
    #[tokio::test]
    async fn a_recheck_mid_run_keeps_nothing_from_it() {
        let captures = Arc::new(Captures::default());
        let (began, release) = (gate(), gate());
        let waiter = tokio::spawn({
            let captures = Arc::clone(&captures);
            let run = gated(&began, &release, "old");
            async move { captures.get([8; 32], run).await }
        });
        assert!(started(&began, 1).await);
        captures.forget();
        bump(&release);
        let env = waiter.await.unwrap().expect("its own waiter is answered");
        assert_eq!(env.vars, pairs(&[("V", "old")]));
        assert!(captures.lookup(&[8; 32], Instant::now()).is_none());
        assert!(crate::lock(&captures.running).is_empty());
    }

    /// A spawn after a re-check never joins the run that began before it: a
    /// new run starts, the old one ends for its own waiter, and only the new
    /// one's result is kept.
    #[tokio::test]
    async fn a_spawn_after_a_recheck_never_joins_the_older_run() {
        let captures = Arc::new(Captures::default());
        let (old_began, old_release) = (gate(), gate());
        let (new_began, new_release) = (gate(), gate());
        let old = tokio::spawn({
            let captures = Arc::clone(&captures);
            let run = gated(&old_began, &old_release, "old");
            async move { captures.get([9; 32], run).await }
        });
        assert!(started(&old_began, 1).await);
        captures.forget();
        let new = tokio::spawn({
            let captures = Arc::clone(&captures);
            let run = gated(&new_began, &new_release, "new");
            async move { captures.get([9; 32], run).await }
        });
        assert!(started(&new_began, 1).await, "a second run started");
        assert_eq!(captures.joined.load(Ordering::SeqCst), 0);
        // The old run ends first: it must neither be kept nor take the new
        // run's place in `running`.
        bump(&old_release);
        assert_eq!(old.await.unwrap().unwrap().vars, pairs(&[("V", "old")]));
        assert!(captures.lookup(&[9; 32], Instant::now()).is_none());
        assert_eq!(crate::lock(&captures.running).len(), 1);
        bump(&new_release);
        assert_eq!(new.await.unwrap().unwrap().vars, pairs(&[("V", "new")]));
        let kept = captures.lookup(&[9; 32], Instant::now());
        assert_eq!(kept.flatten().unwrap().vars, pairs(&[("V", "new")]));
    }

    /// A run whose task is dropped unfinished (its runtime shutting down)
    /// leaves `running`, so it never counts toward [`RUNNING_MAX`].
    #[test]
    fn a_run_dropped_with_its_runtime_leaves_no_entry() {
        let captures = Arc::new(Captures::default());
        let (began, release) = (gate(), gate());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let caller = rt.spawn({
            let captures = Arc::clone(&captures);
            let run = gated(&began, &release, "never");
            async move { captures.get([10; 32], run).await }
        });
        rt.block_on(async {
            assert!(started(&began, 1).await);
        });
        assert_eq!(crate::lock(&captures.running).len(), 1);
        drop(caller);
        rt.shutdown_background();
        assert!(
            crate::lock(&captures.running).is_empty(),
            "a dropped run's entry stayed"
        );
        // Let the blocking run end.
        bump(&release);
    }

    #[test]
    fn a_capture_key_is_every_input() {
        let cwd = Path::new(r"C:\w");
        let base = key("pwsh.exe", cwd, "$env:A = 1", b"p1");
        assert_eq!(base, key("pwsh.exe", cwd, "$env:A = 1", b"p1"));
        assert_ne!(base, key("powershell.exe", cwd, "$env:A = 1", b"p1"));
        assert_ne!(
            base,
            key("pwsh.exe", Path::new(r"C:\v"), "$env:A = 1", b"p1")
        );
        assert_ne!(base, key("pwsh.exe", cwd, "$env:A = 2", b"p1"));
        assert_ne!(base, key("pwsh.exe", cwd, "$env:A = 1", b"p2"));
    }

    /// The daemon's environment is an input: a variable that changes (the
    /// registry followed while it runs) is another capture; the order the
    /// environment lists them in is not.
    #[test]
    fn the_daemons_environment_is_a_capture_input() {
        let env = |list: &[(&str, &str)]| -> Vec<(OsString, OsString)> {
            list.iter()
                .map(|(k, v)| (OsString::from(k), OsString::from(v)))
                .collect()
        };
        let base = inputs_of(&[], env(&[("A", "1"), ("B", "2")]));
        assert_eq!(base, inputs_of(&[], env(&[("B", "2"), ("A", "1")])));
        assert_ne!(base, inputs_of(&[], env(&[("A", "1"), ("B", "3")])));
        assert_ne!(
            base,
            inputs_of(&[], env(&[("A", "1"), ("B", "2"), ("C", "")]))
        );
        // Names and values are framed: moving a byte across is another key.
        assert_ne!(
            inputs_of(&[], env(&[("AB", "")])),
            inputs_of(&[], env(&[("A", "B")]))
        );
        // A profile that is missing is an input too (its later creation is
        // another capture).
        let missing = PathBuf::from("chimaera-no-such-profile.ps1");
        assert_ne!(base, inputs_of(&[missing], env(&[("A", "1"), ("B", "2")])));
    }

    /// The profile files a terminal loads, in its order, for both shells.
    #[cfg(windows)]
    #[test]
    fn profile_files_follow_each_shell() {
        let pwsh = profile_files(r"C:\Program Files\PowerShell\7\pwsh.exe");
        assert_eq!(
            pwsh[0],
            Path::new(r"C:\Program Files\PowerShell\7\profile.ps1")
        );
        assert_eq!(
            pwsh[1],
            Path::new(r"C:\Program Files\PowerShell\7\Microsoft.PowerShell_profile.ps1")
        );
        let docs = dirs::document_dir().expect("a Documents folder");
        assert_eq!(
            pwsh[3],
            docs.join("PowerShell")
                .join("Microsoft.PowerShell_profile.ps1")
        );
        let inbox = profile_files(&inbox());
        assert_eq!(inbox[2], docs.join("WindowsPowerShell").join("profile.ps1"));
        assert_eq!(inbox.len(), 4);
    }

    #[cfg(windows)]
    fn inbox() -> String {
        inbox_powershell().expect("SystemRoot is set")
    }

    #[cfg(windows)]
    fn prelude_file(dir: &Path, text: &str) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join("prelude.ps1");
        std::fs::write(&path, format!("\u{FEFF}{text}")).unwrap();
        path
    }

    /// Every character PowerShell takes for a single quote: `'` and
    /// U+2018–U+201B. A folder named with them must not end a literal.
    #[cfg(windows)]
    const QUOTES: &str = "'\u{2018}\u{2019}\u{201A}\u{201B}";

    /// The real thing, in Windows PowerShell: a prelude's variable and PATH
    /// entry come back, its output and errors don't stop it, and what
    /// PowerShell sets for itself stays out. Its folder's name holds every
    /// single-quote character.
    #[cfg(windows)]
    #[test]
    fn a_prelude_runs_and_leaves_its_environment() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-prelude-capture-O{QUOTES}Brien-{}",
            std::process::id()
        ));
        let prelude = prelude_file(
            &dir,
            "Write-Output 'to stdout'\nWrite-Host 'to the host'\n\
             Get-Item 'C:\\chimaera-no-such-item'\n\
             $env:PRELUDE_TEST = 'grüß'\n$env:Path = 'C:\\prelude-bin;' + $env:Path\n",
        );
        let env = capture_blocking(&inbox(), &prelude, &dir, Profiles::Skip, BUDGET)
            .expect("captured")
            .env;
        assert_eq!(env.vars, pairs(&[("PRELUDE_TEST", "grüß")]));
        assert!(env
            .path
            .as_deref()
            .is_some_and(|p| p.starts_with(r"C:\prelude-bin;")));
    }

    /// Where a Group Policy allows only signed scripts, no PowerShell
    /// starts for the prelude: the spawn gets nothing from it at once (no
    /// budget spent, nothing kept to retry), and the reason reads as
    /// Settings shows it. Where the policy lets it, the same prelude runs.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_refusing_managed_policy_runs_no_prelude() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-prelude-refused-{}",
            std::process::id()
        ));
        let prelude = prelude_file(&dir, "$env:REFUSED_TEST = 'ran'\n");
        let started = Instant::now();
        assert!(captured_with(&prelude, &dir, |_| true).await.is_none());
        assert!(started.elapsed() < Duration::from_secs(5));
        // Nothing was kept: a second spawn asks the policy again, and
        // still starts no PowerShell.
        assert!(captured_with(&prelude, &dir, |_| true).await.is_none());
        assert!(
            Failure::PolicyRefuses
                .to_string()
                .starts_with("This computer's PowerShell policy allows only signed scripts"),
            "{}",
            Failure::PolicyRefuses
        );
        let ran = captured_with(&prelude, &dir, |_| false)
            .await
            .expect("captured");
        assert_eq!(ran.vars, pairs(&[("REFUSED_TEST", "ran")]));
    }

    /// A prelude that throws applies nothing of its own; one that prints
    /// without end, or never ends, is no capture, within the budget's bound;
    /// `exit` ends it where it stands.
    #[cfg(windows)]
    #[test]
    fn a_prelude_that_fails_or_hangs_is_no_capture() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-prelude-fails-{}",
            std::process::id()
        ));
        let shell = inbox();
        let prelude = prelude_file(&dir, "$env:A = 1\nthrow 'boom'\n");
        let threw =
            capture_blocking(&shell, &prelude, &dir, Profiles::Skip, BUDGET).expect("captured");
        assert!(threw.prelude_threw);
        assert!(threw.env.vars.is_empty() && threw.env.path.is_none());
        let prelude = prelude_file(&dir, "$env:A = 1\nexit 3\n$env:B = 2\n");
        let ended = capture_blocking(&shell, &prelude, &dir, Profiles::Skip, BUDGET)
            .expect("captured")
            .env;
        assert_eq!(ended.vars, pairs(&[("A", "1")]));
        // `[Environment]::Exit` ends the shell, not with a throw's code: a run
        // that stopped, never a capture kept for its whole lifetime.
        let prelude = prelude_file(&dir, "$env:A = 1\n[Environment]::Exit(0)\n");
        let quit = capture_blocking(&shell, &prelude, &dir, Profiles::Skip, BUDGET);
        assert!(matches!(quit, Err(Failure::Stopped(Some(0)))), "{quit:?}");
        let prelude = prelude_file(&dir, "while ($true) { Start-Sleep -Milliseconds 100 }\n");
        let started = Instant::now();
        let hung = capture_blocking(
            &shell,
            &prelude,
            &dir,
            Profiles::Skip,
            Duration::from_secs(3),
        );
        assert!(matches!(hung, Err(Failure::Timeout)), "{hung:?}");
        assert!(started.elapsed() < Duration::from_secs(8));
        let prelude = prelude_file(
            &dir,
            "while ($true) { [Console]::Out.Write('x' * 65536) }\n",
        );
        let loud = capture_blocking(&shell, &prelude, &dir, Profiles::Skip, BUDGET);
        assert!(matches!(loud, Err(Failure::TooLarge)), "{loud:?}");
    }

    /// The user's profiles run before the prelude, in order: what they set
    /// (a variable, a PATH entry, a function the prelude calls, as a `conda
    /// init` block defines `conda`) is in place for the prelude and carries
    /// over; their output is discarded; one that throws stops there, is
    /// reported, and neither the next profile nor the prelude is lost; a
    /// prompt fails rather than waits; `exit` leaves only that profile.
    #[cfg(windows)]
    #[test]
    fn the_profiles_run_before_the_prelude() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-prelude-profile-{QUOTES}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let profile = |name: &str, text: &str| {
            let path = dir.join(name);
            std::fs::write(&path, format!("\u{FEFF}{text}")).unwrap();
            path
        };
        let first = profile(
            "all-hosts.ps1",
            "Write-Output 'profile says hi'\nWrite-Host 'to the host'\n\
             $env:FROM_PROFILE = 'set'\n$env:Path = 'C:\\profile-bin;' + $env:Path\n\
             function global:Use-Tool([string]$name) { $env:TOOL_ENV = $name; $env:Path = 'C:\\tool\\' + $name + ';' + $env:Path }\n\
             if ($env:CHIMAERA_PROFILE_CAPTURE) { $env:SAW_CAPTURE = 'yes' }\n",
        );
        let throws = profile(
            "throws.ps1",
            "$env:BEFORE_THROW = 'kept'\nthrow 'profile boom'\n$env:AFTER_THROW = 'never'\n",
        );
        // A prompt in a non-interactive shell is an error, never a wait.
        let prompts = profile(
            "prompts.ps1",
            "$env:BEFORE_PROMPT = 'kept'\n$answer = Read-Host 'name?'\n$env:AFTER_PROMPT = 'never'\n",
        );
        let exits = profile(
            "exits.ps1",
            "$env:BEFORE_EXIT = 'kept'\nexit 4\n$env:AFTER_EXIT = 'never'\n",
        );
        let missing = dir.join("missing.ps1");
        let files = [first, throws.clone(), prompts.clone(), exits, missing];
        let prelude = prelude_file(
            &dir,
            "Use-Tool demo\n$env:FROM_PRELUDE = $env:FROM_PROFILE + '-then-prelude'\n",
        );
        let started = Instant::now();
        let found = capture_blocking(
            &inbox(),
            &prelude,
            &dir,
            Profiles::Files(files.to_vec()),
            BUDGET,
        )
        .expect("captured");
        assert!(
            started.elapsed() < Duration::from_secs(25),
            "nothing waited"
        );
        assert!(!found.prelude_threw);
        let mut vars = found.env.vars.clone();
        vars.sort();
        assert_eq!(
            vars,
            pairs(&[
                ("BEFORE_EXIT", "kept"),
                ("BEFORE_PROMPT", "kept"),
                ("BEFORE_THROW", "kept"),
                ("FROM_PRELUDE", "set-then-prelude"),
                ("FROM_PROFILE", "set"),
                ("SAW_CAPTURE", "yes"),
                ("TOOL_ENV", "demo"),
            ])
        );
        let path = found.env.path.expect("PATH");
        assert!(path.starts_with(r"C:\tool\demo;C:\profile-bin;"), "{path}");
        assert_eq!(
            found.threw,
            vec![throws.display().to_string(), prompts.display().to_string()]
        );

        // Without profiles nothing of them runs, and the prelude's call to
        // what a profile would have defined is an ordinary error.
        let bare =
            capture_blocking(&inbox(), &prelude, &dir, Profiles::Skip, BUDGET).expect("captured");
        assert_eq!(bare.env.vars, pairs(&[("FROM_PRELUDE", "-then-prelude")]));
        assert!(bare.threw.is_empty());

        // A prelude that throws loses what it set, never what the profiles
        // set: the agents keep the profile's environment a terminal has.
        let prelude = prelude_file(
            &dir,
            "$env:FROM_PRELUDE = 'half'\n$env:Path = 'C:\\half-prelude;' + $env:Path\nthrow 'prelude boom'\n",
        );
        let threw = capture_blocking(
            &inbox(),
            &prelude,
            &dir,
            Profiles::Files(files.to_vec()),
            BUDGET,
        )
        .expect("captured");
        assert!(threw.prelude_threw);
        assert!(threw
            .env
            .vars
            .iter()
            .any(|(k, v)| k == "FROM_PROFILE" && v == "set"));
        assert!(threw.env.vars.iter().all(|(k, _)| k != "FROM_PRELUDE"));
        let path = threw.env.path.expect("the profile's PATH");
        assert!(path.starts_with(r"C:\profile-bin;"), "{path}");
    }

    /// `$PROFILE` as the shell itself reports it is what the key stamps.
    #[cfg(windows)]
    #[test]
    fn profile_files_match_what_the_shell_loads() {
        let shell = inbox();
        let out = std::process::Command::new(&shell)
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"])
            .arg(
                "$PROFILE.AllUsersAllHosts; $PROFILE.AllUsersCurrentHost; \
                 $PROFILE.CurrentUserAllHosts; $PROFILE.CurrentUserCurrentHost",
            )
            .output()
            .expect("run powershell");
        let reported: Vec<PathBuf> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(|l| PathBuf::from(l.trim()))
            .collect();
        let ours: Vec<String> = profile_files(&shell)
            .iter()
            .map(|p| p.display().to_string().to_ascii_lowercase())
            .collect();
        let theirs: Vec<String> = reported
            .iter()
            .map(|p| p.display().to_string().to_ascii_lowercase())
            .collect();
        assert_eq!(ours, theirs);
    }
}
