//! Reads of a plugin's installed data packs (`tool-read`, 0.6): the only
//! way a pack's bytes reach a plugin. Design:
//! docs/design/plugin-platform-plan.md §8 (tools).
//!
//! - **Declared first.** The tool and the pack must be ones the calling
//!   build declares, and the tool a data tool; the folder a read is
//!   confined to is chosen from those two ids before the path is parsed,
//!   so a path can never name another pack.
//! - **Plain relative paths.** No `..`, nothing absolute, no empty
//!   component, no component starting with `.` (which also hides the
//!   install record), at most `PATH_MAX` bytes.
//! - **Descriptor-confined, no link followed.** The plugin's folder and
//!   the pack's slot are opened `O_NOFOLLOW`; the slot's `current` link is
//!   read with `readlinkat`, its name checked, and the version folder it
//!   names opened `O_DIRECTORY | O_NOFOLLOW`; the file is opened beneath it
//!   with `download::open_beneath` (no link at any component) and must be a
//!   regular file. The unpacker never makes a link in a pack
//!   (`toolchain::unpack_data`), so a link found here was planted, and is
//!   refused, never followed.
//! - **Only the declared copy.** The install record must say platform
//!   `"any"` and the sha256 the manifest declares now: after an update that
//!   changes a pack, the old copy is not read until the person installs
//!   the new one. The record binds a read to the copy the host installed
//!   for this release; it is not a signature. The declared sha256 is
//!   public, so anyone who can write in the tools folder could plant a slot
//!   with a matching record: that folder must be writable only by the
//!   person (`plugins.toolsDir` on a shared group folder needs the same
//!   care). The checks below hold even against a planted slot: no link is
//!   followed, and a file with more than one link (a hard link to
//!   something outside) is refused.
//! - **Bounded.** At most `READ_MAX` bytes a call, `READS_PER_MINUTE` calls
//!   per (plugin, workspace), and `READERS` reads at a time daemon-wide,
//!   each taking its reader before the shared `fs::FILESYSTEM_WORK` permit
//!   (never inside it), so pack reads never fill the permits every UI file
//!   route waits on.
//! - **One version a pack, and no read inside a folder that is going.** A
//!   slot keeps the version its `current` link names and no other: an
//!   install that made a new version current, a removal, and the sweeps at
//!   an install's start and at daemon start set every other version aside
//!   and remove it. Each read holds its pack's gate shared from before it
//!   looks at `current` until its bytes are read; whoever moves or removes
//!   a version holds it alone (`PackReads::alone`), and only renames while
//!   it does (the new version in under a name of its own, `current` over
//!   in one step, the old ones to a leftover's name), so no read ever sees
//!   a slot half changed or a folder half removed, and `current` names a
//!   whole folder at every instant, whoever looks and whenever the daemon
//!   stops. The removal itself runs after the gate is let go: what
//!   it removes can no longer be reached from `current`, and every read
//!   that was inside has ended. A read takes the gate last, with its
//!   reader's turn and its file-work permit in hand, so it holds the gate
//!   only while it reads; one that waits past `READER_WAIT` for the gate
//!   fails in words ("is being updated or removed"); one that comes after
//!   reads the new version, or is told the pack is not installed.
//! - **Remove is one rename, then a removal anyone can finish.** With the
//!   pack to itself, Remove renames the whole slot to `.gone-<nonce>` in
//!   the plugin's folder: from that instant the pack is not installed, and
//!   a stop or a failure while its files are removed leaves a name the
//!   next daemon start and the next pack install of that plugin take
//!   (`sweep_gone`), never version folders nothing points at.
//! - **Removal never leaves the plugin's own folder.** Every step is by
//!   descriptor (`root → plugin → slot`, the last two opened `O_NOFOLLOW`):
//!   an old version is a folder in the slot, never a link, with a version's
//!   name and a pack's record; a removed slot is a `.gone-` name in the
//!   plugin's folder. A tree is removed entry by entry beneath its own
//!   descriptor, a link in it unlinked and never followed, never across a
//!   mount, at most `TREE_DEPTH_MAX` folders deep (an unpacked pack is at
//!   most `toolchain::PACK_DEPTH_MAX`). Windows takes the same steps by
//!   handle (cap-std, `win::remove_tree`); a mounted volume there is a
//!   reparse point, removed as the link it is.
//! - **Never run.** Nothing here executes, hands a path to a job, or mints
//!   a ticket or route that serves the folder.

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::download::Beneath;
#[cfg(unix)]
use rustix::fd::{AsFd, OwnedFd};
#[cfg(unix)]
use rustix::fs::{AtFlags, FileType, Mode, OFlags};
#[cfg(unix)]
use rustix::io::Errno;
use tokio::sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock};

pub(crate) const READ_MAX: usize = 8 << 20;
pub(crate) const READS_PER_MINUTE: usize = 600;
pub(crate) const READ_GRANT: std::time::Duration = std::time::Duration::from_secs(10);

/// Pack reads at once, daemon-wide.
const READERS: usize = 2;
/// How long a read waits for a reader: well inside `READ_GRANT`, the host
/// time the call may take beyond the guest's budget.
const READER_WAIT: Duration = Duration::from_secs(5);
const WINDOW: Duration = Duration::from_secs(60);
/// How long an install or a removal waits to have a pack to itself: the
/// reads inside are a few (`READERS`) and each at most `READ_MAX` bytes.
const ALONE_WAIT: Duration = Duration::from_secs(30);
/// Entries of a slot, or of a plugin's tools folder, one pass looks at (a
/// slot holds a version, `current` and an install's few leftovers; past
/// this a sweep says so in the log and takes the rest next time).
const SCAN_MAX: usize = 4096;
/// Names read from a folder before they are removed and it is read again.
const REMOVE_BATCH: usize = 256;
/// Folders deep a removal goes, one descriptor a level: twice what the
/// unpacker lets a pack be (`toolchain::PACK_DEPTH_MAX`), so everything an
/// install made can be removed.
const TREE_DEPTH_MAX: usize = 64;
/// What Remove names a pack's slot, in the plugin's folder, while its
/// files go: never a tool's id or a slot's name (both start with a letter
/// or digit).
const GONE: &str = ".gone-";
/// What an install names a version it set aside (`toolchain`'s leftover
/// names, so a stop before it is removed leaves what the next sweep takes).
const ASIDE: &str = ".old-";
/// A path's length, in bytes.
const PATH_MAX: usize = 1024;

/// One pack's gate: reads share it, whoever moves or removes a version
/// holds it alone.
type Gate = Arc<RwLock<()>>;

/// Pack reads, daemon-wide (`plugin_platform.packs`).
pub(crate) struct PackReads {
    /// `READERS` reads at a time.
    readers: Arc<tokio::sync::Semaphore>,
    /// Reads in the last minute, per (plugin, workspace).
    windows: Mutex<HashMap<(String, String), VecDeque<Instant>>>,
    /// One gate per (plugin, slot) in use: reads share it, whoever moves or
    /// removes a version holds it alone. An entry nobody holds is dropped.
    gates: Mutex<HashMap<(String, String), Gate>>,
    /// `READER_WAIT` and `ALONE_WAIT`, in milliseconds (tests shorten them).
    reader_wait_ms: std::sync::atomic::AtomicU64,
    alone_wait_ms: std::sync::atomic::AtomicU64,
}

impl Default for PackReads {
    fn default() -> Self {
        PackReads {
            readers: Arc::new(tokio::sync::Semaphore::new(READERS)),
            windows: Mutex::default(),
            gates: Mutex::default(),
            reader_wait_ms: (READER_WAIT.as_millis() as u64).into(),
            alone_wait_ms: (ALONE_WAIT.as_millis() as u64).into(),
        }
    }
}

impl PackReads {
    /// Count one read for (plugin, ws), refused in words past the minute's
    /// allowance.
    fn take(&self, plugin: &str, ws: &str) -> Result<(), String> {
        self.take_at(plugin, ws, Instant::now())
    }

    fn take_at(&self, plugin: &str, ws: &str, now: Instant) -> Result<(), String> {
        let mut windows = crate::lock(&self.windows);
        windows.retain(|_, q| {
            while q.front().is_some_and(|t| now.duration_since(*t) >= WINDOW) {
                q.pop_front();
            }
            !q.is_empty()
        });
        let q = windows
            .entry((plugin.to_string(), ws.to_string()))
            .or_default();
        if q.len() >= READS_PER_MINUTE {
            return Err(format!(
                "too many data pack reads: at most {READS_PER_MINUTE} a minute per plugin and \
                 workspace; try again shortly"
            ));
        }
        q.push_back(now);
        Ok(())
    }

    /// A turn among the `READERS`, waiting at most `wait`.
    async fn reader(&self, wait: Duration) -> Result<tokio::sync::OwnedSemaphorePermit, String> {
        tokio::time::timeout(wait, self.readers.clone().acquire_owned())
            .await
            .map_err(|_| "other data pack reads are still running; try again shortly".to_string())?
            .map_err(|_| "the data pack reader is closed".to_string())
    }

    fn gate(&self, plugin: &str, slot: &str) -> Gate {
        let mut gates = crate::lock(&self.gates);
        // A gate somebody holds or waits on has a second owner.
        gates.retain(|_, g| Arc::strong_count(g) > 1);
        gates
            .entry((plugin.to_string(), slot.to_string()))
            .or_default()
            .clone()
    }

    fn reader_wait(&self) -> Duration {
        Duration::from_millis(
            self.reader_wait_ms
                .load(std::sync::atomic::Ordering::Relaxed),
        )
    }

