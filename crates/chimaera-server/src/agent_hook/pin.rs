//! The build-named copy of this daemon's executable that agents' status
//! line and SessionStart commands name (`<builds>/<BUILD_ID>/<exe name>`,
//! [`chimaera_core::builds_dir`]).
//!
//! A running agent keeps the command it was started with, and the file at
//! the daemon's own path can be replaced under it by any other build: a
//! remote host's or cluster's shared `~/.chimaera/bin/chimaera` is replaced
//! by every connect from a machine on another version, older ones included.
//! A build from before `agent-hook` existed fails every repaint and every
//! SessionStart. The copy here is this build for as long as anything uses it.
//!
//! - **Placing it.** macOS needs a separate file identity for the hook
//!   and the whole signed bundle for the native app (see `stage_hook`).
//!   Elsewhere a hard link where the filesystem allows one (no bytes
//!   copied, nothing held but the old inode once the shared path moves on),
//!   else a copy read from the handle this process opened on its own
//!   executable at start (another volume, an NFS export that refuses links,
//!   Linux's `protected_hardlinks` on a file someone else owns). Either lands
//!   under a temporary name and is renamed into place, so nobody ever runs a
//!   half-written file. The result must run and say it is this build
//!   (`agent-hook build-id`) before a command names it; until then, and if
//!   it never does, sessions name the daemon's own path. That check runs in
//!   the background: the daemon serves meanwhile.
//! - **Not for development builds.** A debug build, or an executable under
//!   a cargo target folder (one holding cargo's `CACHEDIR.TAG`), is never
//!   pinned: each commit's rebuild is another build id, and a pin of every
//!   one would keep hundreds of megabytes per commit beside a worktree.
//!   Its sessions name the executable's own path; old builds are swept all
//!   the same.
//! - **In use.** Each daemon touches its build's `used` stamp at start and
//!   at least hourly while it runs (sessions live inside their daemon), and
//!   puts its copy back if something removed it. Several daemons on one
//!   home (a laptop's, cluster jobs on many nodes) each keep their own build.
//! - **Sweep.** At start and daily, a build whose stamp has not moved for
//!   [`UNUSED_FOR`] is renamed aside, its stamp read again (a daemon that
//!   touched it in between gets it back), then removed. A build the platform
//!   won't let go of (Windows: an executable that is running) stays. The
//!   sweep never touches this daemon's own build.

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime};

/// The stamp file in a build's folder whose mtime says when a daemon of
/// that build last ran.
const STAMP: &str = "used";

/// A copy or link on its way into place, named so a sweep can tell it from a
/// build and remove one a crash left.
const TEMP_PREFIX: &str = ".pin-";

/// A build set aside by a sweep, about to be removed.
const GONE_PREFIX: &str = ".gone-";

/// How long a build's stamp stands still before a sweep removes it. Every
/// live daemon touches its own hourly and sessions don't outlive their
/// daemon, so a build no daemon ran for two days protects nothing; the
/// margin is for a host that slept. Short, since each build it keeps is a
/// whole executable once the shared path names a newer one, and a home
/// that gets a release a day (a cluster's quota'd home) would keep one per
/// day of this.
pub(super) const UNUSED_FOR: Duration = Duration::from_secs(2 * 24 * 3600);

/// How often a live daemon moves its stamp (a write on a shared
/// filesystem, so not every check).
const TOUCH_AFTER: Duration = Duration::from_secs(3600);

/// How often a live daemon checks that its copy is still there.
const CHECK_EVERY: Duration = Duration::from_secs(600);

/// How often a daemon sweeps, after the sweep at start.
const SWEEP_EVERY: Duration = Duration::from_secs(24 * 3600);

/// A pin's temporary file older than this was left by a crash.
const TEMP_STALE: Duration = Duration::from_secs(24 * 3600);

/// How far two mtimes of one file may read apart: a filesystem may keep
/// fewer digits than the time set (NFS, FAT's two seconds).
const MTIME_SLACK: Duration = Duration::from_secs(2);

