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
//! throws never reaches the second dump and applies nothing; an ordinary
//! error (a missing command, a failed cmdlet) is reported to its stderr,
//! which nobody reads, and the next line runs, as in a shell. `exit` in a
//! dot-sourced script leaves that script only, so it ends the prelude there
//! and what ran before it applies.
//!
//! `conda activate` works without `conda init`: when a conda is installed, a
//! `conda` function stands ready that, on first use, evaluates `conda
//! shell.powershell hook` (what `conda init` puts in a profile) and hands
//! its arguments to the real command. Nothing runs unless the prelude calls
//! `conda`; the prelude text itself is never read.
//!
//! A capture is reused while its inputs stand (the shell, the folder, the
//! prelude's text), up to [`KEEP`]; a failed one for [`FAILED_RETRY`], one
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
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use sha2::Digest;

/// The whole run: PowerShell's startup, the prelude, the dump. Windows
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

fn same_dir(a: &str, b: &str) -> bool {
    let trim = |d: &str| d.trim_end_matches(['\\', '/']).to_string();
    trim(a).eq_ignore_ascii_case(&trim(b))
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
fn powershell() -> Option<String> {
    let shell = chimaera_core::login_shell();
    let name = Path::new(&shell)
        .file_stem()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if name == "pwsh" || name == "powershell" {
        return Some(shell);
    }
    let root = std::env::var_os("SystemRoot")?;
    let inbox = Path::new(&root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    inbox
        .is_file()
        .then(|| inbox.to_string_lossy().into_owned())
}

/// Where conda's installers put it when it is not on PATH (the default for
/// Anaconda and Miniconda on Windows): under the home folder, the per-user
/// app data folder, or ProgramData.
fn conda_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = chimaera_core::paths::home_dir().into_iter().collect();
    for var in ["LOCALAPPDATA", "ProgramData"] {
        if let Some(dir) = std::env::var_os(var).filter(|d| !d.is_empty()) {
            roots.push(PathBuf::from(dir));
        }
    }
    roots
}

/// The conda executable, if one is installed: `CONDA_EXE` (set in a shell
/// conda already activated), else `conda` on `path_var` (`Scripts\conda.exe`,
/// or `condabin\conda.bat`, whose install's `Scripts\conda.exe` is taken when
/// present), else the usual install folders under `roots`. Blocking: stats.
fn find_conda(
    conda_exe: Option<OsString>,
    path_var: Option<&OsStr>,
    roots: &[PathBuf],
) -> Option<PathBuf> {
    if let Some(exe) = conda_exe
        .filter(|e| !e.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_file())
    {
        return Some(exe);
    }
    if let Some(found) = path_var.and_then(|p| chimaera_core::paths::find_on_path("conda", Some(p)))
    {
        let beside = found
            .parent()
            .and_then(Path::parent)
            .map(|install| install.join("Scripts").join("conda.exe"))
            .filter(|exe| exe.is_file());
        return Some(beside.unwrap_or(found));
    }
    roots.iter().find_map(|root| {
        ["miniconda3", "anaconda3", "miniforge3", "mambaforge"]
            .iter()
            .map(|name| root.join(name).join("Scripts").join("conda.exe"))
            .find(|exe| exe.is_file())
    })
}

fn markers(nonce: &str) -> [String; 3] {
    ["start", "mid", "end"].map(|m| format!("chimaera-prelude-{nonce}-{m}"))
}

/// The prelude file the capturing shell dot-sources, handed over in its
/// environment rather than spliced into the script: no path then needs
/// PowerShell quoting, whose single quote has five spellings (`'` and
/// U+2018–U+201B), and a name like `O’Brien` can't end a literal early.
const RUN_VAR: &str = "CHIMAERA_PRELUDE_RUN";
/// The conda executable the lazy `conda` function calls, handed over the
/// same way.
const CONDA_VAR: &str = "CHIMAERA_PRELUDE_CONDA";

/// The script the capturing PowerShell runs: dump, prelude (dot-sourced, its
/// output discarded), dump. `conda`: offer the lazy `conda` function. The
/// two hand-over variables leave the environment before the first dump.
fn script(conda: bool, nonce: &str) -> String {
    let [start, mid, end] = markers(nonce);
    let mut s = format!(
        "$ErrorActionPreference = 'Continue'\n\
         $ProgressPreference = 'SilentlyContinue'\n\
         $__chimaera_file = $env:{RUN_VAR}\n\
         $global:__chimaera_conda = $env:{CONDA_VAR}\n\
         Remove-Item -Path Env:{RUN_VAR}, Env:{CONDA_VAR} -ErrorAction SilentlyContinue\n\
         function __chimaera_env {{\n\
         \x20 $b = New-Object System.Text.StringBuilder\n\
         \x20 foreach ($e in [Environment]::GetEnvironmentVariables().GetEnumerator()) {{\n\
         \x20   [void]$b.Append($e.Key).Append('=').Append($e.Value).Append([char]0)\n\
         \x20 }}\n\
         \x20 [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($b.ToString()))\n\
         }}\n",
    );
    if conda {
        s.push_str(
            "function global:conda {\n\
             \x20 Remove-Item -Path Function:\\conda -ErrorAction SilentlyContinue\n\
             \x20 $__chimaera_hook = & $global:__chimaera_conda shell.powershell hook | Out-String\n\
             \x20 if ($__chimaera_hook) { Invoke-Expression $__chimaera_hook }\n\
             \x20 conda @args\n\
             }\n",
        );
    }
    s.push_str(&format!(
        "$__chimaera_before = __chimaera_env\n\
         $null = . $__chimaera_file\n\
         [Console]::Out.Write(\"`n{start}`n\" + $__chimaera_before + \"`n{mid}`n\" + (__chimaera_env) + \"`n{end}`n\")\n\
         [Console]::Out.Flush()\n\
         exit 0\n",
    ));
    s
}

/// `-EncodedCommand`'s argument: base64 of the UTF-16LE script. A plain
/// `-Command` would go through PowerShell's own command-line re-parsing,
/// which eats quotes.
fn encoded(script: &str) -> String {
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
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

/// The two dumps between the markers. Everything before the start line is
/// the prelude's chatter and ignored.
fn parse(bytes: &[u8], nonce: &str) -> Option<PreludeEnv> {
    let [start, mid, end] = markers(nonce).map(|m| format!("\n{m}\n"));
    let from = find(bytes, start.as_bytes())? + start.len();
    let rest = &bytes[from..];
    let mid_at = find(rest, mid.as_bytes())?;
    let after = &rest[mid_at + mid.len()..];
    let end_at = find(after, end.as_bytes())?;
    let before = decode_block(&rest[..mid_at])?;
    let after = decode_block(&after[..end_at])?;
    // An empty dump is a shell that could not read its environment.
    (!before.is_empty() && !after.is_empty()).then(|| PreludeEnv::diff(before, after))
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
    /// The prelude threw (or the shell exited) before the second dump.
    Stopped(Option<i32>),
    /// The daemon is stopping (`end_all`): not started, or ended mid-run.
    DaemonStopping,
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

/// Run `prelude` in `shell` from `cwd` and read what it changed. Blocking,
/// up to [`BUDGET`] (plus a short grace for the shell to exit).
#[cfg(windows)]
fn capture_blocking(
    shell: &str,
    prelude: &Path,
    cwd: &Path,
    conda: Option<&Path>,
    budget: Duration,
) -> Result<PreludeEnv, Failure> {
    use std::os::windows::process::CommandExt;
    let nonce = chimaera_core::generate_token();
    let mut cmd = std::process::Command::new(shell);
    cmd.args([
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        // This process only: the default policy on client Windows refuses
        // every script file. A policy pinned by Group Policy still wins.
        "-ExecutionPolicy",
        "Bypass",
        "-EncodedCommand",
    ])
    .arg(encoded(&script(conda.is_some(), &nonce)))
    .current_dir(cwd)
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::null())
    // Suspended until it is in its job (`win_start`), so nothing the
    // prelude starts runs outside it.
    .creation_flags(chimaera_core::proc::TREE_CREATION_FLAGS | crate::win_start::CREATE_SUSPENDED);
    // The daemon's launcher markers and any prelude pair it inherited are
    // no more the prelude's than a session's (`api::spawn_env_remove`).
    for name in crate::api::spawn_env_remove(&[]) {
        cmd.env_remove(name);
    }
    cmd.env(RUN_VAR, prelude);
    match conda {
        Some(conda) => cmd.env(CONDA_VAR, conda),
        None => cmd.env_remove(CONDA_VAR),
    };
    if STOPPING.load(Ordering::Acquire) {
        return Err(Failure::DaemonStopping);
    }
    let mut child = cmd.spawn().map_err(|e| Failure::Start(e.kind()))?;
    // Without the job, ending the shell at the deadline would leave a
    // process the prelude started holding stdout open, and the reader
    // thread blocked on it for good; without kill-on-close, a daemon killed
    // mid-capture would leave a hung prelude running for good. Either way
    // the prelude is not run at all.
    let tree = match chimaera_core::proc::ProcessTree::adopt(child.id())
        .and_then(|tree| tree.end_with_owner().map(|()| tree))
        .and_then(|tree| crate::win_start::resume(child.id()).map(|()| tree))
    {
        Ok(tree) => Arc::new(tree),
        Err(err) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Failure::Uncontained(err.kind()));
        }
    };
    let _live = LiveTree::enter(Arc::clone(&tree));
    let Some(stdout) = child.stdout.take() else {
        tree.kill();
        let _ = child.kill();
        let _ = child.wait();
        return Err(Failure::Stopped(None));
    };
    let end_line = format!("\n{}\n", markers(&nonce)[2]).into_bytes();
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
        parse(&bytes, &nonce).ok_or_else(|| {
            // The shell has stopped (end of file) or is about to: its code
            // says how, never what it printed.
            let code = wait_briefly(&mut child).and_then(|s| s.code());
            Failure::Stopped(code)
        })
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
        // `end_all` ended it: the shell's exit code would blame the prelude.
        Err(_) if STOPPING.load(Ordering::Acquire) => Err(Failure::DaemonStopping),
        found => found,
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

type Key = [u8; 32];

/// What a capture depends on, as a digest (the text may carry secrets).
fn key(shell: &str, cwd: &Path, text: &str) -> Key {
    let mut hash = sha2::Sha256::new();
    for part in [
        shell.as_bytes(),
        cwd.as_os_str().as_encoded_bytes(),
        text.as_bytes(),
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

struct Kept {
    at: Instant,
    outcome: Outcome,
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
    kept: Mutex<HashMap<Key, Kept>>,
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
    /// A probe's prelude file → what it applied, None when it did not
    /// (`agent_probe::ProbePrelude` holds the entry for its own life), for
    /// command builders that get only the file's path and can't await, and
    /// so a failed probe capture is not run again under another key.
    applied: Mutex<HashMap<PathBuf, Option<Arc<PreludeEnv>>>>,
    /// Tests: how many spawns joined a run under way.
    #[cfg(test)]
    joined: std::sync::atomic::AtomicUsize,
}

impl Default for Captures {
    fn default() -> Self {
        Captures {
            kept: Mutex::default(),
            running: Mutex::default(),
            at_once: Arc::new(tokio::sync::Semaphore::new(AT_ONCE)),
            generation: AtomicU64::new(0),
            runs: AtomicU64::new(0),
            applied: Mutex::default(),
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
        let kept = crate::lock(&self.kept);
        let kept = kept.get(key)?;
        (now.saturating_duration_since(kept.at) < kept.outcome.keep()).then(|| kept.outcome.env())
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
        kept.retain(|_, k| k.at.elapsed() < k.outcome.keep());
        while kept.len() >= KEPT_MAX && !kept.contains_key(&key) {
            let Some(oldest) = kept.iter().min_by_key(|(_, k)| k.at).map(|(k, _)| *k) else {
                break;
            };
            kept.remove(&oldest);
        }
        kept.insert(
            key,
            Kept {
                at: Instant::now(),
                outcome,
            },
        );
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
#[cfg(windows)]
pub(crate) async fn captured(prelude: &Path, cwd: &Path) -> Option<Arc<PreludeEnv>> {
    let path = prelude.to_path_buf();
    let (shell, text) =
        tokio::task::spawn_blocking(move || Some((powershell()?, read_capped(&path)?)))
            .await
            .ok()
            .flatten()?;
    let key = key(&shell, cwd, &text);
    let dir = prelude.parent()?.to_path_buf();
    let cwd = cwd.to_path_buf();
    CAPTURES
        .get(key, move || {
            // A copy of its own: the caller's file goes when the caller is
            // done with it, which may be before this run ends (a caller that
            // went away, or one that joined another caller's run).
            let copy = dir.join(format!("capture-{}.ps1", chimaera_core::generate_token()));
            std::fs::write(&copy, &text).map_err(|e| Failure::Write(e.kind()))?;
            let conda = find_conda(
                std::env::var_os("CONDA_EXE"),
                std::env::var_os("PATH").as_deref(),
                &conda_roots(),
            );
            let found = capture_blocking(&shell, &copy, &cwd, conda.as_deref(), BUDGET);
            super::remove_prelude_path(&copy);
            found
        })
        .await
}

/// The user asked to look again (Extensions' re-check): the next spawn runs
/// the prelude afresh — it may compute values.
pub(crate) fn forget() {
    CAPTURES.forget();
}

/// What a probe's prelude file applied: `env` None when it did not.
pub(crate) fn register(path: &Path, env: Option<Arc<PreludeEnv>>) {
    crate::lock(&CAPTURES.applied).insert(path.to_path_buf(), env);
}

pub(crate) fn unregister(path: &Path) {
    crate::lock(&CAPTURES.applied).remove(path);
}

/// What was registered for `path`: None when nothing was (not a probe's
/// file, or not run yet), Some(None) when its prelude did not apply.
pub(crate) fn applied_entry(path: &Path) -> Option<Option<Arc<PreludeEnv>>> {
    crate::lock(&CAPTURES.applied).get(path).cloned()
}

pub(crate) fn applied(path: &Path) -> Option<Arc<PreludeEnv>> {
    applied_entry(path).flatten()
}

/// Tests: how many applied entries are for files under `dir`.
#[cfg(all(test, windows))]
pub(crate) fn applied_under(dir: &Path) -> usize {
    crate::lock(&CAPTURES.applied)
        .keys()
        .filter(|p| p.starts_with(dir))
        .count()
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
        let [start, mid, end] = markers(nonce);
        let out = format!(
            "chatter {end}\nWrite-Host noise\n\n{start}\n{}\n{mid}\n{}\n{end}\n",
            dump(&[("A", "1"), ("Path", r"C:\w"), ("=C:", r"C:\x")]),
            dump(&[("A", "2"), ("Path", r"C:\p;C:\w"), ("V", "x=y\nz")]),
        );
        let env = parse(out.as_bytes(), nonce).expect("parsed");
        assert_eq!(env.vars, pairs(&[("A", "2"), ("V", "x=y\nz")]));
        assert_eq!(env.path.as_deref(), Some(r"C:\p;C:\w"));
        // No end marker: a prelude that threw.
        let cut = format!("\n{start}\n{}\n{mid}\n", dump(&[("A", "1")]));
        assert!(parse(cut.as_bytes(), nonce).is_none());
        // Another run's markers are not this one's.
        assert!(parse(out.as_bytes(), "n2").is_none());
        // Not base64: a shell that printed something else between them.
        let junk = format!("\n{start}\nnot base64!\n{mid}\nx\n{end}\n");
        assert!(parse(junk.as_bytes(), nonce).is_none());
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
    fn the_script_carries_no_path_and_offers_conda_only_when_found() {
        let without = script(false, "n");
        // Paths arrive in the environment, so none needs quoting.
        assert!(without.contains(&format!("$__chimaera_file = $env:{RUN_VAR}")));
        assert!(without.contains("$null = . $__chimaera_file"));
        assert!(!without.contains("function global:conda"));
        let with = script(true, "n");
        assert!(with.contains("& $global:__chimaera_conda shell.powershell hook"));
        // The hand-over variables leave before the first dump, and the
        // function stands ready before it, so neither is mistaken for
        // something the prelude set.
        let before = with.find("$__chimaera_before = ").unwrap();
        assert!(with.find("Remove-Item -Path Env:").unwrap() < before);
        assert!(with.find("function global:conda").unwrap() < before);
        // UTF-16LE, as -EncodedCommand reads it.
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(encoded("é"))
            .unwrap();
        assert_eq!(decoded, vec![0xE9, 0x00]);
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
            crate::lock(&captures.kept).insert(key, Kept { at, outcome });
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
        assert!(matches!(kept[&[7; 32]].outcome, Outcome::TimedOut));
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
        let base = key("pwsh.exe", cwd, "$env:A = 1");
        assert_eq!(base, key("pwsh.exe", cwd, "$env:A = 1"));
        assert_ne!(base, key("powershell.exe", cwd, "$env:A = 1"));
        assert_ne!(base, key("pwsh.exe", Path::new(r"C:\v"), "$env:A = 1"));
        assert_ne!(base, key("pwsh.exe", cwd, "$env:A = 2"));
    }

    /// The conda a prelude's `conda activate` reaches: `CONDA_EXE`, then
    /// PATH (a `condabin` launcher hands over to its install's `conda.exe`),
    /// then the install folders.
    #[cfg(windows)]
    #[test]
    fn conda_is_found_where_installers_put_it() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-find-conda-{}",
            std::process::id()
        ));
        let install = dir.join("miniconda3");
        std::fs::create_dir_all(install.join("Scripts")).unwrap();
        std::fs::create_dir_all(install.join("condabin")).unwrap();
        std::fs::create_dir_all(dir.join("bare")).unwrap();
        let exe = install.join("Scripts").join("conda.exe");
        std::fs::write(&exe, b"").unwrap();
        std::fs::write(install.join("condabin").join("conda.bat"), b"").unwrap();
        let bare = dir.join("bare").join("conda.bat");
        std::fs::write(&bare, b"").unwrap();
        let none = OsString::from(dir.join("empty"));

        assert_eq!(
            find_conda(Some(exe.clone().into()), None, &[]),
            Some(exe.clone())
        );
        let condabin = OsString::from(install.join("condabin"));
        assert_eq!(find_conda(None, Some(&condabin), &[]), Some(exe.clone()));
        let only_bat = OsString::from(dir.join("bare"));
        assert_eq!(find_conda(None, Some(&only_bat), &[]), Some(bare));
        assert_eq!(
            find_conda(None, Some(&none), std::slice::from_ref(&dir)),
            Some(exe)
        );
        assert_eq!(
            find_conda(Some("C:/missing/conda.exe".into()), Some(&none), &[]),
            None
        );
    }

    #[cfg(windows)]
    fn inbox_powershell() -> String {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        format!(r"{root}\System32\WindowsPowerShell\v1.0\powershell.exe")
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
        let env =
            capture_blocking(&inbox_powershell(), &prelude, &dir, None, BUDGET).expect("captured");
        assert_eq!(env.vars, pairs(&[("PRELUDE_TEST", "grüß")]));
        assert!(env
            .path
            .as_deref()
            .is_some_and(|p| p.starts_with(r"C:\prelude-bin;")));
    }

    /// A prelude that throws, prints without end, or never ends applies
    /// nothing, within the budget's bound; `exit` ends it where it stands.
    #[cfg(windows)]
    #[test]
    fn a_prelude_that_fails_or_hangs_is_no_capture() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-prelude-fails-{}",
            std::process::id()
        ));
        let shell = inbox_powershell();
        let prelude = prelude_file(&dir, "$env:A = 1\nthrow 'boom'\n");
        let failed = capture_blocking(&shell, &prelude, &dir, None, BUDGET);
        assert!(matches!(failed, Err(Failure::Stopped(_))), "{failed:?}");
        let prelude = prelude_file(&dir, "$env:A = 1\nexit 3\n$env:B = 2\n");
        let ended = capture_blocking(&shell, &prelude, &dir, None, BUDGET).expect("captured");
        assert_eq!(ended.vars, pairs(&[("A", "1")]));
        let prelude = prelude_file(&dir, "while ($true) { Start-Sleep -Milliseconds 100 }\n");
        let started = Instant::now();
        let hung = capture_blocking(&shell, &prelude, &dir, None, Duration::from_secs(3));
        assert!(matches!(hung, Err(Failure::Timeout)), "{hung:?}");
        assert!(started.elapsed() < Duration::from_secs(8));
        let prelude = prelude_file(
            &dir,
            "while ($true) { [Console]::Out.Write('x' * 65536) }\n",
        );
        let loud = capture_blocking(&shell, &prelude, &dir, None, BUDGET);
        assert!(matches!(loud, Err(Failure::TooLarge)), "{loud:?}");
    }

    /// `conda activate` through the hook a fake conda prints: the activation
    /// is the prelude's, so its variables and PATH come back.
    #[cfg(windows)]
    #[test]
    fn conda_activate_goes_through_the_powershell_hook() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-prelude-conda-{QUOTES}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        // What `conda shell.powershell hook` prints, in miniature: a
        // function behind the `conda` alias that activates by setting the
        // environment. Anything else asked of it is an error.
        let fake = dir.join("conda.bat");
        std::fs::write(
            &fake,
            "@echo off\r\n\
             if not \"%1 %2\"==\"shell.powershell hook\" exit /b 9\r\n\
             echo function global:Invoke-FakeConda { if ($args[0] -eq 'activate') { $env:CONDA_DEFAULT_ENV = $args[1]; $env:Path = 'C:\\fake-conda\\envs\\' + $args[1] + ';' + $env:Path } }\r\n\
             echo Set-Alias -Name conda -Value Invoke-FakeConda -Scope Global\r\n",
        )
        .unwrap();
        let conda = find_conda(None, Some(dir.as_os_str()), &[]).expect("the fake conda");
        let prelude = prelude_file(&dir, "conda activate demo\nconda activate demo2\n");
        let env = capture_blocking(&inbox_powershell(), &prelude, &dir, Some(&conda), BUDGET)
            .expect("captured");
        assert_eq!(env.vars, pairs(&[("CONDA_DEFAULT_ENV", "demo2")]));
        let path = env.path.expect("conda's PATH");
        assert!(
            path.starts_with(r"C:\fake-conda\envs\demo2;C:\fake-conda\envs\demo;"),
            "{path}"
        );
    }
}