    /// Tests only: how long a read waits, and how long a change does
    /// (`tests/plugin_packs.rs`, Unix-only).
    #[cfg(all(test, unix))]
    pub(crate) fn set_waits_for_tests(&self, reader: Duration, alone: Duration) {
        use std::sync::atomic::Ordering::Relaxed;
        self.reader_wait_ms
            .store(reader.as_millis() as u64, Relaxed);
        self.alone_wait_ms.store(alone.as_millis() as u64, Relaxed);
    }

    /// A read's hold on its pack, with the other reads: None when whoever
    /// is changing the pack has not let go within `wait`.
    async fn shared(
        &self,
        plugin: &str,
        slot: &str,
        wait: Duration,
    ) -> Option<OwnedRwLockReadGuard<()>> {
        let gate = self.gate(plugin, slot);
        tokio::time::timeout(wait, gate.read_owned()).await.ok()
    }

    /// The pack to oneself, once every read inside has ended (a read that
    /// comes meanwhile waits behind): None when they have not within
    /// `ALONE_WAIT`. Held only across renames, never across a removal:
    /// every read of the pack waits for as long as it is held.
    pub(crate) async fn alone(
        &self,
        plugin: &str,
        slot: &str,
    ) -> Option<OwnedRwLockWriteGuard<()>> {
        let gate = self.gate(plugin, slot);
        let wait = Duration::from_millis(
            self.alone_wait_ms
                .load(std::sync::atomic::Ordering::Relaxed),
        );
        tokio::time::timeout(wait, gate.write_owned()).await.ok()
    }

    /// Tests only: a read's hold on a pack, as a read in flight has it.
    #[cfg(all(test, unix))]
    pub(crate) async fn reading_for_tests(
        &self,
        plugin: &str,
        slot: &str,
    ) -> OwnedRwLockReadGuard<()> {
        self.shared(plugin, slot, ALONE_WAIT).await.unwrap()
    }

    /// `alone` without waiting: None while a read is inside (the boot
    /// sweep, which leaves that pack for the next install).
    pub(crate) fn alone_now(&self, plugin: &str, slot: &str) -> Option<OwnedRwLockWriteGuard<()>> {
        self.gate(plugin, slot).try_write_owned().ok()
    }
}

/// `path` as plain components inside a pack: relative, no `..`, no empty
/// component, none starting with `.`, at most `PATH_MAX` bytes.
pub(crate) fn relative(path: &str) -> Result<PathBuf, String> {
    let bad = |why: &str| Err(format!("{path:?}: {why}"));
    if path.is_empty() {
        return bad("a path inside the pack is needed");
    }
    if path.len() > PATH_MAX {
        return Err(format!("a path is at most {PATH_MAX} bytes"));
    }
    if path.starts_with('/') {
        return bad("paths are relative to the pack, never absolute");
    }
    let mut out = PathBuf::new();
    for part in path.split('/') {
        if part.is_empty() {
            return bad("an empty folder name (// or a trailing /)");
        }
        if part.starts_with('.') {
            return bad("no name in a pack starts with `.` (and `..` never leaves it)");
        }
        if part.contains('\0') {
            return bad("a NUL in the path");
        }
        out.push(part);
    }
    Ok(out)
}

/// `cap` as bytes to read: at most `READ_MAX`.
fn clamp(cap: u32) -> usize {
    (cap as usize).min(READ_MAX)
}

/// Bytes of `path` inside the installed pack `pack` of `m`'s data tool `tool`, from `offset`, at most `cap` (clamped to READ_MAX).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn read(
    app: &std::sync::Arc<crate::AppState>,
    m: &super::Manifest,
    ws: &str,
    tool: &str,
    pack: &str,
    path: &str,
    offset: u64,
    cap: u32,
) -> Result<Vec<u8>, String> {
    let decl = m
        .tools
        .iter()
        .find(|t| t.id == tool)
        .ok_or_else(|| format!("{} declares no tool {tool:?}", m.name))?;
    if !decl.is_data() {
        return Err(format!(
            "{} is a program tool: only a data pack is read",
            decl.name
        ));
    }
    let declared = decl
        .pack(pack)
        .ok_or_else(|| format!("{} declares no pack {pack:?}", decl.name))?;
    let packs = &app.plugin_platform.packs;
    packs.take(&m.id, ws)?;
    let rel = relative(path)?;
    let target = Target {
        root: super::toolchain::tools_root(app),
        plugin: m.id.clone(),
        slot: super::toolchain::pack_slot(tool, pack),
        sha256: declared.sha256.clone(),
        name: declared.name.clone(),
    };
    let cap = clamp(cap);
    // The gate last, with the reader's turn and the file-work permit in
    // hand: a read then holds its pack only while it reads, so a change
    // never waits on a read that is itself waiting for a permit. The
    // reader's turn and the gate share one wait.
    let wait = packs.reader_wait();
    let started = Instant::now();
    let reader = packs.reader(wait).await?;
    let left = wait.saturating_sub(started.elapsed());
    let permit = crate::fs::FILESYSTEM_WORK
        .acquire()
        .await
        .map_err(|_| "the filesystem limiter is closed".to_string())?;
    let gate = packs
        .shared(&m.id, &target.slot, left)
        .await
        .ok_or_else(|| {
            format!(
                "{} is being updated or removed; try again shortly",
                target.name
            )
        })?;
    tokio::task::spawn_blocking(move || {
        let (_reader, _permit, _gate) = (reader, permit, gate);
        read_blocking(&target, &rel, offset, cap)
    })
    .await
    .map_err(|e| format!("filesystem work failed: {e}"))?
}

/// Where one pack is, and what its install record must say.
struct Target {
    /// Plugins' tools (`toolchain::tools_root`): the person's setting may
    /// make it a link, the one component followed.
    root: PathBuf,
    plugin: String,
    slot: String,
    sha256: String,
    /// The pack's name, for messages.
    name: String,
}

/// The tools root, a directory (its own path may be a link).
#[cfg(unix)]
fn open_root(path: &Path) -> std::io::Result<File> {
    use rustix::fs::{Mode, OFlags};
    Ok(File::from(rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?))
}

#[cfg(windows)]
fn open_root(path: &Path) -> std::io::Result<File> {
    crate::download::open_dir_path(path)
}

/// What a slot's `current` names: the link's target (Unix), or the small
/// file's text (Windows, where the toolchain writes a file: a link there
/// needs privileges).
#[cfg(unix)]
fn read_current(slot: &File) -> std::io::Result<Vec<u8>> {
    Ok(rustix::fs::readlinkat(slot, "current", Vec::new())?.into_bytes())
}

#[cfg(windows)]
fn read_current(slot: &File) -> std::io::Result<Vec<u8>> {
    let file = crate::download::open_beneath(slot, Path::new("current"), Beneath::Any)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("not a file"));
    }
    let mut text = Vec::new();
    file.take(256).read_to_end(&mut text)?;
    Ok(text.trim_ascii().to_vec())
}

/// Why a pack file couldn't be opened, in words.
fn open_failure(e: &std::io::Error, pack: &str) -> String {
    #[cfg(unix)]
    match rustix::io::Errno::from_io_error(e) {
        Some(rustix::io::Errno::NOENT) => return format!("no such file in {pack}"),
        Some(rustix::io::Errno::LOOP) | Some(rustix::io::Errno::NOTDIR) => {
            return "a link or a file where a folder must be (links are never followed)".into()
        }
        _ => {}
    }
    #[cfg(windows)]
    if e.kind() == std::io::ErrorKind::NotFound {
        return format!("no such file in {pack}");
    }
    e.to_string()
}

/// The version a slot's `current` link names, if it is a name an install
/// writes: one plain component in a version's characters.
pub(super) fn version_name(target: &[u8]) -> Option<&str> {
    let name = std::str::from_utf8(target).ok()?;
    let ok = !name.is_empty()
        && name.len() <= 64
        && name != "current"
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b));
    ok.then_some(name)
}

fn read_blocking(t: &Target, rel: &Path, offset: u64, cap: usize) -> Result<Vec<u8>, String> {
    let not_installed = || {
        format!(
            "{} is not installed here: install it from the plugin's card first",
            t.name
        )
    };
    let not_ours = || {
        format!(
            "{}'s installed copy is not one chimaera made; install it again",
            t.name
        )
    };
    let missing_or_not_ours = |e: std::io::Error| {
        if e.kind() == std::io::ErrorKind::NotFound {
            not_installed()
        } else {
            not_ours()
        }
    };
    let open_dir = |dir: &File, name: &str| {
        crate::download::open_beneath(dir, Path::new(name), Beneath::Dir)
            .map_err(missing_or_not_ours)
    };
    let root = open_root(&t.root).map_err(|_| not_installed())?;
    let plugin = open_dir(&root, &t.plugin)?;
    let slot = open_dir(&plugin, &t.slot)?;
    let target = read_current(&slot).map_err(missing_or_not_ours)?;
    let version = version_name(&target).ok_or_else(not_ours)?;
    let version = open_dir(&slot, version)?;
    let record = read_record(&version).ok_or_else(not_ours)?;
    if record.platform != super::platform::PLATFORM_ANY
        || !record.sha256.eq_ignore_ascii_case(&t.sha256)
    {
        return Err(format!(
            "the installed {} is not the copy this plugin now declares; install it again \
             (Update on the plugin's card) to read it",
            t.name
        ));
    }
    let io = |e: std::io::Error| format!("{}: {}", rel.display(), open_failure(&e, &t.name));
    let mut file = crate::download::open_beneath(&version, rel, Beneath::Any).map_err(io)?;
    let meta = file.metadata().map_err(io)?;
    if !meta.is_file() {
        return Err(format!("{}: not a regular file", rel.display()));
    }
    // The unpacker never makes a hard link: one here was planted, and may
    // name a file outside the pack.
    if crate::fs::file_hard_linked(&file).map_err(io)? {
        return Err(format!(
            "{}: a hard link (never read through)",
            rel.display()
        ));
    }
    // Past the end there is nothing to read. Asked of the file's own
    // length, never of a seek: Linux answers EINVAL to a read at an offset
    // beyond what the filesystem can address, where macOS answers nothing.
    if offset >= meta.len() {
        return Ok(Vec::new());
    }
    file.seek(SeekFrom::Start(offset)).map_err(io)?;
    let left = meta.len() - offset;
    let mut bytes = Vec::with_capacity(cap.min(left as usize));
    file.take(cap as u64).read_to_end(&mut bytes).map_err(io)?;
    Ok(bytes)
}