/// How long the check that a placed copy runs may take: a virus scanner's
/// first look at a new executable, a cold shared filesystem.
const PROBE_LIMIT: Duration = Duration::from_secs(20);

/// The pinned path, once placed and proven.
static PINNED: OnceLock<PathBuf> = OnceLock::new();

/// Whether the first pin attempt has ended, either way. Set up by [`start`]:
/// a process that never started the pin (a test, a CLI command) has nothing
/// to wait for.
static FIRST: OnceLock<tokio::sync::watch::Sender<bool>> = OnceLock::new();

/// How long the restore of the last daemon's sessions waits for the first
/// pin attempt ([`first_outcome`]). A pin takes well under a second where
/// the copy is already there or the home is local; a cold shared home is what
/// this is for.
pub(crate) const RESTORE_WAITS: Duration = Duration::from_secs(5);

/// Wait, at most `limit`, until the first pin attempt has ended. The restore
/// calls this before it writes any session's settings: every agent is
/// restored at start, in the same moment the pin runs, and one written first
/// names the daemon's own path for as long as it lives, which is the path
/// another build can replace. A daemon that pins nothing (a development
/// build) answers at once. Sessions started by hand in that first moment are
/// not held: they name the daemon's own path, as before.
pub(crate) async fn first_outcome(limit: Duration) {
    wait_ended(FIRST.get(), limit).await;
}

/// [`first_outcome`] over the flag it reads: `None` is a process that
/// started no pin.
async fn wait_ended(first: Option<&tokio::sync::watch::Sender<bool>>, limit: Duration) {
    let Some(first) = first else {
        return;
    };
    let mut ended = first.subscribe();
    let _ = tokio::time::timeout(limit, ended.wait_for(|ended| *ended)).await;
}

/// The path sessions' commands name, if this daemon pinned its build.
pub(super) fn pinned() -> Option<&'static Path> {
    PINNED.get().map(PathBuf::as_path)
}

/// This process's own executable, opened at start: a copy made later reads
/// this build's bytes even after the file at its path was replaced (the
/// handle keeps the old file).
pub(super) struct OwnExe {
    file: File,
    len: u64,
    modified: Option<SystemTime>,
    /// The executable's file name, kept for the copy (`chimaera`,
    /// `chimaera.exe`, the app's own name).
    name: OsString,
    /// Source of the app bundle on macOS or a hard link elsewhere.
    path: PathBuf,
}

impl OwnExe {
    /// This process's executable at `path` (its own, as `current_exe`
    /// resolved it). Linux opens `/proc/self/exe`, which is the running
    /// file whatever happened to the path.
    fn current(path: &Path) -> io::Result<Self> {
        #[cfg(target_os = "linux")]
        let file = File::open("/proc/self/exe")?;
        #[cfg(not(target_os = "linux"))]
        let file = File::open(path)?;
        Self::from_file(file, path)
    }

    pub(super) fn from_file(file: File, path: &Path) -> io::Result<Self> {
        let meta = file.metadata()?;
        let name = path
            .file_name()
            .ok_or_else(|| io::Error::other("the executable's path has no file name"))?
            .to_os_string();
        Ok(Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            name,
            path: path.to_path_buf(),
            file,
        })
    }

    /// Whether `meta` is a file with this executable's length and mtime: the
    /// same file (a link), or a copy this module made (which carries the
    /// original's mtime).
    fn is(&self, meta: &std::fs::Metadata) -> bool {
        meta.is_file()
            && meta.len() == self.len
            && match (self.modified, meta.modified().ok()) {
                (Some(a), Some(b)) => apart(a, b) <= MTIME_SLACK,
                _ => true,
            }
    }

    fn is_at(&self, path: &Path) -> bool {
        let Ok(meta) = std::fs::metadata(path) else {
            return false;
        };
        // Reject a legacy hard link *before* running the probe through it.
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::fs::MetadataExt;
            let Ok(live) = self.file.metadata() else {
                return false;
            };
            if (live.dev(), live.ino()) == (meta.dev(), meta.ino()) {
                return false;
            }
        }
        self.is(&meta)
    }
}

