//! Shared types and helpers for the chimaera daemon and CLI.
#![cfg_attr(
    test,
    allow(
        clippy::disallowed_methods,
        reason = "unit tests spawn under the test runner's console and may use std's canonicalize and home; production code is linted in the non-test build"
    )
)]

pub mod cluster;
pub mod paths;
pub mod proc;
pub mod shellint;
pub mod slurm;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
#[cfg(windows)]
pub mod win;

use std::io::ErrorKind;
use std::io::Write;
#[cfg(all(unix, test))]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The pane bridge (`pane_bridge.js`): the one script that lets the workbench
/// point at text in a page a pane shows. The app injects it into a native
/// pane view's own content world; the daemon appends it to a framed HTML
/// preview. One copy here, so the two transports can't drift.
pub const PANE_BRIDGE_JS: &str = include_str!("pane_bridge.js");

/// The page-world recorder (`pane_agent.js`) for a pane view an agent
/// drives: console output, uncaught errors, failed or slow requests and the
/// number in flight, handed to the pane bridge's rings. The app injects it
/// into the page's own world (agent views, and a shared pane on
/// `instrument`); never served to a framed preview.
pub const PANE_AGENT_JS: &str = include_str!("pane_agent.js");

/// The page API (`page_api.js`): `window.chimaera` for an HTML page a pane
/// or an embed card shows — the app's theme as `--ch-*` variables, and
/// `send` / `draft` for the agent, which the host honours only after the
/// person's own input. The page's convenience, never a boundary. The daemon
/// appends it to the ticket's own page (`?bridge=1`, after the bridge, for
/// a framed page; `?api=1` alone for a native view).
pub const PAGE_API_JS: &str = include_str!("page_api.js");

/// `chimaera-web.css`: the app's look for a page's own controls (buttons,
/// inputs, toolbars, tables, cards) in the `--ch-*` variables the page API
/// sets. A page links it as `chimaera:web.css`, which the daemon serves.
pub const WEB_CSS: &str = include_str!("chimaera_web.css");

/// Version of the chimaera workspace.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Whether this binary is a DEV build (built from a checkout) rather than a
/// stamped release. Rides the release convention: every `Cargo.toml` in the
/// repo holds the literal `0.0.1` sentinel, and the release workflow seds it
/// to the real version at build time — so `0.0.1` at runtime means "never
/// release-stamped". Gates developer-only capability (the isolated dev
/// connect) out of production builds.
pub fn is_dev_build() -> bool {
    version_is_dev(VERSION)
}

/// The pure predicate behind [`is_dev_build`] — `VERSION` is fixed at compile
/// time (always the sentinel under `cargo test`), so the release case is only
/// testable through this.
pub fn version_is_dev(version: &str) -> bool {
    version == "0.0.1"
}

/// The project's repository URL (from `Cargo.toml`), e.g.
/// `https://github.com/<owner>/<repo>`. Used to locate the GitHub release a
/// build came from when auto-fetching the matching daemon for a remote host.
pub const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");

/// Build identity of this binary: `<git-short-hash>[-dirty].<build-unix-secs>`
/// (e.g. `ff52221-dirty.1783438290`), embedded by build.rs. Builds outside a
/// git checkout embed `unknown.<secs>`.
pub const BUILD_ID: &str = env!("CHIMAERA_BUILD_ID");

/// The source-identity part of a build id — everything before the build
/// timestamp (`ff52221-dirty.1783438290` → `ff52221-dirty`).
pub fn build_ref(id: &str) -> &str {
    id.rsplit_once('.').map_or(id, |(r, _)| r)
}

/// Whether two build ids denote the same source. Timestamps are deliberately
/// ignored: the same commit is cross-compiled for clusters (`just dist`) and
/// built natively (the connecting CLI/app) at different moments, and those
/// must compare equal or every connect would "update" the daemon forever.
/// `None` (a manifest that predates build ids) never matches — missing means
/// ancient by definition — and `unknown` hashes only match bytewise-identical
/// ids, never on hash alone.
pub fn builds_match(local: &str, remote: Option<&str>) -> bool {
    let Some(remote) = remote else { return false };
    if local == remote {
        return true;
    }
    let (l, r) = (build_ref(local), build_ref(remote));
    l == r && !l.is_empty() && !l.starts_with("unknown")
}