/// The install record beside a version, opened beneath it (never through a
/// link) and capped as it is read.
fn read_record(version: &File) -> Option<super::toolchain::Record> {
    let file =
        crate::download::open_beneath(version, Path::new(super::toolchain::RECORD), Beneath::Any)
            .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut text = Vec::new();
    file.take(super::toolchain::RECORD_MAX + 1)
        .read_to_end(&mut text)
        .ok()?;
    super::toolchain::parse_record(&text)
}

// --- one version a pack ---------------------------------------------------------

#[cfg(unix)]
fn dir_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

/// A pack's slot by descriptor: the tools folder (the person's setting may
/// make it a link, the one component followed), then the plugin's folder
/// and the slot, neither through a link.
#[cfg(unix)]
fn open_slot(root: &Path, plugin: &str, slot: &str) -> rustix::io::Result<OwnedFd> {
    let root = rustix::fs::open(
        root,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let plugin = rustix::fs::openat(&root, plugin, dir_flags(), Mode::empty())?;
    rustix::fs::openat(&plugin, slot, dir_flags(), Mode::empty())
}

/// Up to `max` names in `dir`, read through a descriptor of its own.
#[cfg(unix)]
fn names(dir: &impl AsFd, max: usize) -> rustix::io::Result<Vec<std::ffi::CString>> {
    let mut out = Vec::new();
    for entry in rustix::fs::Dir::read_from(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_bytes() == b"." || name.to_bytes() == b".." {
            continue;
        }
        out.push(name.to_owned());
        if out.len() >= max {
            break;
        }
    }
    Ok(out)
}

/// Whether `name` in `slot` is a version of a pack this host installed: a
/// folder (never a link) with a version's name whose record says a pack.
#[cfg(unix)]
fn is_pack_version(slot: &impl AsFd, name: &str) -> bool {
    version_name(name.as_bytes()).is_some()
        && rustix::fs::openat(slot, name, dir_flags(), Mode::empty())
            .ok()
            .and_then(|fd| read_record(&File::from(fd)))
            .is_some_and(|r| r.platform == super::platform::PLATFORM_ANY)
}

/// The version `slot`'s `current` link names, when it is a pack's.
#[cfg(unix)]
fn current_version(slot: &impl AsFd) -> Option<String> {
    let target = rustix::fs::readlinkat(slot, "current", Vec::new()).ok()?;
    let name = version_name(target.as_bytes())?;
    is_pack_version(slot, name).then(|| name.to_string())
}

/// Set aside every version of the pack in `slot` but `keep`: each is
/// renamed to a leftover's name, so it is out of every read's reach at
/// once, and a stop before it is removed leaves what the next sweep takes.
/// Only what `is_pack_version` says is one; anything else in the slot is
/// left as it is. The caller holds the pack alone. Answers the new names.
#[cfg(unix)]
fn set_aside_others(slot: &impl AsFd, keep: &str, nonce: &str) -> Vec<String> {
    let Ok(found) = names(slot, SCAN_MAX) else {
        return Vec::new();
    };
    if found.len() >= SCAN_MAX {
        tracing::warn!(
            entries = SCAN_MAX,
            "a data pack's folder holds more than an install makes; only the first entries were looked at"
        );
    }
    let mut aside = Vec::new();
    for name in found {
        let Ok(name) = name.to_str() else { continue };
        if name == keep || !is_pack_version(slot, name) {
            continue;
        }
        let to = format!("{ASIDE}{nonce}-{}", aside.len());
        match rustix::fs::renameat(slot, name, slot, &to) {
            Ok(()) => aside.push(to),
            Err(err) => tracing::warn!(version = name, %err, "old data pack version not set aside"),
        }
    }
    aside
}

/// Make the unpacked folder `staging` (a name in the slot, its record
/// already in it) the pack's one version, `version`. Renames only, in this
/// order: `staging` takes a name no folder has, `current` moves to it in
/// one step, and every other version is set aside. `current` therefore
/// names a whole folder at every instant, also if the daemon stops between
/// any two steps, and a failure leaves the pack as it was. The folder is
/// named for the version; when a copy of that version is already there (a
/// reinstall) the new one is named `<version>+<nonce>` beside it (the
/// record says the version, never the folder's name). The caller holds the
/// pack alone and its install slot. Answers the names set aside, for
/// `remove_aside` once the pack is let go.
#[cfg(unix)]
pub(crate) fn place(
    root: &Path,
    plugin: &str,
    slot: &str,
    staging: &str,
    version: &str,
    nonce: &str,
) -> Result<Vec<String>, String> {
    let io = |e: Errno| std::io::Error::from(e).to_string();
    if version_name(version.as_bytes()).is_none() {
        return Err(format!("{version:?} is not a version"));
    }
    let dir = open_slot(root, plugin, slot).map_err(io)?;
    let taken = |name: &str| {
        !matches!(
            rustix::fs::statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW),
            Err(Errno::NOENT)
        )
    };
    let name = if taken(version) {
        // A version's characters are ASCII; cut so the whole stays a name
        // `version_name` takes.
        let beside = format!("{}+{nonce}", &version[..version.len().min(32)]);
        if version_name(beside.as_bytes()).is_none() || taken(&beside) {
            return Err(format!("no free folder name for {version}"));
        }
        beside
    } else {
        version.to_string()
    };
    rustix::fs::renameat(&dir, staging, &dir, &name).map_err(io)?;
    let link = format!(".current-{nonce}");
    let pointed = rustix::fs::symlinkat(&name, &dir, &link)
        .and_then(|()| rustix::fs::renameat(&dir, &link, &dir, "current"));
    if let Err(err) = pointed {
        let _ = rustix::fs::unlinkat(&dir, &link, AtFlags::empty());
        let _ = rustix::fs::renameat(&dir, &name, &dir, staging);
        return Err(io(err));
    }
    Ok(set_aside_others(&dir, &name, nonce))
}

/// Versions of the pack other than the one `current` names, set aside: what
/// an update before this rule, or a daemon stopped between "made current"
/// and "old removed", left. Nothing when the slot has no current version
/// (nothing says which copy to keep). The caller holds the pack alone and
/// its install slot.
#[cfg(unix)]
pub(crate) fn set_aside_stale(root: &Path, plugin: &str, slot: &str) -> Vec<String> {
    let Ok(dir) = open_slot(root, plugin, slot) else {
        return Vec::new();
    };
    let Some(keep) = current_version(&dir) else {
        return Vec::new();
    };
    let nonce = format!("{}-s", &chimaera_core::generate_token()[..10]);
    set_aside_others(&dir, &keep, &nonce)
}

/// Remove what was set aside in a slot (`place`, `set_aside_stale`): slow
/// for a large pack, so off the reactor and with the pack let go. A name
/// that is not one a set-aside makes is not touched.
#[cfg(unix)]
pub(crate) fn remove_aside(root: &Path, plugin: &str, slot: &str, aside: &[String]) {
    if aside.is_empty() {
        return;
    }
    let dir = match open_slot(root, plugin, slot) {
        Ok(dir) => dir,
        Err(err) => {
            tracing::warn!(plugin, slot, %err, "old data pack versions not removed");
            return;
        }
    };
    for name in aside {
        if !name.starts_with(ASIDE) || name.contains('/') {
            continue;
        }
        if let Err(err) = remove_beneath(&dir, name.as_str()) {
            tracing::warn!(plugin, slot, name, %err, "old data pack version not removed");
        }
    }
}

/// A plugin's tools folder by descriptor, never through a link.
#[cfg(unix)]
fn open_plugin(root: &Path, plugin: &str) -> rustix::io::Result<OwnedFd> {
    let root = rustix::fs::open(
        root,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    rustix::fs::openat(&root, plugin, dir_flags(), Mode::empty())
}

/// A pack stops being installed, every version of it at once: its whole
/// slot is renamed to a `.gone-` name in the plugin's folder, which no read
/// and no install looks at. The name to hand `remove_gone`, or None when
/// there is no slot (a link where it would be is not one, and is left). The
/// caller holds the pack alone and its install slot.
#[cfg(unix)]
pub(crate) fn uninstall(root: &Path, plugin: &str, slot: &str) -> Result<Option<String>, String> {
    let io = |e: Errno| std::io::Error::from(e).to_string();
    let dir = match open_plugin(root, plugin) {
        Ok(dir) => dir,
        Err(Errno::NOENT) => return Ok(None),
        Err(err) => return Err(io(err)),
    };
    match rustix::fs::statat(&dir, slot, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) if FileType::from_raw_mode(stat.st_mode) == FileType::Directory => {}
        Ok(_) | Err(Errno::NOENT) => return Ok(None),
        Err(err) => return Err(io(err)),
    }
    let gone = format!("{GONE}{}", &chimaera_core::generate_token()[..12]);
    match rustix::fs::renameat(&dir, slot, &dir, &gone) {
        Ok(()) => Ok(Some(gone)),
        Err(Errno::NOENT) => Ok(None),
        Err(err) => Err(io(err)),
    }
}