fn apart(a: SystemTime, b: SystemTime) -> Duration {
    a.duration_since(b)
        .unwrap_or_else(|earlier| earlier.duration())
}

/// Place this build at `<root>/<build>/<name>` and return the path, once
/// `runs` says the file there runs as this build. A file already there that
/// is this one is kept. Several daemons of one build may call this at once:
/// each lands its own temporary file and renames it over the same name, and
/// a rename that loses to a running copy (Windows) settles for the winner.
pub(super) fn pin(
    root: &Path,
    build: &str,
    own: &OwnExe,
    runs: &dyn Fn(&Path) -> bool,
) -> io::Result<PathBuf> {
    let dir = root.join(build);
    std::fs::create_dir_all(&dir)?;
    // First, so a sweep running now sees the build in use.
    touch(&dir.join(STAMP));
    let target = dir.join(&own.name);
    if own.is_at(&target) && runs(&target) {
        return Ok(target);
    }
    // Concurrent attempts can share a clock tick and, on a shared home, a pid.
    let nonce = &chimaera_core::generate_token()[..24];
    let temp = dir.join(format!("{TEMP_PREFIX}{nonce}"));
    if let Err(error) = stage_hook(own, &temp, runs) {
        std::fs::remove_file(&temp).ok();
        return Err(error);
    }
    let renamed = std::fs::rename(&temp, &target);
    // Gone after a rename, except where both names were links to one file:
    // POSIX's rename then does nothing.
    std::fs::remove_file(&temp).ok();
    if let Err(error) = renamed {
        if !own.is_at(&target) {
            return Err(error);
        }
    }
    if runs(&target) {
        Ok(target)
    } else {
        Err(io::Error::other(format!(
            "{} does not run as this build",
            target.display()
        )))
    }
}

#[cfg(not(target_os = "macos"))]
fn stage_hook(own: &OwnExe, temp: &Path, _runs: &dyn Fn(&Path) -> bool) -> io::Result<()> {
    link_from_path(own, temp).or_else(|_| {
        std::fs::remove_file(temp).ok();
        copy_from_handle(own, temp)
    })
}

/// A hard link to the path this process started from, while the file
/// there is still this one (checked again on the link itself, since the
/// path may have been replaced in between).
#[cfg(not(target_os = "macos"))]
fn link_from_path(own: &OwnExe, temp: &Path) -> io::Result<()> {
    if !own.is_at(&own.path) {
        return Err(io::Error::other("the executable's path holds another file"));
    }
    std::fs::hard_link(&own.path, temp)?;
    if own.is_at(temp) {
        Ok(())
    } else {
        Err(io::Error::other(
            "the executable's path changed while linking",
        ))
    }
}