/// Optional isolated root for ALL per-user chimaera state. When `CHIMAERA_HOME`
/// is set, the daemon's data/config/runtime dirs live under it instead of the
/// shared `~/.chimaera` — so parallel daemons (git worktrees, CI, a second dev
/// instance) never clobber each other's manifest. Only the daemon's own
/// bookkeeping moves; spawned shells and agents keep the real `$HOME`
/// (dotfiles, `~/.claude` auth). Empty means unset.
///
/// Dev is dev, on both ends: a dev build ([`is_dev_build`]) with no explicit
/// `CHIMAERA_HOME` defaults to `~/.chimaera-dev` — the same home `connect`
/// gives a dev daemon on a remote host — so a bare `cargo run -- serve` (or
/// a dev app launched outside the isolated-rig script) can never adopt,
/// update, or clobber the real `~/.chimaera` daemon's state. Release builds
/// are unaffected.
fn state_home() -> Option<PathBuf> {
    match std::env::var_os("CHIMAERA_HOME") {
        Some(v) if !v.is_empty() => Some(PathBuf::from(v)),
        _ if is_dev_build() => paths::home_dir().map(|h| h.join(".chimaera-dev")),
        _ => None,
    }
}

/// A directory override from the environment: a cluster workspace job points
/// its daemon's data dir at the workspace's folder on the shared filesystem
/// and its runtime dir at node-local scratch, while config and caches stay
/// where [`state_home`] puts them (shared by every job on the cluster).
/// Empty or relative means unset.
fn env_dir(name: &str) -> Option<PathBuf> {
    let v = std::env::var_os(name)?;
    let p = PathBuf::from(v);
    p.is_absolute().then_some(p)
}

/// Resolve the data dir given an optional isolated [`state_home`] (pure; the
/// public [`data_dir`] wraps this and creates the directory).
fn data_dir_in(home: Option<&Path>) -> PathBuf {
    match home {
        Some(home) => home.join("data"),
        None => paths::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".chimaera"),
    }
}

/// Managed executables belong to the user on this host, not to a cluster
/// workspace. Keep explicit/dev homes isolated, but ignore CHIMAERA_DATA_DIR.
pub fn managed_agents_dir() -> PathBuf {
    data_dir_in(state_home().as_deref()).join("agents")
}

/// Where daemons keep a build-named copy of their own executable for the
/// commands they write into agents' settings (`~/.chimaera/builds`; under
/// `$CHIMAERA_HOME/data` when isolated). Host-wide like
/// [`managed_agents_dir`]: every daemon on a home, cluster workspace jobs
/// included, shares it, and so it ignores `CHIMAERA_DATA_DIR`. Not created
/// here.
pub fn builds_dir() -> PathBuf {
    data_dir_in(state_home().as_deref()).join("builds")
}

/// Per-user data directory (`~/.chimaera`, or `$CHIMAERA_HOME/data` when
/// isolated), created on demand.
pub fn data_dir() -> PathBuf {
    let dir = match env_dir(cluster::ENV_DATA_DIR) {
        Some(dir) => dir,
        None => data_dir_in(state_home().as_deref()),
    };
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::warn!("failed to create data dir {}: {e}", dir.display());
    }
    dir
}

/// Per-user config directory (`$XDG_CONFIG_HOME/chimaera`, else
/// `~/.config/chimaera`; `$CHIMAERA_HOME/config` when isolated), created on
/// demand. Holds user-editable files (settings.json) as opposed to
/// daemon-owned state in [`data_dir`].
pub fn config_dir() -> PathBuf {
    let dir = match state_home() {
        Some(home) => home.join("config"),
        None => {
            let base = match std::env::var_os("XDG_CONFIG_HOME") {
                Some(base) if !base.is_empty() => PathBuf::from(base),
                _ => paths::home_dir()
                    .unwrap_or_else(|| PathBuf::from("."))
                    .join(".config"),
            };
            base.join("chimaera")
        }
    };
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::warn!("failed to create config dir {}: {e}", dir.display());
    }
    dir
}

/// Per-user cache directory (`$XDG_CACHE_HOME/chimaera`, else
/// `~/.cache/chimaera`; `$CHIMAERA_HOME/cache` when isolated), not created
/// here. For bulky outputs that can be made again (plugins' output folders):
/// it survives restarts and is never night-scrubbed, unlike [`runtime_dir`].
pub fn cache_dir() -> PathBuf {
    match state_home() {
        Some(home) => home.join("cache"),
        None => {
            let base = match std::env::var_os("XDG_CACHE_HOME") {
                Some(base) if !base.is_empty() => PathBuf::from(base),
                _ => paths::home_dir()
                    .unwrap_or_else(|| PathBuf::from("."))
                    .join(".cache"),
            };
            base.join("chimaera")
        }
    }
}

/// Per-user runtime directory: `$XDG_RUNTIME_DIR/chimaera` if set, else
/// `/tmp/chimaera-$UID` (`$CHIMAERA_HOME/run` when isolated; on Windows
/// `%LOCALAPPDATA%\chimaera\run` — already per-user, no /tmp analogue, and
/// no OS scrub: the daemon clears its stale agent files there at start).
/// Created with mode 0700 on demand where the platform has modes.
pub fn runtime_dir() -> PathBuf {
    let dir = match (env_dir(cluster::ENV_RUNTIME_DIR), state_home()) {
        (Some(dir), _) => dir,
        (None, Some(home)) => home.join("run"),
        (None, None) => default_runtime_dir(),
    };
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    if let Err(e) = builder.create(&dir) {
        tracing::warn!("failed to create runtime dir {}: {e}", dir.display());
    }
    dir
}