/// Remove a slot `uninstall` renamed (blocking, slow for a large pack; no
/// gate and no install slot needed: nothing leads to the name). A name
/// that is not one `uninstall` makes is not touched.
#[cfg(unix)]
pub(crate) fn remove_gone(root: &Path, plugin: &str, gone: &str) -> Result<(), String> {
    let io = |e: Errno| std::io::Error::from(e).to_string();
    if !gone.starts_with(GONE) || gone.contains('/') {
        return Err(format!("{gone:?} is not a removed pack's folder"));
    }
    let dir = open_plugin(root, plugin).map_err(io)?;
    remove_beneath(&dir, gone).map_err(io)
}

/// Removed packs whose files a stop or a failure left in a plugin's
/// folder (`.gone-…`): removed now. At daemon start and at the plugin's
/// next pack install (blocking).
#[cfg(unix)]
pub(crate) fn sweep_gone(root: &Path, plugin: &str) {
    let Ok(dir) = open_plugin(root, plugin) else {
        return;
    };
    let Ok(found) = names(&dir, SCAN_MAX) else {
        return;
    };
    if found.len() >= SCAN_MAX {
        tracing::warn!(
            plugin,
            entries = SCAN_MAX,
            "a plugin's tools folder holds more than installs make; only the first entries were looked at"
        );
    }
    for name in found {
        let Ok(name) = name.to_str() else { continue };
        if !name.starts_with(GONE) {
            continue;
        }
        if let Err(err) = remove_beneath(&dir, name) {
            tracing::warn!(plugin, name, %err, "removed data pack's files not removed");
        }
    }
}

/// Remove `name` in `dir` and all beneath it (`remove_tree`), never
/// leaving `dir`'s filesystem.
#[cfg(unix)]
fn remove_beneath(dir: &impl AsFd, name: &str) -> rustix::io::Result<()> {
    let top = rustix::fs::fstat(dir)?;
    remove_tree(dir, name, &top, 0).map(|_| ())
}

/// Remove `name` in `dir` and all beneath it, never through a link: a
/// folder is opened `O_NOFOLLOW` and emptied by its own descriptor, anything
/// else (a link included) is unlinked itself. A folder on another device (a
/// mount) is refused, not entered. Names are read in batches before they
/// are removed, so removing never disturbs the listing; a batch of which
/// nothing could be found is an error, not another pass. Whether `name`
/// was there.
#[cfg(unix)]
fn remove_tree<P: rustix::path::Arg + Copy>(
    dir: &impl AsFd,
    name: P,
    top: &rustix::fs::Stat,
    depth: usize,
) -> rustix::io::Result<bool> {
    let stat = match rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(Errno::NOENT) => return Ok(false),
        Err(err) => return Err(err),
    };
    if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
        return match rustix::fs::unlinkat(dir, name, AtFlags::empty()) {
            Ok(()) => Ok(true),
            Err(Errno::NOENT) => Ok(false),
            Err(err) => Err(err),
        };
    }
    if stat.st_dev != top.st_dev {
        return Err(Errno::XDEV);
    }
    if depth >= TREE_DEPTH_MAX {
        return Err(Errno::NAMETOOLONG);
    }
    // Gone meanwhile (a sweep and a removal may meet on one name): done.
    let gone = |r: rustix::io::Result<()>| match r {
        Ok(()) => Ok(true),
        Err(Errno::NOENT) => Ok(false),
        Err(err) => Err(err),
    };
    let sub = match rustix::fs::openat(dir, name, dir_flags(), Mode::empty()) {
        Ok(sub) => sub,
        Err(Errno::NOENT) => return Ok(false),
        Err(err) => return Err(err),
    };
    let mut last: Option<Vec<std::ffi::CString>> = None;
    loop {
        let batch = match names(&sub, REMOVE_BATCH) {
            Ok(batch) => batch,
            // The folder itself went while it was open (Linux says so of a
            // removed folder's listing): the other remover has it.
            Err(Errno::NOENT) => return Ok(false),
            Err(err) => return Err(err),
        };
        if batch.is_empty() {
            break;
        }
        let mut removed = false;
        for entry in &batch {
            removed |= remove_tree(&sub, entry.as_c_str(), top, depth + 1)?;
        }
        // The same names listed again with none of them there to remove:
        // not a folder this can empty. (Another remover taking them first
        // changes the listing, and is not this.)
        if !removed && last.as_ref() == Some(&batch) {
            return Err(Errno::IO);
        }
        last = Some(batch);
    }
    gone(rustix::fs::unlinkat(dir, name, AtFlags::REMOVEDIR))
}

/// Windows: the same steps, in the same order, beneath the plugin's folder
/// through cap-std, which confines every name to the folder it is asked of
/// and follows no link or junction out of it. `current` is a small file
/// naming the version (as the toolchain writes it there: a link needs
/// privileges), swapped in one rename as the link is on Unix. A folder is
/// removed beneath the handle that holds it (`remove_tree`), as on Unix:
/// each folder opened by its parent's handle with no link followed, a link
/// or junction (a mounted volume included) removed as itself, at most
/// `TREE_DEPTH_MAX` folders deep.
#[cfg(windows)]
mod win {
    use super::*;
    use cap_fs_ext::DirExt;
    use cap_std::fs::Dir;
    use std::ffi::{OsStr, OsString};
    use std::io::ErrorKind;

    /// Remove `name` in `dir` and all beneath it, never through a link:
    /// Windows' `remove_tree`. Names are read in batches before they are
    /// removed; a batch of which nothing could be found is an error, not
    /// another pass. Whether `name` was there.
    fn remove_tree(dir: &Dir, name: &OsStr, depth: usize) -> std::io::Result<bool> {
        let gone = |r: std::io::Result<()>| match r {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        };
        let meta = match dir.symlink_metadata(name) {
            Ok(meta) => meta,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        };
        if meta.file_type().is_symlink() {
            return gone(dir.remove_file_or_symlink(name));
        }
        if !meta.is_dir() {
            return gone(dir.remove_file(name));
        }
        if depth >= TREE_DEPTH_MAX {
            return Err(std::io::Error::other(format!(
                "more than {TREE_DEPTH_MAX} folders deep"
            )));
        }
        let sub = match dir.open_dir_nofollow(name) {
            Ok(sub) => sub,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        };
        let mut last: Option<Vec<OsString>> = None;
        loop {
            let mut batch = Vec::new();
            for entry in sub.entries()? {
                batch.push(entry?.file_name());
                if batch.len() >= REMOVE_BATCH {
                    break;
                }
            }
            if batch.is_empty() {
                break;
            }
            let mut removed = false;
            for entry in &batch {
                removed |= remove_tree(&sub, entry, depth + 1)?;
            }
            if !removed && last.as_ref() == Some(&batch) {
                return Err(std::io::Error::other("a folder that can't be emptied"));
            }
            last = Some(batch);
        }
        drop(sub);
        gone(dir.remove_dir(name))
    }

    fn remove_beneath(dir: &Dir, name: &str) -> std::io::Result<()> {
        remove_tree(dir, OsStr::new(name), 0).map(drop)
    }

    fn plugin_dir(root: &Path, plugin: &str) -> std::io::Result<Dir> {
        let root = open_root(root)?;
        let plugin = crate::download::open_beneath(&root, Path::new(plugin), Beneath::Dir)?;
        crate::download::cap_dir(&plugin)
    }

    fn slot_dir(root: &Path, plugin: &str, slot: &str) -> std::io::Result<Dir> {
        let root = open_root(root)?;
        let plugin = crate::download::open_beneath(&root, Path::new(plugin), Beneath::Dir)?;
        let slot = crate::download::open_beneath(&plugin, Path::new(slot), Beneath::Dir)?;
        crate::download::cap_dir(&slot)
    }

    /// Up to `max` names in `dir` (names that aren't Unicode are skipped:
    /// nothing an install makes is one).
    fn names(dir: &Dir, max: usize) -> std::io::Result<Vec<String>> {
        let mut out = Vec::new();
        for entry in dir.entries()? {
            if let Ok(name) = entry?.file_name().into_string() {
                out.push(name);
            }
            if out.len() >= max {
                break;
            }
        }
        Ok(out)
    }

    fn is_folder(dir: &Dir, name: &str) -> bool {
        dir.symlink_metadata(name).is_ok_and(|m| m.is_dir())
    }

    fn is_pack_version(dir: &Dir, name: &str) -> bool {
        version_name(name.as_bytes()).is_some()
            && is_folder(dir, name)
            && dir
                .open_dir(name)
                .ok()
                .and_then(|d| read_record(&d.into_std_file()))
                .is_some_and(|r| r.platform == super::super::platform::PLATFORM_ANY)
    }

    fn current_version(dir: &Dir) -> Option<String> {
        if !dir.symlink_metadata("current").ok()?.is_file() {
            return None;
        }
        let mut text = Vec::new();
        dir.open("current")
            .ok()?
            .into_std()
            .take(256)
            .read_to_end(&mut text)
            .ok()?;
        let name = version_name(text.trim_ascii())?;
        is_pack_version(dir, name).then(|| name.to_string())
    }

    fn set_aside_others(dir: &Dir, keep: &str, nonce: &str) -> Vec<String> {
        let Ok(found) = names(dir, SCAN_MAX) else {
            return Vec::new();
        };
        let mut aside = Vec::new();
        for name in found {
            if name == keep || !is_pack_version(dir, &name) {
                continue;
            }
            let to = format!("{ASIDE}{nonce}-{}", aside.len());
            match dir.rename(&name, dir, &to) {
                Ok(()) => aside.push(to),
                Err(err) => {
                    tracing::warn!(version = name, %err, "old data pack version not set aside")
                }
            }
        }
        aside
    }