/// Renaming a hard link can make macOS report the hook path for the
/// *running* app. TCC then loses the bundle's Files & Folders grants.
/// A standalone CLI can be cloned from its handle, but the signed native
/// executable needs its Info.plist and sealed resources to run.
#[cfg(target_os = "macos")]
fn stage_hook(own: &OwnExe, temp: &Path, runs: &dyn Fn(&Path) -> bool) -> io::Result<()> {
    use rustix::fs::{fclonefileat, CloneFlags, CWD};
    let bundle = own
        .path
        .parent()
        .filter(|p| p.ends_with("Contents/MacOS"))
        .and_then(|p| p.ancestors().nth(2))
        .filter(|p| p.extension().is_some_and(|ext| ext == "app"));
    let Some(bundle) = bundle else {
        return fclonefileat(&own.file, CWD, temp, CloneFlags::empty())
            .or_else(|_| copy_from_handle(own, temp));
    };

    let dir = temp
        .parent()
        .expect("temporary file in the build directory");
    let relative = Path::new(".hook.app/Contents/MacOS").join(&own.name);
    let snapshot = dir.join(".hook.app");
    // The binary can still match when its signed resources are missing.
    // Other sessions may already use the command pointing at this bundle.
    let usable = |base: &Path| {
        let exe = base.join(&relative);
        own.is_at(&exe) && runs(&exe)
    };
    // A missing command can be restored even if the installed app has
    // since updated. A failed probe of an existing command needs a new copy.
    if !dir.join(&own.name).exists() && usable(dir) {
        return std::os::unix::fs::symlink(relative, temp);
    }
    let staging = temp.with_extension("stage");
    std::fs::create_dir(&staging)?;
    let result = (|| -> io::Result<()> {
        use rustix::fs::{renameat_with, RenameFlags};
        use std::process::Stdio;
        let staged = staging.join(".hook.app");
        // cp -c uses copy-on-write where available. Keep the bundle intact
        // and publish it before switching the command existing sessions use.
        let mut child = chimaera_core::proc::command("/bin/cp")
            .arg("-cpR")
            .arg(bundle)
            .arg(&staged)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        if !wait_success(&mut child) || !usable(&staging) {
            return Err(io::Error::other("could not snapshot this app bundle"));
        }
        std::os::unix::fs::symlink(&relative, temp)?;
        if let Err(e) = std::fs::rename(&staged, &snapshot) {
            if !snapshot.is_dir() {
                return Err(e);
            }
            // A concurrent pin or a previous, damaged bundle. The old
            // directory moves into staging without a gap at the hook path.
            renameat_with(CWD, &staged, CWD, &snapshot, RenameFlags::EXCHANGE)?;
        }
        Ok(())
    })();
    std::fs::remove_dir_all(staging).ok();
    result
}