/// Create `path` as a directory only this user can enter, or prove an existing
/// one already is. For directories under a shared `/tmp` whose name another
/// user can predict: a pre-created directory (or a symlink planted at the
/// name) would let them read what we put there, or swap scripts we run. The
/// final component is made with mode 0700; parents are created normally.
/// An existing entry must be a real directory (not a symlink), owned by the
/// effective uid, with no group/other bits — otherwise `PermissionDenied`.
/// Never chmods or removes an entry it finds: it may not be ours.
pub fn ensure_private_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;

        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        match std::fs::DirBuilder::new().mode(0o700).create(path) {
            Ok(()) => {}
            // Ours or a racing creator's: either way it is checked below.
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let meta = std::fs::symlink_metadata(path)?;
        let why = if meta.file_type().is_symlink() {
            Some("it is a symlink".to_string())
        } else if !meta.is_dir() {
            Some("it is not a directory".to_string())
        } else if meta.uid() != nix::unistd::Uid::effective().as_raw() {
            Some(format!("it is owned by uid {}", meta.uid()))
        } else if meta.mode() & 0o077 != 0 {
            Some(format!("its mode is {:o}", meta.mode() & 0o777))
        } else {
            None
        };
        match why {
            None => Ok(()),
            Some(why) => Err(std::io::Error::new(
                ErrorKind::PermissionDenied,
                format!("{} is not a private directory: {why}", path.display()),
            )),
        }
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(path)
    }
}

#[cfg(unix)]
fn default_runtime_dir() -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(base) if !base.is_empty() => PathBuf::from(base).join("chimaera"),
        _ => PathBuf::from(format!(
            "/tmp/chimaera-{}",
            nix::unistd::Uid::current().as_raw()
        )),
    }
}

#[cfg(windows)]
fn default_runtime_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("chimaera")
        .join("run")
}

/// The user's real login shell.
///
/// `$SHELL` is authoritative when a terminal set it, but a daemon launched
/// from Finder/Dock/launchd (the packaged app, not a terminal) frequently has
/// no `$SHELL` at all — or a bare `/bin/sh` from a minimal launchd
/// environment — and `/bin/sh` never sources the user's zsh/bash rc where
/// PATH additions like `~/.local/bin` (where `claude.ai/install.sh` lands)
/// live. So an unusable `$SHELL` falls back to the passwd database: the shell
/// the OS itself starts for this user (exactly what Terminal.app reads),
/// then `/bin/sh` as a last resort.
#[cfg(unix)]
pub fn login_shell() -> String {
    let passwd_shell = nix::unistd::User::from_uid(nix::unistd::Uid::current())
        .ok()
        .flatten()
        .map(|u| u.shell.to_string_lossy().into_owned());
    resolve_login_shell(std::env::var("SHELL").ok(), passwd_shell, |p| {
        Path::new(p).is_file()
    })
}

/// The user's interactive shell on Windows: PowerShell 7 (`pwsh.exe`) when it
/// is on `PATH`, else Windows PowerShell (by its System32 path, never one a
/// PATH folder holds), else `%COMSPEC%` (cmd.exe).
#[cfg(windows)]
pub fn login_shell() -> String {
    if let Some(pwsh) = paths::find_on_path("pwsh.exe", None) {
        return pwsh.to_string_lossy().into_owned();
    }
    let ps = win::windows_powershell();
    if ps.is_file() {
        return ps.to_string_lossy().into_owned();
    }
    std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_string())
}

/// Pure core of [`login_shell`] (env + passwd threaded in for testability).
/// `$SHELL` wins when it names an existing shell that isn't the launchd-
/// minimal `/bin/sh`; otherwise the passwd shell; otherwise `/bin/sh`.
#[cfg(unix)]
fn resolve_login_shell(
    shell_env: Option<String>,
    passwd_shell: Option<String>,
    is_file: impl Fn(&str) -> bool,
) -> String {
    if let Some(shell) = shell_env {
        // A launchd-minimal `SHELL=/bin/sh` is not a real user choice — prefer
        // the passwd entry, which names the actual interactive shell.
        if !shell.is_empty() && shell != "/bin/sh" && is_file(&shell) {
            return shell;
        }
    }
    passwd_shell
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/bin/sh".to_string())
}