    /// One plain name a set-aside or a removal makes (no separator).
    fn plain(name: &str, prefix: &str) -> bool {
        name.starts_with(prefix) && !name.contains(['/', '\\'])
    }

    pub(crate) fn place(
        root: &Path,
        plugin: &str,
        slot: &str,
        staging: &str,
        version: &str,
        nonce: &str,
    ) -> Result<Vec<String>, String> {
        if version_name(version.as_bytes()).is_none() {
            return Err(format!("{version:?} is not a version"));
        }
        let dir = slot_dir(root, plugin, slot).map_err(|e| e.to_string())?;
        let taken = |name: &str| !matches!(dir.symlink_metadata(name), Err(e) if e.kind() == ErrorKind::NotFound);
        let name = if taken(version) {
            let beside = format!("{}+{nonce}", &version[..version.len().min(32)]);
            if version_name(beside.as_bytes()).is_none() || taken(&beside) {
                return Err(format!("no free folder name for {version}"));
            }
            beside
        } else {
            version.to_string()
        };
        dir.rename(staging, &dir, &name)
            .map_err(|e| e.to_string())?;
        let pointer = format!(".current-{nonce}");
        let pointed = dir
            .write(&pointer, name.as_bytes())
            .and_then(|()| dir.rename(&pointer, &dir, "current"));
        if let Err(err) = pointed {
            let _ = dir.remove_file(&pointer);
            let _ = dir.rename(&name, &dir, staging);
            return Err(err.to_string());
        }
        Ok(set_aside_others(&dir, &name, nonce))
    }

    pub(crate) fn set_aside_stale(root: &Path, plugin: &str, slot: &str) -> Vec<String> {
        let Ok(dir) = slot_dir(root, plugin, slot) else {
            return Vec::new();
        };
        let Some(keep) = current_version(&dir) else {
            return Vec::new();
        };
        let nonce = format!("{}-s", &chimaera_core::generate_token()[..10]);
        set_aside_others(&dir, &keep, &nonce)
    }

    pub(crate) fn remove_aside(root: &Path, plugin: &str, slot: &str, aside: &[String]) {
        if aside.is_empty() {
            return;
        }
        let dir = match slot_dir(root, plugin, slot) {
            Ok(dir) => dir,
            Err(err) => {
                tracing::warn!(plugin, slot, %err, "old data pack versions not removed");
                return;
            }
        };
        for name in aside.iter().filter(|n| plain(n, ASIDE)) {
            if let Err(err) = remove_beneath(&dir, name) {
                tracing::warn!(plugin, slot, name, %err, "old data pack version not removed");
            }
        }
    }