/// A copy of this build's bytes, read through the handle opened at start,
/// with its permissions and mtime (the mtime is how a later start knows the
/// copy as this file).
fn copy_from_handle(own: &OwnExe, temp: &Path) -> io::Result<()> {
    let mut to = OpenOptions::new().write(true).create_new(true).open(temp)?;
    let mut buf = vec![0u8; 1 << 20];
    let mut at = 0u64;
    loop {
        let n = read_at(&own.file, &mut buf, at)?;
        if n == 0 {
            break;
        }
        to.write_all(&buf[..n])?;
        at += n as u64;
    }
    if at != own.len {
        return Err(io::Error::other(
            "the executable changed size while copying",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = own.file.metadata()?.permissions().mode() & 0o7777;
        to.set_permissions(std::fs::Permissions::from_mode(mode | 0o500))?;
    }
    if let Some(modified) = own.modified {
        to.set_modified(modified)?;
    }
    to.sync_all()
}

/// A positioned read: the handle is shared, so its own offset is never used.
fn read_at(file: &File, buf: &mut [u8], at: u64) -> io::Result<usize> {
    loop {
        #[cfg(unix)]
        let read = std::os::unix::fs::FileExt::read_at(file, buf, at);
        #[cfg(windows)]
        let read = std::os::windows::fs::FileExt::seek_read(file, buf, at);
        match read {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            other => return other,
        }
    }
}

/// Move `path`'s mtime to now, creating it if need be. Best effort.
fn touch(path: &Path) {
    if let Ok(file) = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
    {
        file.set_modified(SystemTime::now()).ok();
    }
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// A live daemon's check: its copy is still there (put back if not) and its
/// stamp moved within [`TOUCH_AFTER`]. Only a copy that is gone is placed
/// again, never one that differs: two daemons of one build id with other
/// bytes (a developer's rebuilds) would otherwise replace each other's.
pub(super) fn keep(
    root: &Path,
    build: &str,
    own: &OwnExe,
    runs: &dyn Fn(&Path) -> bool,
    now: SystemTime,
) -> io::Result<PathBuf> {
    let dir = root.join(build);
    let target = dir.join(&own.name);
    if !target.is_file() {
        return pin(root, build, own, runs);
    }
    let stamp = dir.join(STAMP);
    if modified(&stamp).is_none_or(|at| apart(now, at) >= TOUCH_AFTER) {
        touch(&stamp);
    }
    Ok(target)
}

/// When a build's folder was last used: its stamp's mtime, or the folder's
/// own when it has no stamp.
fn last_used(dir: &Path) -> Option<SystemTime> {
    modified(&dir.join(STAMP)).or_else(|| modified(dir))
}

/// Remove the builds under `root` that no daemon has used for
/// [`UNUSED_FOR`], never `own_build`, and what earlier pins and sweeps left
/// behind. Returns the builds removed.
pub(super) fn sweep(root: &Path, own_build: &str, now: SystemTime) -> Vec<String> {
    let mut removed = Vec::new();
    let Ok(entries) = std::fs::read_dir(root) else {
        return removed;
    };
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let path = entry.path();
        // Never follows a link: a folder, as this module makes them.
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        if name.starts_with(GONE_PREFIX) {
            // Set aside by a sweep that could not finish removing it.
            std::fs::remove_dir_all(&path).ok();
            continue;
        }
        if name.starts_with('.') {
            continue;
        }
        sweep_temps(&path, now);
        if name == own_build {
            continue;
        }
        let Some(used) = last_used(&path) else {
            continue;
        };
        if apart(now, used) < UNUSED_FOR || used > now {
            continue;
        }
        let gone = root.join(format!("{GONE_PREFIX}{name}.{}", std::process::id()));
        // Refused while the build runs (Windows), or taken by another sweep.
        if std::fs::rename(&path, &gone).is_err() {
            continue;
        }
        // A daemon that pinned or touched it since the look above gets it
        // back; if one placed a fresh copy under the name meanwhile, that
        // copy stands and this one goes.
        if last_used(&gone) != Some(used) {
            if std::fs::rename(&gone, &path).is_err() {
                std::fs::remove_dir_all(&gone).ok();
            }
            continue;
        }
        if std::fs::remove_dir_all(&gone).is_ok() {
            removed.push(name);
        }
    }
    removed
}

/// A pin's temporary files a crash left in a build's folder.
fn sweep_temps(dir: &Path, now: SystemTime) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let stale = entry
            .file_name()
            .to_str()
            .is_some_and(|n| n.starts_with(TEMP_PREFIX))
            && entry
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|at| apart(now, at) >= TEMP_STALE);
        if stale
            && entry.file_type().is_ok_and(|t| t.is_dir())
            && entry.path().extension().is_some_and(|ext| ext == "stage")
        {
            std::fs::remove_dir_all(entry.path()).ok();
        } else if stale {
            std::fs::remove_file(entry.path()).ok();
        }
    }
}

/// Whether `exe` starts and says it is this build (`agent-hook build-id`),
/// within [`PROBE_LIMIT`].
pub(crate) fn runs_as_this_build(exe: &Path) -> bool {
    use std::io::Read;
    use std::process::Stdio;
    let mut command = chimaera_core::proc::command(exe);
    command
        .arg(super::SUBCOMMAND)
        .arg(super::BUILD_ID_MODE)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let Ok(mut child) = command.spawn() else {
        return false;
    };
    if !wait_success(&mut child) {
        return false;
    }
    let mut said = String::new();
    if let Some(stdout) = child.stdout.take() {
        stdout.take(256).read_to_string(&mut said).ok();
    }
    said.trim() == chimaera_core::BUILD_ID
}

fn wait_success(child: &mut std::process::Child) -> bool {
    let deadline = Instant::now() + PROBE_LIMIT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => break None,
        }
    };
    if !status.is_some_and(|s| s.success()) {
        child.kill().ok();
        child.wait().ok();
        return false;
    }
    true
}

/// Whether an executable at `exe` of a build with `debug_assertions` as
/// given is pinned: never a debug build, never one a cargo build left in
/// its target folder ([`under_cargo_target`]).
fn pinnable(exe: &Path, debug_assertions: bool) -> bool {
    !debug_assertions && !under_cargo_target(exe)
}