/// CREATE_NO_WINDOW for child-process spawns: a windowless GUI parent
/// otherwise flashes a console per spawned console-subsystem child (ssh.exe,
/// git.exe, curl.exe). One shared constant so the spawn-flag discipline
/// can't drift between crates; `proc::command` sets it on every spawn.
#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Generate an auth token: 32 random bytes as lowercase hex (64 chars).
pub fn generate_token() -> String {
    use rand::Rng;
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether a presented secret equals the expected one, in time that depends
/// only on the lengths: an early exit at the first differing byte would let
/// a caller find a token a prefix at a time. Every token check goes through
/// this one (the daemon's bearer, job-host's, the terminal bridge, the app's
/// askpass relay).
pub fn tokens_equal(given: &[u8], want: &[u8]) -> bool {
    given.len() == want.len()
        && given
            .iter()
            .zip(want)
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

/// Atomically replace a small token-bearing JSON file without ever exposing
/// its contents through a default-mode temporary file. This daemon runs on
/// shared login nodes, where the usual `write` then `chmod(0600)` sequence has
/// a real read window between the two syscalls. A random `create_new` sibling
/// also keeps concurrent writers from truncating each other's temporary file.
pub fn atomic_write_private(path: &Path, contents: &[u8]) -> anyhow::Result<()> {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy())
        .unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.{}.tmp", &generate_token()[..16]));

    let result = (|| -> anyhow::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options.open(&tmp)?;
        file.write_all(contents)?;
        file.flush()?;
        drop(file);
        std::fs::rename(&tmp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// On-disk record of a running chimaera daemon.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub hostname: String,
    pub port: u16,
    pub token: String,
    pub pid: u32,
    pub version: String,
    pub started_at: u64,
    /// Build id of the daemon binary ([`BUILD_ID`] at `serve` time). `None`
    /// on manifests written by builds that predate build ids — which is
    /// itself the signal: missing = ancient = outdated.
    #[serde(default)]
    pub build: Option<String>,
    /// The Slurm job this daemon runs inside (`SLURM_JOB_ID` at `serve`
    /// time) — a cluster workspace's lease: the next job of the same
    /// workspace waits while this one is still in the queue. Flat like every
    /// other field (the probe's `sed` reads this file).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slurm_job_id: Option<String>,
    /// This daemon protects managed agent packages with shared usage locks.
    /// Cleanup must defer while an older daemon could still use those files.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub runtime_leases: bool,
}

impl Manifest {
    /// Path of the manifest file: `data_dir()/manifest.json`.
    pub fn path() -> PathBuf {
        data_dir().join("manifest.json")
    }

    /// Load the manifest if it exists. `Ok(None)` when the file is absent.
    pub fn load() -> anyhow::Result<Option<Manifest>> {
        Self::load_at(&Self::path())
    }

    /// [`Manifest::load`] against an explicit path (pure of [`data_dir`], so
    /// tests need no HOME mutation).
    pub fn load_at(path: &Path) -> anyhow::Result<Option<Manifest>> {
        let contents = match std::fs::read_to_string(path) {
            Ok(c) => c,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        Ok(Some(serde_json::from_str(&contents)?))
    }

    /// Atomically write the manifest (tmp file + rename), mode 0600.
    pub fn write(&self) -> anyhow::Result<()> {
        let path = Self::path();
        atomic_write_private(&path, &serde_json::to_vec_pretty(self)?)
    }

    /// Remove the manifest file. Ok if it does not exist.
    pub fn remove() -> anyhow::Result<()> {
        match std::fs::remove_file(Self::path()) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    /// Remove the manifest only while it is still `self` — the record this
    /// daemon wrote (same node, pid, and start time). On a home shared across
    /// nodes (an HPC cluster's login nodes) another node's daemon may have
    /// replaced the file since; removing that one would make every client read
    /// "not running" while it serves. Returns whether the file was removed.
    /// Best-effort, not a lock: a replacement landing between the read and the
    /// unlink still loses, the same window the startup guard accepts. A file
    /// that doesn't parse is not the record this daemon wrote atomically, so
    /// it is left alone — never a failed shutdown.
    pub fn remove_if_owned(&self) -> anyhow::Result<bool> {
        match Self::load() {
            Ok(Some(current))
                if current.pid == self.pid
                    && current.started_at == self.started_at
                    && same_node(&current.hostname, &self.hostname) =>
            {
                Self::remove()?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Whether this manifest was written on the machine reading it. A home
    /// shared across nodes (HPC login nodes behind one round-robin name) shows
    /// every node the same file, but its pid and loopback port mean something
    /// only on the node that wrote it — anywhere else `kill -0` answers for an
    /// unrelated process table. Unknown (the node name can't be read) counts
    /// as here, the pre-multi-node behavior.
    pub fn written_here(&self) -> bool {
        this_node().is_none_or(|node| same_node(&node, &self.hostname))
    }

    /// Whether the recorded pid is a live process of ours. Unix: a signal-0
    /// probe, where EPERM (a recycled pid now owned by another user) reads
    /// as dead — on a shared login node a stale manifest must not look like
    /// a running daemon. Windows: [`proc::pid_alive`]. Meaningless for a
    /// manifest another node wrote — check [`Manifest::written_here`] first.
    pub fn is_alive(&self) -> bool {
        #[cfg(unix)]
        {
            i32::try_from(self.pid).is_ok_and(|pid| {
                nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok()
            })
        }
        #[cfg(not(unix))]
        {
            proc::pid_alive(self.pid)
        }
    }

    /// Windows: whether the recorded pid is still the daemon this manifest
    /// records: alive, and created within [`Manifest::start_window`].
    /// Windows recycles pids quickly, so a live pid alone proves nothing.
    #[cfg(windows)]
    pub fn is_this_daemon(&self) -> bool {
        self.is_alive()
            && proc::pid_started_at(self.pid)
                .is_some_and(|secs| self.start_window().contains(&secs))
    }

    /// Windows: end the recorded daemon (`TerminateProcess`), only while
    /// its pid still names it ([`proc::kill_pid_started_within`]). Returns
    /// whether the request was delivered.
    #[cfg(windows)]
    pub fn end_this_daemon(&self) -> bool {
        proc::kill_pid_started_within(self.pid, self.start_window())
    }

    /// Windows: the creation times (Unix seconds) a process may have and
    /// still be the daemon this manifest records. Its startup (handoff,
    /// listener) runs before `started_at` is read, which is truncated to
    /// whole seconds; a pid recycled after the daemon died names a process
    /// created after `started_at`, outside this window.
    #[cfg(windows)]
    pub fn start_window(&self) -> std::ops::RangeInclusive<u64> {
        /// How long before writing its manifest a daemon may have started.
        const STARTUP_SECS: u64 = 600;
        /// Clock slack for a start time read after the process began.
        const CLOCK_SLACK_SECS: u64 = 2;
        self.started_at.saturating_sub(STARTUP_SECS)..=self.started_at + CLOCK_SLACK_SECS
    }
}

/// This machine's node name — `gethostname(2)`, the value `uname -n` prints
/// and the daemon records as [`Manifest::hostname`]. `None` if unreadable.
pub fn this_node() -> Option<String> {
    let name = hostname::get().ok()?.to_string_lossy().trim().to_string();
    (!name.is_empty()).then_some(name)
}

/// Whether two node names denote the same node. Host names are
/// case-insensitive; nothing else is normalized — a short name and an FQDN
/// can't be proven to be one machine without asking a resolver, and the two
/// values compared here (a manifest's recorded name, a node's `uname -n`) come
/// from the same syscall, so an honest mismatch is a different node or a
/// renamed one.
pub fn same_node(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

/// Carryover from a daemon to its successor: the successor rebinds the same
/// port with the same token, so existing ssh forwards stay valid and every
/// attached client heals with a plain WebSocket reconnect — no re-home, no
/// re-auth. Written by the daemon itself — at listen time, refreshed every
/// [`HANDOFF_REFRESH_SECS`] while it serves, and once more at its graceful
/// stop — and consumed exactly once by the next `serve`. Writing it before
/// any stop is what makes a crash restart (kill -9, OOM, panic) keep its
/// credentials like a planned one. The trade-off: a crash no longer rotates
/// the token — only a daemon dead for longer than the freshness window leaves
/// a stale record whose successor mints a fresh one. At rest nothing new is
/// exposed: the manifest beside this file holds the same token at 0600.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Handoff {
    pub port: u16,
    pub token: String,
    /// Unix seconds at write time; stale files are ignored (a handoff is only
    /// meaningful for the restart it was written for).
    pub written_at: u64,
}

/// A handoff older than this is orphaned (the restart never happened or
/// already consumed a fallback path) and must not resurrect its token.
pub const HANDOFF_MAX_AGE_SECS: u64 = 120;

/// How often a serving daemon rewrites its handoff. Well inside
/// [`HANDOFF_MAX_AGE_SECS`], so a crash restart within
/// `HANDOFF_MAX_AGE_SECS - HANDOFF_REFRESH_SECS` of the crash always finds a
/// fresh record. One tiny atomic rewrite per period: cheap even on NFS.
pub const HANDOFF_REFRESH_SECS: u64 = 30;

const _: () = assert!(HANDOFF_REFRESH_SECS * 2 <= HANDOFF_MAX_AGE_SECS);

impl Handoff {
    /// Path of the handoff file: `data_dir()/handoff.json`.
    pub fn path() -> PathBuf {
        data_dir().join("handoff.json")
    }

    pub fn new(port: u16, token: String) -> Self {
        let written_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Handoff {
            port,
            token,
            written_at,
        }
    }

    /// Atomically write the handoff (tmp + rename), mode 0600 — it carries
    /// the bearer token.
    pub fn write(&self) -> anyhow::Result<()> {
        self.write_at(&Self::path())
    }

    /// Take the pending handoff: read it, delete the file, and return it only
    /// if fresh. Consume-once semantics — even a stale or unparsable file is
    /// removed, so a dead handoff can never linger and leak an old token into
    /// some later boot.
    pub fn consume() -> Option<Handoff> {
        Self::consume_at(&Self::path())
    }

    /// [`Handoff::write`] against an explicit path (pure of [`data_dir`], so
    /// tests need no HOME mutation — the same split as [`data_dir_in`]).
    pub fn write_at(&self, path: &Path) -> anyhow::Result<()> {
        atomic_write_private(path, &serde_json::to_vec_pretty(self)?)
    }

    /// [`Handoff::consume`] against an explicit path.
    pub fn consume_at(path: &Path) -> Option<Handoff> {
        let contents = std::fs::read_to_string(path).ok()?;
        if let Err(e) = std::fs::remove_file(path) {
            tracing::warn!("failed to remove {}: {e}", path.display());
        }
        let handoff: Handoff = serde_json::from_str(&contents).ok()?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        (now.saturating_sub(handoff.written_at) <= HANDOFF_MAX_AGE_SECS).then_some(handoff)
    }
}

/// Parse `x.y.z` (an optional leading `v` is tolerated — release tags carry
/// one) into a comparable tuple. Anything else is `None`: pre-release or
/// exotic versions never win a comparison by accident.
pub fn parse_version(v: &str) -> Option<(u64, u64, u64)> {
    let v = v.strip_prefix('v').unwrap_or(v);
    let mut parts = v.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    parts.next().is_none().then_some((major, minor, patch))
}

/// Whether `latest` denotes a strictly newer release than `current`. Dev
/// builds (the `0.0.1` workspace sentinel — never a published tag) are never
/// "outdated": a dev daemon nagging about GitHub releases is noise.
pub fn release_is_newer(current: &str, latest: &str) -> bool {
    if current == "0.0.1" {
        return false;
    }
    match (parse_version(current), parse_version(latest)) {
        (Some(cur), Some(new)) => new > cur,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The dev-build gate rides the release stamping convention: the literal
    /// `0.0.1` sentinel means never-release-stamped; anything else is a
    /// shipped version. `cargo test` always runs on the sentinel, so
    /// `is_dev_build` itself must read true here.
    #[test]
    fn dev_build_is_the_unstamped_sentinel() {
        assert!(version_is_dev("0.0.1"));
        assert!(!version_is_dev("0.15.1"));
        assert!(!version_is_dev("1.0.0"));
        assert!(is_dev_build(), "tests always run on the 0.0.1 sentinel");
    }

    /// A name in a shared /tmp is predictable: whatever already sits there
    /// must be proven ours and private, never adopted or "fixed" in place.
    #[cfg(unix)]
    #[test]
    fn private_dir_refuses_a_foreign_mode_or_symlink() {
        let root = crate::test_support::temp_path(format!(
            "chimaera-private-dir-test-{}-{}",
            std::process::id(),
            &generate_token()[..8]
        ));
        std::fs::create_dir_all(&root).unwrap();

        // Fresh (parents too): created at 0700.
        let fresh = root.join("a/b/fresh");
        ensure_private_dir(&fresh).unwrap();
        let mode = std::fs::metadata(&fresh).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        // Existing and private: accepted again.
        ensure_private_dir(&fresh).unwrap();

        // Pre-created world-writable: refused, and left as found.
        let open = root.join("open");
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
        let err = ensure_private_dir(&open).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::PermissionDenied);
        assert!(err.to_string().contains("is not a private directory"));
        let mode = std::fs::metadata(&open).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o777, "never chmods what it finds");

        // Group-readable is as bad as world-writable.
        let group = root.join("group");
        std::fs::create_dir(&group).unwrap();
        std::fs::set_permissions(&group, std::fs::Permissions::from_mode(0o750)).unwrap();
        assert_eq!(
            ensure_private_dir(&group).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );

        // A symlink to a private directory: refused (the target is theirs to move).
        let link = root.join("link");
        std::os::unix::fs::symlink(&fresh, &link).unwrap();
        assert_eq!(
            ensure_private_dir(&link).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        assert!(link.symlink_metadata().unwrap().file_type().is_symlink());

        // A plain file at the name: refused.
        let file = root.join("file");
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(
            ensure_private_dir(&file).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );

        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o700)).unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn login_shell_prefers_real_shell_then_passwd() {
        let exists = |_: &str| true;
        let missing = |_: &str| false;

        // A terminal-set $SHELL that exists wins.
        assert_eq!(
            resolve_login_shell(Some("/bin/zsh".into()), Some("/bin/bash".into()), exists),
            "/bin/zsh"
        );
        // A launchd-minimal `/bin/sh` is ignored in favour of the passwd shell
        // (the "claude vanishes when launched from Finder" fix).
        assert_eq!(
            resolve_login_shell(Some("/bin/sh".into()), Some("/bin/zsh".into()), exists),
            "/bin/zsh"
        );
        // No $SHELL at all (stripped GUI env): passwd shell.
        assert_eq!(
            resolve_login_shell(None, Some("/usr/bin/fish".into()), exists),
            "/usr/bin/fish"
        );
        // A $SHELL that doesn't point at a real file: passwd shell.
        assert_eq!(
            resolve_login_shell(Some("/nope/zsh".into()), Some("/bin/zsh".into()), missing),
            "/bin/zsh"
        );
        // Nothing usable anywhere: /bin/sh, never empty.
        assert_eq!(resolve_login_shell(None, None, exists), "/bin/sh");
        assert_eq!(
            resolve_login_shell(Some(String::new()), Some(String::new()), exists),
            "/bin/sh"
        );
    }

    #[cfg(unix)]
    #[test]
    fn login_shell_resolves_to_a_real_shell() {
        // On the host, it must name a non-empty absolute path (never a panic).
        let shell = login_shell();
        assert!(shell.starts_with('/'), "{shell}");
    }

    #[test]
    fn token_is_64_lowercase_hex_chars() {
        let token = generate_token();
        assert_eq!(token.len(), 64);
        assert!(token.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')));
        assert_ne!(generate_token(), token, "tokens should be random");
    }

    #[test]
    fn tokens_are_equal_only_whole() {
        assert!(tokens_equal(b"abc", b"abc"));
        assert!(tokens_equal(b"", b""));
        for given in [&b"abd"[..], b"ab", b"abcd", b"", b"ABC"] {
            assert!(!tokens_equal(given, b"abc"), "{given:?}");
        }
    }

    #[test]
    fn data_dir_honors_isolated_home() {
        // CHIMAERA_HOME relocates the daemon's state under its own root...
        let iso = Path::new("/tmp/example-chimaera-home");
        assert_eq!(data_dir_in(Some(iso)), iso.join("data"));
        // ...while the default still resolves to ~/.chimaera.
        assert!(data_dir_in(None).ends_with(".chimaera"));
    }

    // Relies on $HOME relocation and unix file modes.
    #[cfg(unix)]
    #[test]
    fn manifest_round_trip() {
        let tmp_home =
            crate::test_support::temp_path(format!("chimaera-core-test-{}", std::process::id()));
        std::fs::create_dir_all(&tmp_home).unwrap();
        // `tmp_home` is removed when this test ends. Put HOME back then, pass
        // or panic: a later test in this process that resolves a per-user
        // dir would make the folder again, and nothing would remove it.
        struct RestoreHome(Option<std::ffi::OsString>);
        impl Drop for RestoreHome {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(home) => std::env::set_var("HOME", home),
                    None => std::env::remove_var("HOME"),
                }
            }
        }
        let _restore = RestoreHome(std::env::var_os("HOME"));
        std::env::set_var("HOME", &tmp_home);

        assert!(Manifest::load().unwrap().is_none(), "no manifest yet");

        let manifest = Manifest {
            hostname: "testhost".to_string(),
            port: 43210,
            token: generate_token(),
            pid: std::process::id(),
            version: VERSION.to_string(),
            started_at: 1_750_000_000,
            build: Some(BUILD_ID.to_string()),
            slurm_job_id: None,
            runtime_leases: false,
        };
        manifest.write().unwrap();

        let mode = std::fs::metadata(Manifest::path())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "manifest should be chmod 0600");

        let loaded = Manifest::load().unwrap().unwrap();
        assert_eq!(loaded.hostname, manifest.hostname);
        assert_eq!(loaded.port, manifest.port);
        assert_eq!(loaded.token, manifest.token);
        assert_eq!(loaded.pid, manifest.pid);
        assert_eq!(loaded.version, manifest.version);
        assert_eq!(loaded.started_at, manifest.started_at);
        assert_eq!(loaded.build, manifest.build, "build id round-trips");
        assert!(loaded.is_alive(), "our own pid is alive");

        Manifest::remove().unwrap();
        assert!(Manifest::load().unwrap().is_none());
        Manifest::remove().unwrap(); // idempotent

        // Ownership-checked removal: another node's (or a newer local
        // daemon's) manifest that replaced ours must survive our shutdown.
        manifest.write().unwrap();
        let foreign = Manifest {
            hostname: "other-node".to_string(),
            ..manifest.clone()
        };
        assert!(!foreign.remove_if_owned().unwrap(), "another node's record");
        let newer = Manifest {
            started_at: manifest.started_at + 1,
            ..manifest.clone()
        };
        assert!(!newer.remove_if_owned().unwrap(), "a later start's record");
        assert!(Manifest::load().unwrap().is_some(), "left in place");
        assert!(manifest.remove_if_owned().unwrap(), "our own record goes");
        assert!(Manifest::load().unwrap().is_none());
        assert!(!manifest.remove_if_owned().unwrap(), "absent is not ours");
        std::fs::write(Manifest::path(), b"{not json").unwrap();
        assert!(
            !manifest.remove_if_owned().unwrap(),
            "a corrupt file is not ours, and not a failed shutdown"
        );
        Manifest::remove().unwrap();

        std::fs::remove_dir_all(&tmp_home).ok();
    }

    #[test]
    fn node_identity_is_case_insensitive_and_exact_otherwise() {
        assert!(same_node(
            "login-a.cluster.example",
            "LOGIN-A.Cluster.Example"
        ));
        assert!(same_node(" login1\n", "login1"));
        assert!(!same_node(
            "login-a.cluster.example",
            "login-b.cluster.example"
        ));
        // A short name vs an FQDN is not provably the same machine.
        assert!(!same_node("login1", "login1.cluster.edu"));
        let here = this_node().expect("the test host has a name");
        let manifest = |hostname: &str| Manifest {
            hostname: hostname.to_string(),
            port: 1,
            token: String::new(),
            pid: 1,
            version: VERSION.to_string(),
            started_at: 0,
            build: None,
            slurm_job_id: None,
            runtime_leases: false,
        };
        assert!(manifest(&here).written_here());
        assert!(!manifest("chimaera-test-other-node.invalid").written_here());
    }

    /// Manifests written before build ids existed (no `build` field) must
    /// keep parsing — a missing build is data ("ancient"), not an error.
    #[test]
    fn manifest_without_build_field_parses() {
        let old = r#"{
            "hostname": "cluster",
            "port": 9700,
            "token": "abc",
            "pid": 1234,
            "version": "0.0.1",
            "started_at": 1750000000
        }"#;
        let m: Manifest = serde_json::from_str(old).unwrap();
        assert_eq!(m.build, None, "missing field reads as None");
        assert_eq!(m.port, 9700);
    }

    #[test]
    fn build_id_has_source_ref_and_timestamp() {
        let (source, secs) = BUILD_ID.rsplit_once('.').expect("hash.time shape");
        assert!(!source.is_empty());
        assert!(
            secs.parse::<u64>().is_ok(),
            "timestamp is unix secs: {secs}"
        );
        assert_eq!(build_ref(BUILD_ID), source);
    }

    #[test]
    fn version_parse_and_release_comparison() {
        assert_eq!(parse_version("0.6.0"), Some((0, 6, 0)));
        assert_eq!(parse_version("v1.2.30"), Some((1, 2, 30)));
        assert_eq!(parse_version("1.2"), None);
        assert_eq!(parse_version("1.2.3.4"), None);
        assert_eq!(parse_version("1.2.x"), None);
        assert_eq!(parse_version(""), None);

        assert!(release_is_newer("0.5.0", "v0.6.0"));
        assert!(release_is_newer("0.5.9", "0.5.10"));
        assert!(!release_is_newer("0.6.0", "v0.6.0"));
        assert!(!release_is_newer("0.6.1", "v0.6.0"));
        // Unparsable versions never win.
        assert!(!release_is_newer("0.5.0", "v0.6.0-rc1"));
        // The dev sentinel is never outdated.
        assert!(!release_is_newer("0.0.1", "v99.0.0"));
    }

    #[test]
    fn handoff_consume_once_and_freshness() {
        // Explicit-path variants: no HOME mutation (which would race the
        // manifest test across parallel test threads).
        let dir =
            crate::test_support::temp_path(format!("chimaera-handoff-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("handoff.json");

        assert!(Handoff::consume_at(&path).is_none(), "no handoff yet");

        let h = Handoff::new(43_211, "tok".to_string());
        h.write_at(&path).unwrap();
        #[cfg(unix)]
        {
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "handoff carries the token");
        }
        let taken = Handoff::consume_at(&path).expect("fresh handoff consumed");
        assert_eq!((taken.port, taken.token.as_str()), (43_211, "tok"));
        assert!(Handoff::consume_at(&path).is_none(), "consume-once");

        // Stale handoffs are removed AND rejected.
        let stale = Handoff {
            written_at: 1_000,
            ..Handoff::new(43_212, "old".to_string())
        };
        stale.write_at(&path).unwrap();
        assert!(
            Handoff::consume_at(&path).is_none(),
            "stale handoff rejected"
        );
        assert!(!path.exists(), "stale file removed");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn builds_match_ignores_timestamp_but_not_source() {
        // Same commit, different build moments (native app vs musl dist).
        assert!(builds_match("ff52221.100", Some("ff52221.999")));
        assert!(builds_match("ff52221-dirty.100", Some("ff52221-dirty.999")));
        assert!(builds_match("ff52221.100", Some("ff52221.100")));
        // Different source never matches.
        assert!(!builds_match("ff52221.100", Some("d4e587f.100")));
        assert!(!builds_match("ff52221.100", Some("ff52221-dirty.100")));
        // Missing = pre-build-id = ancient.
        assert!(!builds_match("ff52221.100", None));
        // Non-git builds only match bytewise-identical ids.
        assert!(!builds_match("unknown.100", Some("unknown.999")));
        assert!(builds_match("unknown.100", Some("unknown.100")));
    }
}