    pub(crate) fn uninstall(
        root: &Path,
        plugin: &str,
        slot: &str,
    ) -> Result<Option<String>, String> {
        let dir = match plugin_dir(root, plugin) {
            Ok(dir) => dir,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.to_string()),
        };
        if !is_folder(&dir, slot) {
            return Ok(None);
        }
        let gone = format!("{GONE}{}", &chimaera_core::generate_token()[..12]);
        match dir.rename(slot, &dir, &gone) {
            Ok(()) => Ok(Some(gone)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    pub(crate) fn remove_gone(root: &Path, plugin: &str, gone: &str) -> Result<(), String> {
        if !plain(gone, GONE) {
            return Err(format!("{gone:?} is not a removed pack's folder"));
        }
        let dir = plugin_dir(root, plugin).map_err(|e| e.to_string())?;
        remove_beneath(&dir, gone).map_err(|e| e.to_string())
    }

    pub(crate) fn sweep_gone(root: &Path, plugin: &str) {
        let Ok(dir) = plugin_dir(root, plugin) else {
            return;
        };
        let Ok(found) = names(&dir, SCAN_MAX) else {
            return;
        };
        for name in found.iter().filter(|n| plain(n, GONE)) {
            if let Err(err) = remove_beneath(&dir, name) {
                tracing::warn!(plugin, name, %err, "removed data pack's files not removed");
            }
        }
    }
}

#[cfg(windows)]
pub(crate) use win::{place, remove_aside, remove_gone, set_aside_stale, sweep_gone, uninstall};

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn temp(label: &str) -> PathBuf {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-packs-{}-{label}-{}",
            std::process::id(),
            &chimaera_core::generate_token()[..8]
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn record(platform: &str, sha256: &str) -> Vec<u8> {
        serde_json::to_vec(&super::super::toolchain::Record {
            version: "1.0.0".into(),
            platform: platform.into(),
            sha256: sha256.into(),
            bytes: 5,
            bin: None,
            installed_ms: 1,
        })
        .unwrap()
    }

    /// `<root>/demo/icons+lucide/{current -> 1.0.0, 1.0.0/…}` as an install
    /// leaves it, with `svg/a.svg` and `index.json`.
    fn installed(label: &str) -> (Target, PathBuf) {
        let root = temp(label);
        let slot = root.join("demo").join("icons+lucide");
        let version = slot.join("1.0.0");
        std::fs::create_dir_all(version.join("svg")).unwrap();
        std::fs::write(version.join("svg/a.svg"), b"<svg/>").unwrap();
        std::fs::write(version.join("index.json"), b"0123456789").unwrap();
        std::fs::write(
            version.join(super::super::toolchain::RECORD),
            record("any", SHA),
        )
        .unwrap();
        // As an install leaves it: a link on Unix, a file naming the
        // version on Windows.
        #[cfg(unix)]
        std::os::unix::fs::symlink("1.0.0", slot.join("current")).unwrap();
        #[cfg(windows)]
        std::fs::write(slot.join("current"), "1.0.0").unwrap();
        let t = Target {
            root: root.clone(),
            plugin: "demo".into(),
            slot: "icons+lucide".into(),
            sha256: SHA.into(),
            name: "Lucide".into(),
        };
        (t, slot)
    }

    fn read_path(t: &Target, path: &str, offset: u64, cap: usize) -> Result<Vec<u8>, String> {
        read_blocking(t, &relative(path)?, offset, cap)
    }

    #[test]
    fn paths_are_plain_and_relative() {
        assert_eq!(relative("svg/a.svg").unwrap(), PathBuf::from("svg/a.svg"));
        assert_eq!(relative("index.json").unwrap(), PathBuf::from("index.json"));
        for (bad, why) in [
            ("", "is needed"),
            ("/etc/passwd", "never absolute"),
            ("../x", "`.`"),
            ("svg/../../x", "`.`"),
            ("./a", "`.`"),
            ("a/./b", "`.`"),
            (".chimaera-tool.json", "`.`"),
            ("svg/.hidden", "`.`"),
            ("a//b", "empty folder"),
            ("a/", "empty folder"),
            ("a\0b", "NUL"),
        ] {
            let err = relative(bad).unwrap_err();
            assert!(err.contains(why), "{bad:?}: {err}");
        }
        assert!(relative(&"a".repeat(PATH_MAX)).is_ok());
        assert!(relative(&"a".repeat(PATH_MAX + 1))
            .unwrap_err()
            .contains("at most"));
    }

    #[test]
    fn an_installed_pack_reads_by_offset_and_cap() {
        let (t, _) = installed("good");
        assert_eq!(read_path(&t, "svg/a.svg", 0, 100).unwrap(), b"<svg/>");
        assert_eq!(read_path(&t, "index.json", 3, 4).unwrap(), b"3456");
        // Past the end: nothing, not an error.
        assert_eq!(read_path(&t, "index.json", 10, 4).unwrap(), b"");
        assert_eq!(read_path(&t, "index.json", u64::MAX / 2, 4).unwrap(), b"");
        assert_eq!(read_path(&t, "index.json", u64::MAX, 4).unwrap(), b"");
        // A folder, a missing file, the record: refused.
        assert!(read_path(&t, "svg", 0, 4)
            .unwrap_err()
            .contains("not a regular file"));
        assert!(read_path(&t, "svg/b.svg", 0, 4)
            .unwrap_err()
            .contains("no such file in Lucide"));
        assert!(read_path(&t, ".chimaera-tool.json", 0, 4).is_err());
    }

    #[test]
    fn the_cap_is_clamped() {
        assert_eq!(clamp(10), 10);
        assert_eq!(clamp(u32::MAX), READ_MAX);
        let (t, slot) = installed("clamp");
        std::fs::write(slot.join("1.0.0/big.bin"), vec![7u8; READ_MAX + 10]).unwrap();
        assert_eq!(
            read_path(&t, "big.bin", 0, clamp(u32::MAX)).unwrap().len(),
            READ_MAX
        );
    }

    // Symlinks need privileges on Windows.
    #[cfg(unix)]
    #[test]
    fn a_planted_link_is_refused_at_every_component() {
        let outside = temp("outside");
        std::fs::write(outside.join("secret"), b"secret").unwrap();
        std::fs::create_dir_all(outside.join("1.0.0")).unwrap();
        std::fs::write(outside.join("1.0.0/secret"), b"secret").unwrap();
        std::fs::write(
            outside.join("1.0.0").join(super::super::toolchain::RECORD),
            record("any", SHA),
        )
        .unwrap();

        // `current` pointing outside: an absolute path, or `..`.
        for target in [
            outside.join("1.0.0").to_string_lossy().into_owned(),
            "../../../outside".into(),
            "..".into(),
            ".hidden".into(),
            "current".into(),
        ] {
            let (t, slot) = installed("current-out");
            std::fs::remove_file(slot.join("current")).unwrap();
            std::os::unix::fs::symlink(&target, slot.join("current")).unwrap();
            let err = read_path(&t, "svg/a.svg", 0, 10).unwrap_err();
            assert!(err.contains("not one chimaera made"), "{target}: {err}");
        }

        // The version folder is a link (to a copy outside with a good
        // record): never opened through it.
        let (t, slot) = installed("version-link");
        std::fs::remove_dir_all(slot.join("1.0.0")).unwrap();
        std::os::unix::fs::symlink(outside.join("1.0.0"), slot.join("1.0.0")).unwrap();
        let err = read_path(&t, "secret", 0, 10).unwrap_err();
        assert!(err.contains("not one chimaera made"), "{err}");

        // The slot itself is a link.
        let (t, slot) = installed("slot-link");
        let moved = slot.with_file_name("elsewhere");
        std::fs::rename(&slot, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &slot).unwrap();
        let err = read_path(&t, "svg/a.svg", 0, 10).unwrap_err();
        assert!(err.contains("not one chimaera made"), "{err}");

        // Links inside the pack: a file, and a folder on the way.
        let (t, slot) = installed("inside-link");
        let version = slot.join("1.0.0");
        std::os::unix::fs::symlink(outside.join("secret"), version.join("leak")).unwrap();
        std::os::unix::fs::symlink(&outside, version.join("dir")).unwrap();
        std::os::unix::fs::symlink("svg/a.svg", version.join("alias")).unwrap();
        for path in ["leak", "dir/secret", "alias"] {
            let err = read_path(&t, path, 0, 10).unwrap_err();
            assert!(err.contains("never followed"), "{path}: {err}");
        }
        // A hard link planted inside the pack to a file outside it.
        let (t, slot) = installed("hard-link");
        std::fs::hard_link(outside.join("secret"), slot.join("1.0.0/hard")).unwrap();
        let err = read_path(&t, "hard", 0, 10).unwrap_err();
        assert!(err.contains("a hard link"), "{err}");
        // A record that is a link isn't the record.
        let (t, slot) = installed("record-link");
        let rec = slot.join("1.0.0").join(super::super::toolchain::RECORD);
        std::fs::remove_file(&rec).unwrap();
        std::os::unix::fs::symlink(
            outside.join("1.0.0").join(super::super::toolchain::RECORD),
            &rec,
        )
        .unwrap();
        assert!(read_path(&t, "svg/a.svg", 0, 10)
            .unwrap_err()
            .contains("not one chimaera made"));
    }

    /// Every platform, Windows included (its link count comes from the open
    /// file's handle): a hard link planted in the pack is never read.
    #[test]
    fn a_planted_hard_link_is_never_read() {
        let outside = temp("hard-outside");
        std::fs::write(outside.join("secret"), b"secret").unwrap();
        let (t, slot) = installed("hard-any");
        std::fs::hard_link(outside.join("secret"), slot.join("1.0.0/hard")).unwrap();
        let err = read_path(&t, "hard", 0, 10).unwrap_err();
        assert!(err.contains("a hard link"), "{err}");
        assert_eq!(read_path(&t, "svg/a.svg", 0, 100).unwrap(), b"<svg/>");
    }

    /// Windows: junctions need no privilege, so the link cases run here as
    /// junctions. Reads refuse one at every component; removals take the
    /// junction itself and never what it points at, and stay in the slot.
    #[cfg(windows)]
    #[test]
    fn windows_never_reads_or_removes_through_a_junction() {
        let outside = temp("junction-outside");
        std::fs::create_dir_all(outside.join("deep")).unwrap();
        std::fs::write(outside.join("deep/keep"), b"x").unwrap();
        std::fs::create_dir_all(outside.join("1.0.0")).unwrap();
        std::fs::write(outside.join("1.0.0/secret"), b"secret").unwrap();
        std::fs::write(
            outside.join("1.0.0").join(super::super::toolchain::RECORD),
            record("any", SHA),
        )
        .unwrap();

        // The version folder, the slot, and a folder in the pack.
        let (t, slot) = installed("version-junction");
        std::fs::remove_dir_all(slot.join("1.0.0")).unwrap();
        junction::create(outside.join("1.0.0"), slot.join("1.0.0")).unwrap();
        let err = read_path(&t, "secret", 0, 10).unwrap_err();
        assert!(err.contains("not one chimaera made"), "{err}");
        let (t, slot) = installed("slot-junction");
        let moved = slot.with_file_name("elsewhere");
        std::fs::rename(&slot, &moved).unwrap();
        junction::create(&moved, &slot).unwrap();
        let err = read_path(&t, "svg/a.svg", 0, 10).unwrap_err();
        assert!(err.contains("not one chimaera made"), "{err}");
        let (t, slot) = installed("inside-junction");
        junction::create(outside.join("deep"), slot.join("1.0.0/dir")).unwrap();
        assert!(read_path(&t, "dir/keep", 0, 10).is_err());
        assert!(read_path(&t, "dir", 0, 10).is_err());

        // A set-aside version with a junction planted in it; many entries,
        // so the listing is read in batches.
        let (t, slot) = installed("remove-junction");
        let old = slot.join(".old-n6");
        std::fs::create_dir_all(old.join("a/b/c")).unwrap();
        for i in 0..(REMOVE_BATCH + 10) {
            std::fs::write(old.join(format!("a/f{i}")), b"x").unwrap();
        }
        junction::create(&outside, old.join("a/b/out")).unwrap();
        remove_aside(
            &t.root,
            &t.plugin,
            &t.slot,
            &[
                "1.0.0".to_string(),
                "current".to_string(),
                "../icons+lucide".to_string(),
                ".old-x/../1.0.0".to_string(),
                r".old-x\..\1.0.0".to_string(),
                ".old-n6".to_string(),
                ".old-gone".to_string(),
            ],
        );
        assert_eq!(listing(&slot), ["1.0.0", "current"]);
        assert!(
            outside.join("deep/keep").exists(),
            "a junction is removed itself"
        );
        // A set-aside name that is itself a junction.
        junction::create(&outside, slot.join(".old-link")).unwrap();
        remove_aside(&t.root, &t.plugin, &t.slot, &[".old-link".to_string()]);
        assert_eq!(listing(&slot), ["1.0.0", "current"]);
        assert!(outside.join("deep/keep").exists());
        // Deeper than an install makes: refused, not followed down.
        let mut deep = slot.join(".old-deep");
        for _ in 0..(TREE_DEPTH_MAX + 2) {
            deep.push("d");
        }
        std::fs::create_dir_all(&deep).unwrap();
        remove_aside(&t.root, &t.plugin, &t.slot, &[".old-deep".to_string()]);
        assert!(slot.join(".old-deep").exists());
        std::fs::remove_dir_all(slot.join(".old-deep")).unwrap();
        // Remove: the whole slot goes, a junction in it as itself.
        junction::create(&outside, slot.join("1.0.0/out")).unwrap();
        let gone = uninstall(&t.root, &t.plugin, &t.slot).unwrap().unwrap();
        assert!(!slot.exists(), "one rename takes the slot");
        remove_gone(&t.root, &t.plugin, &gone).unwrap();
        assert_eq!(listing(&t.root.join("demo")), Vec::<String>::new());
        assert!(outside.join("deep/keep").exists());
    }

    #[test]
    fn only_the_declared_copy_is_read() {
        // An update changed the pack: the old copy's record names another
        // sha256.
        let (mut t, _) = installed("stale");
        t.sha256 = "f".repeat(64);
        let err = read_path(&t, "svg/a.svg", 0, 10).unwrap_err();
        assert!(err.contains("now declares"), "{err}");
        // A record for a program artifact isn't a pack's.
        let (t, slot) = installed("platform");
        std::fs::write(
            slot.join("1.0.0").join(super::super::toolchain::RECORD),
            record("linux-x86_64", SHA),
        )
        .unwrap();
        assert!(read_path(&t, "svg/a.svg", 0, 10)
            .unwrap_err()
            .contains("now declares"));
        // A record that isn't one: refused.
        std::fs::write(
            slot.join("1.0.0").join(super::super::toolchain::RECORD),
            b"{not json",
        )
        .unwrap();
        assert!(read_path(&t, "svg/a.svg", 0, 10)
            .unwrap_err()
            .contains("not one chimaera made"));
        // Nothing installed at all.
        let root = temp("none");
        let t = Target {
            root,
            plugin: "demo".into(),
            slot: "icons+lucide".into(),
            sha256: SHA.into(),
            name: "Lucide".into(),
        };
        assert!(read_path(&t, "svg/a.svg", 0, 10)
            .unwrap_err()
            .contains("is not installed"));
    }

    #[test]
    fn reads_are_counted_per_plugin_and_workspace() {
        let reads = PackReads::default();
        let now = Instant::now();
        for _ in 0..READS_PER_MINUTE {
            reads.take_at("p", "w", now).unwrap();
        }
        let err = reads.take_at("p", "w", now).unwrap_err();
        assert!(err.contains("600 a minute"), "{err}");
        // Another workspace, another plugin: their own windows.
        reads.take_at("p", "other", now).unwrap();
        reads.take_at("q", "w", now).unwrap();
        // A minute later, the window has moved on.
        reads.take_at("p", "w", now + WINDOW).unwrap();
    }

    #[tokio::test]
    async fn at_most_two_reads_at_once() {
        let reads = PackReads::default();
        let a = reads.reader(Duration::from_millis(10)).await.unwrap();
        let _b = reads.reader(Duration::from_millis(10)).await.unwrap();
        let err = reads.reader(Duration::from_millis(10)).await.unwrap_err();
        assert!(err.contains("still running"), "{err}");
        drop(a);
        let _c = reads.reader(Duration::from_millis(10)).await.unwrap();
    }

    /// A version's folder in `slot` with one file and a record of `platform`.
    fn plant(slot: &Path, version: &str, platform: Option<&str>) {
        let dir = slot.join(version);
        std::fs::create_dir_all(dir.join("svg")).unwrap();
        std::fs::write(dir.join("svg/a.svg"), version.as_bytes()).unwrap();
        if let Some(platform) = platform {
            std::fs::write(
                dir.join(super::super::toolchain::RECORD),
                record(platform, SHA),
            )
            .unwrap();
        }
    }

    fn listing(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_placed_version_is_the_only_one_left() {
        let (t, slot) = installed("place");
        plant(&slot, "0.9.0", Some("any"));
        plant(&slot, ".unpack-n1", Some("any"));
        let aside = place(&t.root, &t.plugin, &t.slot, ".unpack-n1", "2.0.0", "n1").unwrap();
        // Renames only so far: both old versions are out of reach, not gone.
        assert_eq!(aside.len(), 2, "{aside:?}");
        assert!(aside.iter().all(|n| n.starts_with(".old-n1-")), "{aside:?}");
        assert_eq!(current_of(&slot), "2.0.0");
        assert_eq!(listing(&slot).len(), 4);
        assert_eq!(read_path(&t, "svg/a.svg", 0, 100).unwrap(), b".unpack-n1");
        remove_aside(&t.root, &t.plugin, &t.slot, &aside);
        assert_eq!(listing(&slot), ["2.0.0", "current"]);
    }

    #[test]
    fn a_reinstall_of_the_same_version_replaces_it() {
        let (t, slot) = installed("replace");
        plant(&slot, ".unpack-n2", Some("any"));
        let aside = place(&t.root, &t.plugin, &t.slot, ".unpack-n2", "1.0.0", "n2").unwrap();
        // The new copy took a name of its own, so `current` moved in one
        // step from one whole folder to another; the old copy is aside.
        assert_eq!(aside, [".old-n2-0"]);
        assert_eq!(current_of(&slot), "1.0.0+n2");
        assert_eq!(read_path(&t, "svg/a.svg", 0, 100).unwrap(), b".unpack-n2");
        remove_aside(&t.root, &t.plugin, &t.slot, &aside);
        assert_eq!(listing(&slot), ["1.0.0+n2", "current"]);
        // Installed once more, the version's own name is free again.
        plant(&slot, ".unpack-n3", Some("any"));
        let aside = place(&t.root, &t.plugin, &t.slot, ".unpack-n3", "1.0.0", "n3").unwrap();
        remove_aside(&t.root, &t.plugin, &t.slot, &aside);
        assert_eq!(listing(&slot), ["1.0.0", "current"]);
        assert_eq!(read_path(&t, "svg/a.svg", 0, 100).unwrap(), b".unpack-n3");
        // The longest version there is still gets a name beside itself.
        let long = "9".repeat(64);
        plant(&slot, ".unpack-n4", Some("any"));
        let aside = place(&t.root, &t.plugin, &t.slot, ".unpack-n4", &long, "n4").unwrap();
        remove_aside(&t.root, &t.plugin, &t.slot, &aside);
        plant(&slot, ".unpack-n5", Some("any"));
        let aside = place(&t.root, &t.plugin, &t.slot, ".unpack-n5", &long, "n5").unwrap();
        remove_aside(&t.root, &t.plugin, &t.slot, &aside);
        assert_eq!(
            listing(&slot),
            [format!("{}+n5", "9".repeat(32)), "current".into()]
        );
    }

    /// What `current` names, as each platform's install writes it.
    fn current_of(slot: &Path) -> String {
        #[cfg(unix)]
        let name = std::fs::read_link(slot.join("current"))
            .unwrap()
            .to_string_lossy()
            .into_owned();
        #[cfg(windows)]
        let name = std::fs::read_to_string(slot.join("current")).unwrap();
        name
    }

    /// An update, a stale sweep and a removal, with no link anywhere: the
    /// steps every platform takes (Unix by descriptor, Windows through
    /// cap-std).
    #[test]
    fn a_pack_keeps_one_version_and_goes_in_one_step() {
        let (t, slot) = installed("lifecycle");
        let unpacked = |name: &str, version: &str| {
            let dir = slot.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let mut r = record("any", SHA);
            let mut v: serde_json::Value = serde_json::from_slice(&r).unwrap();
            v["version"] = version.into();
            r = serde_json::to_vec(&v).unwrap();
            std::fs::write(dir.join(super::super::toolchain::RECORD), r).unwrap();
        };
        unpacked(".unpack-a", "2.0.0");
        let aside = place(&t.root, &t.plugin, &t.slot, ".unpack-a", "2.0.0", "n1").unwrap();
        assert_eq!(current_of(&slot), "2.0.0");
        assert_eq!(aside.len(), 1, "{aside:?}");
        assert!(!slot.join("1.0.0").exists());
        remove_aside(&t.root, &t.plugin, &t.slot, &aside);
        assert!(!slot.join(&aside[0]).exists());
        // A reinstall of the same version goes in beside it.
        unpacked(".unpack-b", "2.0.0");
        let aside = place(&t.root, &t.plugin, &t.slot, ".unpack-b", "2.0.0", "n2").unwrap();
        assert_eq!(current_of(&slot), "2.0.0+n2");
        remove_aside(&t.root, &t.plugin, &t.slot, &aside);
        // A version left beside current (an older daemon's update) is swept.
        unpacked("1.5.0", "1.5.0");
        let stale = set_aside_stale(&t.root, &t.plugin, &t.slot);
        assert_eq!(stale.len(), 1, "{stale:?}");
        remove_aside(&t.root, &t.plugin, &t.slot, &stale);
        assert!(!slot.join("1.5.0").exists());
        // Remove: the slot goes in one rename, its files after.
        let gone = uninstall(&t.root, &t.plugin, &t.slot).unwrap().unwrap();
        assert!(!slot.exists());
        remove_gone(&t.root, &t.plugin, &gone).unwrap();
        assert!(!t.root.join("demo").join(&gone).exists());
        assert!(uninstall(&t.root, &t.plugin, &t.slot).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&t.root);
    }

    // Makes or plants links (privileged on Windows).
    #[cfg(unix)]
    #[test]
    fn a_failed_place_leaves_the_old_version_current() {
        let (t, slot) = installed("place-fails");
        let before = listing(&slot);
        // Nothing unpacked under that name: a new version, then the same one.
        assert!(place(&t.root, &t.plugin, &t.slot, ".unpack-none", "2.0.0", "n3").is_err());
        assert!(place(&t.root, &t.plugin, &t.slot, ".unpack-none", "1.0.0", "n3").is_err());
        assert_eq!(listing(&slot), before);
        // `current` can't be made: a folder is where its link would go.
        plant(&slot, ".unpack-n4", Some("any"));
        std::fs::remove_file(slot.join("current")).unwrap();
        std::fs::create_dir_all(slot.join("current/x")).unwrap();
        assert!(place(&t.root, &t.plugin, &t.slot, ".unpack-n4", "2.0.0", "n4").is_err());
        assert!(slot.join(".unpack-n4/svg/a.svg").exists(), "put back");
        assert!(!slot.join("2.0.0").exists());
        std::fs::remove_dir_all(slot.join("current")).unwrap();
        std::fs::remove_dir_all(slot.join(".unpack-n4")).unwrap();
        std::os::unix::fs::symlink("1.0.0", slot.join("current")).unwrap();
        assert_eq!(listing(&slot), before);
        assert_eq!(read_path(&t, "svg/a.svg", 0, 100).unwrap(), b"<svg/>");
        // A name that is not a version is refused before anything moves.
        for bad in ["current", ".hidden", "a/b", ""] {
            assert!(place(&t.root, &t.plugin, &t.slot, ".unpack-none", bad, "n5").is_err());
        }
        assert_eq!(listing(&slot), before);
    }

    // Makes or plants links (privileged on Windows).
    #[cfg(unix)]
    #[test]
    fn only_a_packs_own_old_versions_are_swept() {
        let (t, slot) = installed("stale");
        let outside = temp("stale-outside");
        plant(&outside, "9.9.9", Some("any"));
        // Two old versions of the pack, as an earlier update left them.
        plant(&slot, "0.8.0", Some("any"));
        plant(&slot, "0.9.0", Some("any"));
        // Not a pack's version: no record, a program tool's record, a file
        // with a version's name, a link to a pack's version elsewhere, a
        // dot-name.
        plant(&slot, "notes", None);
        plant(&slot, "0.7.0", Some("linux-x86_64"));
        std::fs::write(slot.join("0.6.0"), b"a file").unwrap();
        std::os::unix::fs::symlink(outside.join("9.9.9"), slot.join("0.5.0")).unwrap();
        plant(&slot, ".keep", Some("any"));
        let aside = set_aside_stale(&t.root, &t.plugin, &t.slot);
        assert_eq!(aside.len(), 2, "{aside:?}");
        remove_aside(&t.root, &t.plugin, &t.slot, &aside);
        assert_eq!(
            listing(&slot),
            [".keep", "0.5.0", "0.6.0", "0.7.0", "1.0.0", "current", "notes"]
        );
        assert!(outside.join("9.9.9/svg/a.svg").exists());
        assert_eq!(read_path(&t, "svg/a.svg", 0, 100).unwrap(), b"<svg/>");
        // Swept again: nothing more to take.
        assert!(set_aside_stale(&t.root, &t.plugin, &t.slot).is_empty());
    }

    // Makes or plants links (privileged on Windows).
    #[cfg(unix)]
    #[test]
    fn nothing_is_swept_without_a_current_version() {
        let (t, slot) = installed("stale-nocurrent");
        plant(&slot, "0.9.0", Some("any"));
        let before = listing(&slot);
        // `current` names something that is not a pack's version.
        for target in ["nowhere", "../1.0.0", ".keep"] {
            std::fs::remove_file(slot.join("current")).unwrap();
            std::os::unix::fs::symlink(target, slot.join("current")).unwrap();
            assert!(set_aside_stale(&t.root, &t.plugin, &t.slot).is_empty());
        }
        std::fs::remove_file(slot.join("current")).unwrap();
        assert!(set_aside_stale(&t.root, &t.plugin, &t.slot).is_empty());
        std::os::unix::fs::symlink("1.0.0", slot.join("current")).unwrap();
        assert_eq!(listing(&slot), before);
        // No slot, no plugin folder, and a slot that is a link elsewhere.
        assert!(set_aside_stale(&t.root, &t.plugin, "icons+none").is_empty());
        assert!(set_aside_stale(&t.root, "nobody", &t.slot).is_empty());
        std::os::unix::fs::symlink(&slot, t.root.join("demo/icons+link")).unwrap();
        assert!(set_aside_stale(&t.root, &t.plugin, "icons+link").is_empty());
        assert_eq!(listing(&slot), before);
    }

    // Makes or plants links (privileged on Windows).
    #[cfg(unix)]
    #[test]
    fn a_removal_never_follows_a_link_or_leaves_the_slot() {
        let (t, slot) = installed("remove");
        let outside = temp("remove-outside");
        std::fs::create_dir_all(outside.join("deep")).unwrap();
        std::fs::write(outside.join("deep/keep"), b"x").unwrap();
        // A set-aside version with links planted in it, to a folder and to
        // a file outside; many entries, so the listing is read in batches.
        let old = slot.join(".old-n6");
        std::fs::create_dir_all(old.join("a/b/c")).unwrap();
        for i in 0..(REMOVE_BATCH + 10) {
            std::fs::write(old.join(format!("a/f{i}")), b"x").unwrap();
        }
        std::os::unix::fs::symlink(&outside, old.join("a/b/out")).unwrap();
        std::os::unix::fs::symlink(outside.join("deep/keep"), old.join("a/b/c/file")).unwrap();
        // Names a set-aside never makes are not touched.
        remove_aside(
            &t.root,
            &t.plugin,
            &t.slot,
            &[
                "1.0.0".to_string(),
                "current".to_string(),
                "../icons+lucide".to_string(),
                ".old-x/../1.0.0".to_string(),
                ".old-n6".to_string(),
                ".old-gone".to_string(),
            ],
        );
        assert_eq!(listing(&slot), ["1.0.0", "current"]);
        assert!(outside.join("deep/keep").exists(), "a link is unlinked");
        // A set-aside name that is itself a link: the link goes, not its target.
        std::os::unix::fs::symlink(&outside, slot.join(".old-link")).unwrap();
        remove_aside(&t.root, &t.plugin, &t.slot, &[".old-link".to_string()]);
        assert_eq!(listing(&slot), ["1.0.0", "current"]);
        assert!(outside.join("deep/keep").exists());
        // Deeper than an install makes: refused, not followed down.
        let mut deep = slot.join(".old-deep");
        for _ in 0..(TREE_DEPTH_MAX + 2) {
            deep.push("d");
        }
        std::fs::create_dir_all(&deep).unwrap();
        remove_aside(&t.root, &t.plugin, &t.slot, &[".old-deep".to_string()]);
        assert!(slot.join(".old-deep").exists());
        std::fs::remove_dir_all(slot.join(".old-deep")).unwrap();
    }

    // Makes or plants links (privileged on Windows).
    #[cfg(unix)]
    #[test]
    fn a_removed_pack_loses_every_version_in_one_step() {
        let (t, slot) = installed("uninstall");
        plant(&slot, "0.9.0", Some("any"));
        plant(&slot, "notes", None);
        // As deep as an install can make a pack.
        let mut deep = slot.join("1.0.0");
        for _ in 0..(super::super::toolchain::PACK_DEPTH_MAX - 1) {
            deep.push("d");
        }
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("f"), b"x").unwrap();
        let plugin = t.root.join("demo");
        plant(&plugin.join("icons+other"), "1.0.0", Some("any"));

        let gone = uninstall(&t.root, &t.plugin, &t.slot).unwrap().unwrap();
        assert!(gone.starts_with(GONE), "{gone}");
        // One rename: every read is told so at once, with every file still
        // on disk under a name nothing leads to.
        assert!(!slot.exists());
        assert!(read_path(&t, "svg/a.svg", 0, 100)
            .unwrap_err()
            .contains("is not installed"));
        assert_eq!(listing(&plugin), [gone.as_str(), "icons+other"]);
        assert_eq!(
            listing(&plugin.join(&gone)),
            ["0.9.0", "1.0.0", "current", "notes"]
        );
        // Only a name `uninstall` makes is removed.
        for bad in ["icons+other", "../demo", ".gone-x/../icons+other", ""] {
            assert!(remove_gone(&t.root, &t.plugin, bad).is_err(), "{bad}");
        }
        remove_gone(&t.root, &t.plugin, &gone).unwrap();
        assert_eq!(listing(&plugin), ["icons+other"]);
        // Nothing there: nothing removed, and no error.
        assert_eq!(uninstall(&t.root, &t.plugin, &t.slot).unwrap(), None);
        assert_eq!(uninstall(&t.root, "nobody", &t.slot).unwrap(), None);
        remove_gone(&t.root, &t.plugin, ".gone-nothing").unwrap();
        // A link where the slot would be is not a slot: left, and its
        // target untouched.
        let outside = temp("uninstall-outside");
        plant(&outside, "1.0.0", Some("any"));
        std::os::unix::fs::symlink("1.0.0", outside.join("current")).unwrap();
        std::os::unix::fs::symlink(&outside, plugin.join("icons+lucide")).unwrap();
        assert_eq!(uninstall(&t.root, &t.plugin, &t.slot).unwrap(), None);
        assert!(plugin.join("icons+lucide").is_symlink());
        assert_eq!(listing(&outside), ["1.0.0", "current"]);
    }

    // Makes or plants links (privileged on Windows).
    #[cfg(unix)]
    #[test]
    fn a_removal_cut_short_is_finished_by_the_next_sweep() {
        let (t, slot) = installed("gone");
        let plugin = t.root.join("demo");
        let outside = temp("gone-outside");
        std::fs::write(outside.join("keep"), b"x").unwrap();
        // What a daemon stopped mid-removal leaves, twice; a link under
        // that name; and what is not a removed pack's.
        plant(&plugin.join(".gone-abc"), "1.0.0", Some("any"));
        plant(&plugin.join(".gone-def"), "2.0.0", Some("any"));
        std::os::unix::fs::symlink(&outside, plugin.join(".gone-link")).unwrap();
        plant(&plugin.join(".kept"), "1.0.0", Some("any"));
        plant(&plugin.join("jq"), "1.7", Some("linux-x86_64"));
        sweep_gone(&t.root, &t.plugin);
        assert_eq!(listing(&plugin), [".kept", "icons+lucide", "jq"]);
        assert!(outside.join("keep").exists(), "a link is unlinked");
        assert_eq!(listing(&slot), ["1.0.0", "current"]);
        assert_eq!(read_path(&t, "svg/a.svg", 0, 100).unwrap(), b"<svg/>");
        // No such plugin folder: nothing to do.
        sweep_gone(&t.root, "nobody");
    }

    #[test]
    fn a_removal_and_a_sweep_may_meet_on_one_name() {
        let (t, slot) = installed("meet");
        let plugin = t.root.join("demo");
        for round in 0..4 {
            let gone = format!(".gone-meet{round}");
            for d in 0..24 {
                let dir = plugin.join(&gone).join(format!("d{d}/e"));
                std::fs::create_dir_all(&dir).unwrap();
                for f in 0..24 {
                    std::fs::write(dir.join(format!("f{f}")), b"x").unwrap();
                }
            }
            // Both at once on the same folder: neither may leave it for
            // good, and whatever one could not finish the next sweep takes.
            std::thread::scope(|s| {
                s.spawn(|| {
                    let _ = remove_gone(&t.root, &t.plugin, &gone);
                });
                s.spawn(|| sweep_gone(&t.root, &t.plugin));
            });
            sweep_gone(&t.root, &t.plugin);
            assert_eq!(listing(&plugin), ["icons+lucide"], "round {round}");
        }
        assert_eq!(listing(&slot), ["1.0.0", "current"]);
    }

    #[tokio::test]
    async fn a_pack_is_changed_only_when_no_read_is_inside() {
        let reads = PackReads::default();
        let wait = Duration::from_millis(20);
        // A read inside: nobody has the pack alone, other reads come in.
        let reading = reads.shared("p", "icons+a", wait).await.unwrap();
        assert!(reads.alone_now("p", "icons+a").is_none());
        let also = reads.shared("p", "icons+a", wait).await.unwrap();
        // Another pack is its own.
        let other = reads.alone_now("p", "icons+b").unwrap();
        drop((reading, also, other));
        // Alone: a read waits, and gives up in its own time.
        let alone = reads.alone("p", "icons+a").await.unwrap();
        assert!(reads.shared("p", "icons+a", wait).await.is_none());
        assert!(reads.alone_now("p", "icons+a").is_none());
        drop(alone);
        assert!(reads.shared("p", "icons+a", wait).await.is_some());
        // Gates nobody holds are not kept.
        let _ = reads.gate("p", "icons+c");
        assert_eq!(crate::lock(&reads.gates).len(), 1);
    }
}