/// Whether `exe` sits under a cargo target folder: some folder above it
/// holds the `CACHEDIR.TAG` cargo writes there (whatever the folder is
/// named, `CARGO_TARGET_DIR` included).
fn under_cargo_target(exe: &Path) -> bool {
    use std::io::Read;
    exe.ancestors().skip(1).any(|dir| {
        let mut text = String::new();
        File::open(dir.join("CACHEDIR.TAG"))
            .and_then(|file| file.take(512).read_to_string(&mut text))
            .is_ok_and(|_| text.contains("created by cargo"))
    })
}

/// At daemon start, in the background: pin this build for the commands
/// sessions are written with, then keep it, and sweep old builds. The daemon
/// serves meanwhile; until the copy has proved itself, and on any failure,
/// the commands name the daemon's own path (logged once). The restore of the
/// last daemon's sessions waits for the first attempt ([`first_outcome`]).
pub(crate) fn start() {
    let Some(live) = super::live_exe().map(Path::to_path_buf) else {
        return;
    };
    let first = FIRST.get_or_init(|| tokio::sync::watch::channel(false).0);
    tokio::spawn(async move {
        let root = chimaera_core::builds_dir();
        let opened = tokio::task::spawn_blocking(move || {
            if !pinnable(&live, cfg!(debug_assertions)) {
                tracing::info!("a development build: hooks name the executable's own path");
                return None;
            }
            match OwnExe::current(&live) {
                Ok(own) => Some(Arc::new(own)),
                Err(error) => {
                    tracing::warn!(%error, "own executable unreadable: hooks name its path");
                    None
                }
            }
        })
        .await;
        let Ok(own) = opened else {
            first.send_replace(true);
            return;
        };
        let mut last_sweep: Option<Instant> = None;
        let mut said_why = false;
        loop {
            let sweep_now = last_sweep.is_none_or(|at| at.elapsed() >= SWEEP_EVERY);
            if sweep_now {
                last_sweep = Some(Instant::now());
            }
            let (root, own) = (root.clone(), own.clone());
            let pinned = PINNED.get().is_some();
            let build = chimaera_core::BUILD_ID;
            let kept = {
                let root = root.clone();
                tokio::task::spawn_blocking(move || {
                    // Unpinned, only a copy that is checked again may be
                    // named: `keep` takes the file that is there as it is.
                    own.map(|own| {
                        if pinned {
                            keep(&root, build, &own, &runs_as_this_build, SystemTime::now())
                        } else {
                            pin(&root, build, &own, &runs_as_this_build)
                        }
                    })
                })
                .await
            };
            // A pin that failed says why once; a later success is news.
            match kept {
                Ok(Some(Ok(path))) if !pinned => settle(Ok(path)),
                Ok(Some(Err(error))) if !pinned && !said_why => {
                    said_why = true;
                    settle(Err(error));
                }
                _ => {}
            }
            // The restore waits on this ([`first_outcome`]), so it comes
            // before the sweep: walking old builds on a cold shared home can
            // take longer than the pin itself.
            first.send_replace(true);
            if sweep_now {
                let _ = tokio::task::spawn_blocking(move || {
                    let removed = sweep(&root, build, SystemTime::now());
                    if !removed.is_empty() {
                        tracing::info!(builds = ?removed, "removed builds no daemon used lately");
                    }
                })
                .await;
            }
            tokio::time::sleep(CHECK_EVERY).await;
        }
    });
}

/// Record a pin's outcome: the path sessions name from now on, or why they
/// keep naming the daemon's own.
fn settle(pinned: io::Result<PathBuf>) {
    match pinned {
        Ok(path) => {
            tracing::info!(path = %path.display(), "agents' hooks run this build's own copy");
            PINNED.set(path).ok();
        }
        Err(error) => {
            tracing::warn!(%error, "could not pin this build: hooks name the executable's own path");
        }
    }
}

#[cfg(test)]
#[path = "pin_tests.rs"]
mod tests;
