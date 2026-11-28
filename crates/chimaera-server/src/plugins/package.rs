//! Package reads and writes for plugins (API 0.5): the engine behind the
//! `platform` imports `package-read` and `package-write` (an Office file,
//! read and changed part by part through `fs/zip_splice.rs`), and the
//! helpers `held` / `watch-hold` share (`holds.rs` decides holds).
//!
//! - **Access.** A read needs `[access] files = "read"`. A write needs a
//!   `writes` pattern matching the target as written
//!   (`capabilities::may_write`) and a target extension in
//!   `capabilities::WRITE_EXTENSIONS`. A workspace `source` or a
//!   `part-source::file` needs files read; `output:` names resolve in the
//!   plugin's own output folder.
//! - **Confinement.** Paths are workspace-relative, `..` and absolute
//!   refused, and no component may be a symlink: every component is opened
//!   `O_NOFOLLOW` from the workspace root's descriptor
//!   (`download::open_beneath`). The write goes through the parent's
//!   descriptor: the temp is created there with
//!   `openat(O_CREAT|O_EXCL|O_NOFOLLOW)`, renamed with `renameat` within that
//!   same descriptor, and the directory is fsynced. A directory swapped for a
//!   symlink after the call began cannot redirect it. The target must be a
//!   regular file with one link: a rename would split a hard link from its
//!   other names. The temp is a dot-name with a random suffix, born with the
//!   target's mode (0644 for a new file), and removed on every failure
//!   (`TempAt`).
//! - **Never over a newer version.** The target is hashed through the
//!   descriptor the splice reads; a hash other than `expect` answers
//!   `changed` with the hash on disk. After the temp is written and synced,
//!   the target is opened again by name in the parent's descriptor and
//!   `fstat`ed as late as possible: a different inode, size, mtime or ctime
//!   is re-hashed, and the write goes ahead only when the bytes are still
//!   the ones it was told about. A new file is renamed with
//!   `RENAME_NOREPLACE` (`renameatx_np(RENAME_EXCL)` on macOS), so one that
//!   appeared meanwhile is never replaced; a filesystem without that flag
//!   (some NFS servers) falls back to the late check and a plain rename.
//!   **The race that remains:** for an existing file, a writer that replaces
//!   it between that last check and `renameat` (microseconds) loses its
//!   version. POSIX has no compare-and-rename, and Linux
//!   `renameat2(RENAME_EXCHANGE)` cannot close it either: exchanging puts
//!   the new file in place first, and the version swapped out can only be
//!   judged afterwards, when readers may already have seen the new one.
//!   Package writes are serialized daemon-wide (`Writes::writer`), so two
//!   plugin writes never interleave on one file.
//! - **What may be written.** A zip `zip_splice::read_archive` accepts, with
//!   `[Content_Types].xml`; never a CFB file (an encrypted or legacy Office
//!   file), a macro-enabled package or Strict Open XML, and never an edit
//!   that would make one (a `vbaProject.bin` part, or new content types or
//!   root relationships that say so). The parts those checks read are read
//!   whole, at most `CHECKED_PART_MAX` each.
//! - **Caps.** The package ≤ `fs::MAX_PACKAGE_BYTES`, ≤
//!   `zip_splice::MAX_EDITED_ENTRIES` parts per edit, ≤ `WRITE_BYTES_MAX` of
//!   part bytes in memory per write (a write's bytes and their deflated
//!   copies are held at once, and the daemon targets ~150 MB RSS); larger
//!   parts come as `file` / `output` sources and stream. A read returns ≤
//!   `READ_CAP` bytes, lists ≤ `PARTS_LISTED_MAX` parts and names ≤
//!   `PARTS_NAMED_MAX`; a part is inflated no further than its declared size.
//!   Per (plugin, workspace): ≤ `WRITES_PER_MINUTE` writes and ≤
//!   `READS_PER_MINUTE` reads.
//! - **Off the reactor.** Every byte of file work runs on the blocking pool
//!   behind `fs::FILESYSTEM_WORK`, inside `HostState::host_work`, so hashing
//!   and splicing a large deck spends no guest budget. A write runs as its
//!   own task: a caller abandoned mid-write still gets its write recorded,
//!   announced and logged.
//! - **After a write** it lands like any outside write: `git::mark_path_dirty`
//!   (git status, plugin file events, and the `fs_touched` broadcast that
//!   makes `/ws/events` clients watching the file re-stat it, so an open
//!   viewer reloads), then one activity entry (`kind: "package-write"`). A
//!   write over a held file says so there: the notice feed is session-scoped
//!   and its kinds are wire, so the Activity dialog is that write's surface.

use std::collections::{HashMap, VecDeque};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rustix::fs::{AtFlags, Mode, OFlags, RenameFlags};
use serde_json::{json, Value};

use super::holds::HoldBy;
use super::runtime::wit;
use super::Manifest;
use crate::fs::zip_splice::{self, EntryData, EntryEdit, SpliceError};
use crate::fs::MAX_PACKAGE_BYTES;
use crate::AppState;

/// What one `package-read` returns in all.
pub(super) const READ_CAP: usize = 8 << 20;
/// Parts a package may have for `package-read` to list it.
const PARTS_LISTED_MAX: usize = 4096;
/// Their names together: the list crosses into the guest's memory.
const PART_NAMES_BYTES_MAX: usize = 1 << 20;
/// Parts one `package-read` may name.
const PARTS_NAMED_MAX: usize = 64;
/// Part bytes one `package-write` may carry in memory: stricter than
/// `zip_splice::MAX_EDIT_BYTES`, since a plugin write also holds the guest's
/// copy until the call returns.
pub(super) const WRITE_BYTES_MAX: usize = 16 << 20;
/// A part read whole to check what a package is (its content types, its
/// root relationships), or new bytes for one.
const CHECKED_PART_MAX: usize = 1 << 20;
/// The activity note, in characters.
const NOTE_MAX: usize = 200;
const WRITES_PER_MINUTE: usize = 30;
const READS_PER_MINUTE: usize = 600;
const WINDOW: Duration = Duration::from_secs(60);
/// File hashes remembered for reads.
const HASHES_KEPT: usize = 64;
/// Host time a read and a write may take beyond the guest's budget
/// (`HostState::host_work`).
pub(super) const READ_GRANT: Duration = Duration::from_secs(30);
pub(super) const WRITE_GRANT: Duration = Duration::from_secs(90);
/// How long a write waits for the one before it.
const WRITER_WAIT: Duration = Duration::from_secs(30);
/// The activity entry stays under `activity`'s 4 KiB.
const ACTIVITY_NAMES: usize = 16;
const ACTIVITY_NAME_MAX: usize = 120;
const ACTIVITY_PATH_MAX: usize = 512;
/// A compound file (OLE2/CFB): an encrypted Office Open XML file, or a
/// legacy `.ppt` / `.doc` / `.xls`.
const CFB_MAGIC: [u8; 4] = [0xD0, 0xCF, 0x11, 0xE0];
const CONTENT_TYPES: &str = "[Content_Types].xml";
const ROOT_RELS: &str = "_rels/.rels";

/// A file version as `fstat` tells it: (device, inode, size, mtime ns,
/// ctime ns).
type FileKey = (u64, u64, u64, i128, i128);

fn file_key(meta: &std::fs::Metadata) -> FileKey {
    let ns = |s: i64, n: i64| i128::from(s) * 1_000_000_000 + i128::from(n);
    (
        meta.dev(),
        meta.ino(),
        meta.len(),
        ns(meta.mtime(), meta.mtime_nsec()),
        ns(meta.ctime(), meta.ctime_nsec()),
    )
}

/// Package writes and reads, daemon-wide (`plugin_platform.package`).
pub(crate) struct Writes {
    /// One package write at a time.
    writer: Arc<tokio::sync::Semaphore>,
    /// Calls in the last minute, per (plugin, workspace).
    windows: Mutex<HashMap<(String, String), Windows>>,
    /// Hashes of files read lately, by version. A stale entry (a filesystem
    /// whose clock or ctime lies) can only make a read report an old hash;
    /// a write given that hash then answers `changed`, since writes always
    /// hash for real. It can never make a write land over something.
    hashes: Mutex<VecDeque<(FileKey, String)>>,
}

impl Default for Writes {
    fn default() -> Self {
        Writes {
            writer: Arc::new(tokio::sync::Semaphore::new(1)),
            windows: Mutex::default(),
            hashes: Mutex::default(),
        }
    }
}

#[derive(Default)]
struct Windows {
    reads: VecDeque<Instant>,
    writes: VecDeque<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Read,
    Write,
}

impl Writes {
    /// Count one call of `kind` for (plugin, ws), refused in words past the
    /// minute's allowance.
    pub(super) fn take(&self, plugin: &str, ws: &str, kind: Kind) -> Result<(), String> {
        self.take_at(plugin, ws, kind, Instant::now())
    }

    fn take_at(&self, plugin: &str, ws: &str, kind: Kind, now: Instant) -> Result<(), String> {
        let mut windows = crate::lock(&self.windows);
        let fresh = |q: &mut VecDeque<Instant>| {
            while q.front().is_some_and(|t| now.duration_since(*t) >= WINDOW) {
                q.pop_front();
            }
        };
        windows.retain(|_, w| {
            fresh(&mut w.reads);
            fresh(&mut w.writes);
            !(w.reads.is_empty() && w.writes.is_empty())
        });
        let w = windows
            .entry((plugin.to_string(), ws.to_string()))
            .or_default();
        let (q, max, what) = match kind {
            Kind::Read => (&mut w.reads, READS_PER_MINUTE, "package reads"),
            Kind::Write => (&mut w.writes, WRITES_PER_MINUTE, "package writes"),
        };
        if q.len() >= max {
            return Err(format!(
                "too many {what}: at most {max} a minute per plugin and workspace; try again shortly"
            ));
        }
        q.push_back(now);
        Ok(())
    }

    fn cached(&self, key: &FileKey) -> Option<String> {
        crate::lock(&self.hashes)
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, h)| h.clone())
    }

    fn remember(&self, key: FileKey, hash: String) {
        let mut hashes = crate::lock(&self.hashes);
        hashes.retain(|(k, _)| *k != key);
        hashes.push_back((key, hash));
        while hashes.len() > HASHES_KEPT {
            hashes.pop_front();
        }
    }
}

pub(super) fn hold_to_wit(by: HoldBy) -> wit::HoldBy {
    match by {
        HoldBy::Office => wit::HoldBy::Office,
        HoldBy::App => wit::HoldBy::App,
    }
}

fn shown(rel: &Path) -> String {
    rel.display().to_string()
}

/// `rel` as written, '/'-separated: what `writes` patterns match.
fn slash(rel: &Path) -> Result<String, String> {
    rel.to_str()
        .map(str::to_string)
        .ok_or_else(|| format!("{}: not UTF-8", rel.display()))
}

fn open_dir(path: &Path, what: &str) -> Result<File, String> {
    rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map(File::from)
    .map_err(|e| format!("{what}: {e}"))
}

fn dir_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

fn file_flags() -> OFlags {
    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK
}

/// A regular file `rel` beneath `root_fd` (`root` names it in messages),
/// with no symlink anywhere on the way.
fn open_file(root_fd: &File, root: &Path, rel: &Path) -> Result<(File, std::fs::Metadata), String> {
    let file = crate::download::open_beneath(root_fd, rel, file_flags())
        .map_err(|e| super::hostfns::refused(root, rel, e))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("{}: {e}", shown(rel)))?;
    if !meta.is_file() {
        return Err(format!("{}: not a regular file", shown(rel)));
    }
    if meta.len() > MAX_PACKAGE_BYTES {
        return Err(format!(
            "{}: too large ({} bytes, limit {MAX_PACKAGE_BYTES})",
            shown(rel),
            meta.len()
        ));
    }
    Ok((file, meta))
}

/// The whole file's lowercase hex sha256, read through `file` from its start.
fn hash_file(file: &mut File) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    file.seek(SeekFrom::Start(0))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 << 10];
    let mut seen = 0u64;
    loop {
        let n = match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        seen += n as u64;
        if seen > MAX_PACKAGE_BYTES {
            return Err(std::io::Error::other(
                "grew past the package cap while read",
            ));
        }
        hasher.update(&buf[..n]);
    }
    Ok(crate::fs::hex_lower(&hasher.finalize()))
}

fn splice_err(what: &str, err: SpliceError) -> String {
    format!("{what}: {err}")
}

/// Whether a content-types document names a macro-enabled package.
fn says_macro(xml: &[u8]) -> bool {
    let text = String::from_utf8_lossy(xml).to_ascii_lowercase();
    text.contains("macroenabled") || text.contains("vnd.ms-office.vbaproject")
}

/// Whether root relationships name Strict Open XML.
fn says_strict(xml: &[u8]) -> bool {
    String::from_utf8_lossy(xml)
        .to_ascii_lowercase()
        .contains("purl.oclc.org/ooxml")
}

fn is_vba_project(name: &[u8]) -> bool {
    let last = name.rsplit(|b| *b == b'/').next().unwrap_or(name);
    last.eq_ignore_ascii_case(b"vbaProject.bin")
}

/// A part read whole for a check, refused past `CHECKED_PART_MAX`.
fn checked_part<R: Read + Seek>(
    r: &mut R,
    archive: &zip_splice::Archive,
    index: usize,
    what: &str,
    name: &str,
) -> Result<Vec<u8>, String> {
    let (bytes, more) = zip_splice::read_part(r, archive, index, 0, CHECKED_PART_MAX)
        .map_err(|e| splice_err(what, e))?;
    if more {
        return Err(format!(
            "{what}: its {name} is over {} KiB, too large to check",
            CHECKED_PART_MAX >> 10
        ));
    }
    Ok(bytes)
}

/// `r` (of `len` bytes) as a package this host reads and writes: a zip it
/// can splice, an Office package, macro-free, not Strict.
fn check_package<R: Read + Seek>(
    r: &mut R,
    len: u64,
    what: &str,
) -> Result<zip_splice::Archive, String> {
    let mut magic = [0u8; 4];
    r.seek(SeekFrom::Start(0))
        .map_err(|e| format!("{what}: {e}"))?;
    if len >= 4 {
        r.read_exact(&mut magic)
            .map_err(|e| format!("{what}: {e}"))?;
        if magic == CFB_MAGIC {
            return Err(format!(
                "{what}: an encrypted or legacy Office file, which is not read or written \
                 (save it as a .pptx, .docx or .xlsx without a password)"
            ));
        }
    }
    let archive = zip_splice::read_archive(r, len).map_err(|e| splice_err(what, e))?;
    let Some(types) = archive.find(CONTENT_TYPES.as_bytes()) else {
        return Err(format!(
            "{what}: not an Office package (no {CONTENT_TYPES})"
        ));
    };
    let macro_refusal = || {
        format!("{what}: a macro-enabled package; only macro-free documents are read and written")
    };
    if says_macro(&checked_part(r, &archive, types, what, CONTENT_TYPES)?)
        || archive.parts().any(|p| is_vba_project(p.name))
    {
        return Err(macro_refusal());
    }
    if let Some(rels) = archive.find(ROOT_RELS.as_bytes()) {
        if says_strict(&checked_part(r, &archive, rels, what, ROOT_RELS)?) {
            return Err(format!(
                "{what}: a Strict Open XML package, which is not read or written"
            ));
        }
    }
    Ok(archive)
}

// ---- package-read ----------------------------------------------------------

/// `package-read` (blocking): one consistent version of the package at
/// `rel` under `root`: its hash, its parts, and the named parts from
/// `offset` (the first only), at most `cap` bytes in all. A file that
/// changes in place while read is read once more, then refused.
pub(super) fn read_blocking(
    writes: &Writes,
    root: &Path,
    rel: &Path,
    parts: &[String],
    offset: u64,
    cap: u32,
) -> Result<wit::PackageView, String> {
    if rel.as_os_str().is_empty() {
        return Err("a package path names a file".into());
    }
    if parts.len() > PARTS_NAMED_MAX {
        return Err(format!(
            "at most {PARTS_NAMED_MAX} parts a read ({} named)",
            parts.len()
        ));
    }
    if offset > MAX_PACKAGE_BYTES {
        return Err(format!(
            "offset {offset} is past any part a package may hold"
        ));
    }
    let cap = (cap as usize).min(READ_CAP);
    let root_fd = open_dir(root, "the workspace root")?;
    let (mut file, _) = open_file(&root_fd, root, rel)?;
    for _ in 0..2 {
        let meta = file
            .metadata()
            .map_err(|e| format!("{}: {e}", shown(rel)))?;
        let key = file_key(&meta);
        let sha256 = match writes.cached(&key) {
            Some(hash) => hash,
            None => {
                let hash = hash_file(&mut file).map_err(|e| format!("{}: {e}", shown(rel)))?;
                writes.remember(key, hash.clone());
                hash
            }
        };
        let view = read_view(&mut file, rel, meta.len(), parts, offset, cap, sha256)?;
        let after = file
            .metadata()
            .map_err(|e| format!("{}: {e}", shown(rel)))?;
        if file_key(&after) == key {
            return Ok(view);
        }
    }
    Err(format!(
        "{}: the file kept changing while it was read; read it again",
        shown(rel)
    ))
}

fn read_view(
    file: &mut File,
    rel: &Path,
    len: u64,
    parts: &[String],
    offset: u64,
    cap: usize,
    sha256: String,
) -> Result<wit::PackageView, String> {
    let what = shown(rel);
    let mut r = BufReader::with_capacity(64 << 10, file);
    let archive = check_package(&mut r, len, &what)?;
    if archive.part_count() > PARTS_LISTED_MAX {
        return Err(format!(
            "{what}: {} parts, more than the {PARTS_LISTED_MAX} a read lists",
            archive.part_count()
        ));
    }
    let names: usize = archive.parts().map(|p| p.name.len()).sum();
    if names > PART_NAMES_BYTES_MAX {
        return Err(format!("{what}: its part names are too long to list"));
    }
    let listed = archive
        .parts()
        .map(|p| wit::PartInfo {
            name: String::from_utf8_lossy(p.name).into_owned(),
            size: u64::from(p.size),
            crc32: p.crc32,
        })
        .collect();
    let mut data = Vec::with_capacity(parts.len());
    let mut left = cap;
    for (i, name) in parts.iter().enumerate() {
        let Some(index) = archive.find(name.as_bytes()) else {
            return Err(format!("{what}: no part {name:?}"));
        };
        let from = if i == 0 { offset } else { 0 };
        let (bytes, truncated) = zip_splice::read_part(&mut r, &archive, index, from, left)
            .map_err(|e| splice_err(&what, e))?;
        left -= bytes.len();
        data.push(wit::PartBytes {
            name: name.clone(),
            offset: from,
            bytes,
            truncated,
        });
    }
    Ok(wit::PackageView {
        sha256,
        size: len,
        parts: listed,
        data,
    })
}

// ---- package-write ---------------------------------------------------------

/// Where a package or a part is read from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Origin {
    /// Workspace-relative.
    Workspace(PathBuf),
    /// Relative to the plugin's output folder.
    Output(PathBuf),
}

impl Origin {
    fn shown(&self) -> String {
        match self {
            Origin::Workspace(rel) => shown(rel),
            Origin::Output(rel) => format!("output:{}", rel.display()),
        }
    }
}

pub(super) enum Part {
    Bytes(Vec<u8>),
    Stream(Origin),
}

/// A checked `package-write`: everything the blocking half needs.
pub(super) struct WriteJob {
    pub(super) plugin: String,
    pub(super) ws: String,
    pub(super) session: Option<String>,
    /// The workspace root when the call began; the write refuses if it is
    /// no longer the workspace's root.
    pub(super) root: PathBuf,
    pub(super) output_dir: PathBuf,
    pub(super) target: PathBuf,
    pub(super) source: Option<Origin>,
    pub(super) expect: Option<String>,
    pub(super) replace: Vec<(String, Part)>,
    pub(super) add: Vec<(String, Part)>,
    pub(super) remove: Vec<String>,
    pub(super) over_hold: bool,
    pub(super) note: Option<String>,
}

/// How the blocking half ended.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Done {
    Written {
        hash: String,
        old: Option<String>,
        over_hold: Option<HoldBy>,
    },
    Changed(Option<String>),
    Held(HoldBy),
}

impl Done {
    pub(super) fn to_wit(&self) -> wit::WriteOutcome {
        match self {
            Done::Written { hash, .. } => wit::WriteOutcome::Written(hash.clone()),
            Done::Changed(hash) => wit::WriteOutcome::Changed(hash.clone()),
            Done::Held(by) => wit::WriteOutcome::Held(hold_to_wit(*by)),
        }
    }
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `package-write`'s arguments checked against the manifest, before any
/// file is touched. `files_read`: the build's `[access] files`.
#[allow(clippy::too_many_arguments)]
pub(super) fn prepare(
    m: &Manifest,
    files_read: bool,
    root: PathBuf,
    output_dir: PathBuf,
    ws: &str,
    session: Option<String>,
    target: &str,
    source: Option<String>,
    expect: Option<String>,
    edit: wit::PackageEdit,
) -> Result<WriteJob, String> {
    let rel = super::hostfns::relative(target)?;
    let Some(name) = rel.file_name() else {
        return Err(format!("{target}: a package path names a file"));
    };
    let written = slash(&rel)?;
    let ext = Path::new(name)
        .extension()
        .and_then(OsStr::to_str)
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if !super::capabilities::WRITE_EXTENSIONS.contains(&ext.as_str()) {
        return Err(format!(
            "{written}: only .{} packages are written",
            super::capabilities::WRITE_EXTENSIONS.join(", .")
        ));
    }
    if !super::capabilities::may_write(m, &written) {
        let patterns = super::capabilities::writes(m);
        return Err(if patterns.is_empty() {
            format!(
                "{written}: this plugin's manifest doesn't allow changing files ([access] writes)"
            )
        } else {
            format!(
                "{written}: no [access] writes pattern of this plugin covers it ({})",
                patterns.join(", ")
            )
        });
    }
    let need_files = |what: &str| {
        if files_read {
            Ok(())
        } else {
            Err(format!(
                "{what}: reading a workspace file needs [access] files = \"read\""
            ))
        }
    };
    let from = |path: &str| -> Result<Origin, String> {
        if path.starts_with("output:") {
            let rel = super::output::relative(path)?;
            if rel.as_os_str().is_empty() {
                return Err(format!("{path}: names no file"));
            }
            Ok(Origin::Output(rel))
        } else {
            need_files(path)?;
            let rel = super::hostfns::relative(path)?;
            if rel.as_os_str().is_empty() {
                return Err(format!("{path:?}: names no file"));
            }
            Ok(Origin::Workspace(rel))
        }
    };
    let source = source.as_deref().map(from).transpose()?;
    if let Some(e) = &expect {
        if !is_sha256(e) {
            return Err(format!(
                "expect {e:?} is not a sha256 (64 lowercase hex digits, as package-read gives)"
            ));
        }
    }
    if source.is_none() && expect.is_none() {
        return Err(
            "an edit in place needs `expect`: the sha256 the file had when it was read".into(),
        );
    }
    let note = match edit.note {
        Some(note) => {
            let note: String = note
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect();
            let note = note.trim().to_string();
            if note.chars().count() > NOTE_MAX {
                return Err(format!("a note is at most {NOTE_MAX} characters"));
            }
            (!note.is_empty()).then_some(note)
        }
        None => None,
    };
    let total = edit.replace.len() + edit.add.len() + edit.remove.len();
    if total > zip_splice::MAX_EDITED_ENTRIES {
        return Err(format!(
            "too many parts in one write ({total}, limit {})",
            zip_splice::MAX_EDITED_ENTRIES
        ));
    }
    if total == 0 && source.is_none() {
        return Err("the edit changes nothing".into());
    }
    let in_memory: usize = edit
        .replace
        .iter()
        .chain(&edit.add)
        .map(|p| match &p.source {
            wit::PartSource::Bytes(b) => b.len(),
            _ => 0,
        })
        .sum();
    if in_memory > WRITE_BYTES_MAX {
        return Err(format!(
            "the write carries {in_memory} bytes, more than the {} MiB a write may hold; \
             pass large parts as files (part-source::file or ::output)",
            WRITE_BYTES_MAX >> 20
        ));
    }
    let parts = |list: Vec<wit::PartWrite>| -> Result<Vec<(String, Part)>, String> {
        list.into_iter()
            .map(|p| {
                if is_vba_project(p.name.as_bytes()) {
                    return Err(format!(
                        "{}: a VBA project would make the package macro-enabled; only \
                         macro-free documents are written",
                        p.name
                    ));
                }
                let part = match p.source {
                    wit::PartSource::Bytes(b) => Part::Bytes(b),
                    wit::PartSource::File(path) => Part::Stream(from(&path)?),
                    wit::PartSource::Output(path) => {
                        let path = if path.starts_with("output:") {
                            path
                        } else {
                            format!("output:{path}")
                        };
                        Part::Stream(from(&path)?)
                    }
                };
                Ok((p.name, part))
            })
            .collect()
    };
    Ok(WriteJob {
        plugin: m.id.clone(),
        ws: ws.to_string(),
        session,
        root,
        output_dir,
        target: rel,
        source,
        expect,
        replace: parts(edit.replace)?,
        add: parts(edit.add)?,
        remove: edit.remove,
        over_hold: edit.over_hold,
        note,
    })
}

/// What the blocking half asks of the daemon: is the workspace still at
/// this root, and does a person hold the target now.
pub(super) struct Checks<'a> {
    pub(super) root_now: &'a dyn Fn() -> Option<PathBuf>,
    pub(super) held: &'a dyn Fn() -> Option<HoldBy>,
}

/// The temp file a write is spliced into, removed (through the directory's
/// descriptor) unless renamed into place.
struct TempAt<'a> {
    dir: &'a File,
    name: OsString,
    armed: bool,
}

impl Drop for TempAt<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = rustix::fs::unlinkat(self.dir, &self.name, AtFlags::empty());
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Tests only: runs right before the late check, to stage a race.
    static BEFORE_RENAME: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        std::cell::RefCell::new(None);
}

/// Open what a part or a source names: a workspace file beneath the root's
/// descriptor, or an output file beneath the output folder's.
fn open_from(
    root_fd: &File,
    job: &WriteJob,
    from: &Origin,
) -> Result<(File, std::fs::Metadata), String> {
    match from {
        Origin::Workspace(rel) => open_file(root_fd, &job.root, rel),
        Origin::Output(rel) => {
            let dir = open_dir(&job.output_dir, &from.shown())?;
            let file = crate::download::open_beneath(&dir, rel, file_flags())
                .map_err(|e| format!("{}: {e}", from.shown()))?;
            let meta = file
                .metadata()
                .map_err(|e| format!("{}: {e}", from.shown()))?;
            if !meta.is_file() {
                return Err(format!("{}: not a regular file", from.shown()));
            }
            Ok((file, meta))
        }
    }
}

/// A part's contents, open: bytes, or a file streamed.
enum Opened<'a> {
    Bytes(std::borrow::Cow<'a, [u8]>),
    Stream(BufReader<File>),
}

/// Open the edit's parts. New bytes for the content types or the root
/// relationships are read whole and checked (they decide what the package
/// is).
fn open_parts<'a>(
    root_fd: &File,
    job: &WriteJob,
    list: &'a [(String, Part)],
) -> Result<Vec<(&'a str, Opened<'a>)>, String> {
    let mut out = Vec::with_capacity(list.len());
    for (name, part) in list {
        let checked = name == CONTENT_TYPES || name == ROOT_RELS;
        let opened = match part {
            Part::Bytes(b) => Opened::Bytes(std::borrow::Cow::Borrowed(b)),
            Part::Stream(from) => {
                let (file, meta) = open_from(root_fd, job, from)?;
                if meta.len() > zip_splice::MAX_STREAMED_ENTRY_BYTES {
                    return Err(format!("{}: too large for a part", from.shown()));
                }
                if checked {
                    if meta.len() > CHECKED_PART_MAX as u64 {
                        return Err(format!(
                            "{name}: new contents over {} KiB, too large to check",
                            CHECKED_PART_MAX >> 10
                        ));
                    }
                    let mut bytes = Vec::with_capacity(meta.len() as usize);
                    file.take(CHECKED_PART_MAX as u64 + 1)
                        .read_to_end(&mut bytes)
                        .map_err(|e| format!("{}: {e}", from.shown()))?;
                    Opened::Bytes(std::borrow::Cow::Owned(bytes))
                } else {
                    Opened::Stream(BufReader::with_capacity(256 << 10, file))
                }
            }
        };
        if let Opened::Bytes(bytes) = &opened {
            if name == CONTENT_TYPES && says_macro(bytes) {
                return Err(format!(
                    "{name}: these content types make the package macro-enabled; only \
                     macro-free documents are written"
                ));
            }
            if name == ROOT_RELS && says_strict(bytes) {
                return Err(format!(
                    "{name}: these relationships make the package Strict Open XML, which is \
                     not written"
                ));
            }
        }
        out.push((name.as_str(), opened));
    }
    Ok(out)
}

fn edits<'b>(list: &'b mut [(&str, Opened<'_>)]) -> Vec<EntryEdit<'b>> {
    list.iter_mut()
        .map(|(name, opened)| EntryEdit {
            name,
            data: match opened {
                Opened::Bytes(b) => EntryData::Bytes(b),
                Opened::Stream(r) => EntryData::Stream(r),
            },
        })
        .collect()
}

fn hash_or(file: &mut File, what: &str) -> Result<String, String> {
    hash_file(file).map_err(|e| format!("{what}: {e}"))
}

/// The target, opened by name in `parent` without following a link: None
/// when it is not there.
fn open_target(parent: &File, name: &OsStr, what: &str) -> Result<Option<File>, String> {
    match rustix::fs::openat(parent, name, file_flags(), Mode::empty()) {
        Ok(fd) => Ok(Some(File::from(fd))),
        Err(rustix::io::Errno::NOENT) => Ok(None),
        Err(rustix::io::Errno::LOOP) => Err(format!(
            "{what} is a symlink — refused (no component of a path may be one)"
        )),
        Err(e) => Err(format!("{what}: {e}")),
    }
}

/// A target that may be replaced: a regular file with one link.
fn check_target(meta: &std::fs::Metadata, what: &str) -> Result<(), String> {
    if !meta.is_file() {
        return Err(format!("{what}: not a regular file"));
    }
    if meta.nlink() > 1 {
        return Err(format!(
            "{what}: has other hard links, which a write would split from it; refused"
        ));
    }
    if meta.len() > MAX_PACKAGE_BYTES {
        return Err(format!(
            "{what}: too large to edit ({} bytes, limit {MAX_PACKAGE_BYTES})",
            meta.len()
        ));
    }
    Ok(())
}

/// `package-write` (blocking): the whole write, from the access already
/// checked (`prepare`) to the rename. Nothing is left behind on any path
/// but the written file.
pub(super) fn write_blocking(job: &WriteJob, checks: &Checks<'_>) -> Result<Done, String> {
    let what = shown(&job.target);
    if (checks.root_now)().as_deref() != Some(job.root.as_path()) {
        return Err("the workspace moved or is gone; nothing was written".into());
    }
    let held_first = (checks.held)();
    if let Some(by) = held_first {
        if !job.over_hold {
            return Ok(Done::Held(by));
        }
    }
    let root_fd = open_dir(&job.root, "the workspace root")?;
    let name = job.target.file_name().expect("prepare checked a file name");
    let parent_rel = job.target.parent().unwrap_or(Path::new(""));
    let parent = crate::download::open_beneath(&root_fd, parent_rel, dir_flags())
        .map_err(|e| super::hostfns::refused(&job.root, parent_rel, e))?;

    // The target now, and the version check against `expect`.
    let mut target = open_target(&parent, name, &what)?;
    let mut seen: Option<(std::fs::Metadata, String)> = None;
    if let Some(file) = target.as_mut() {
        let meta = file.metadata().map_err(|e| format!("{what}: {e}"))?;
        check_target(&meta, &what)?;
        if job.source.is_some() && job.expect.is_none() {
            // A new file was asked for, and one is there.
            return Ok(Done::Changed(None));
        }
        let hash = hash_or(file, &what)?;
        let after = file.metadata().map_err(|e| format!("{what}: {e}"))?;
        if file_key(&after) != file_key(&meta) {
            return Ok(Done::Changed(Some(hash_or(file, &what)?)));
        }
        if job.expect.as_deref() != Some(hash.as_str()) {
            return Ok(Done::Changed(Some(hash)));
        }
        seen = Some((meta, hash));
    } else if job.expect.is_some() {
        return Ok(Done::Changed(None));
    }

    // The package to splice: the target itself, or the source.
    let mut source_file;
    let source_meta;
    let source_what;
    match &job.source {
        None => {
            source_file = target.take().expect("an in-place edit has a target");
            source_meta = seen.as_ref().expect("hashed above").0.clone();
            source_what = what.clone();
        }
        Some(from) => {
            let (file, meta) = open_from(&root_fd, job, from)?;
            source_file = file;
            source_meta = meta;
            source_what = from.shown();
        }
    }
    let mut source = BufReader::with_capacity(256 << 10, &mut source_file);
    let archive = check_package(&mut source, source_meta.len(), &source_what)?;
    let mut replace = open_parts(&root_fd, job, &job.replace)?;
    let mut add = open_parts(&root_fd, job, &job.add)?;

    // The temp, beside the target in the same descriptor.
    let mode = seen
        .as_ref()
        .map_or(0o644, |(meta, _)| meta.permissions().mode() & 0o7777);
    let tmp_name = crate::fs::temp_name(name);
    let tmp_fd = rustix::fs::openat(
        &parent,
        &tmp_name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(mode as _),
    )
    .map_err(|e| format!("{what}: could not create a temporary file beside it: {e}"))?;
    let mut temp = TempAt {
        dir: &parent,
        name: tmp_name,
        armed: true,
    };
    let tmp = File::from(tmp_fd);
    if let Some((meta, _)) = &seen {
        crate::fs::carry_owner(&tmp, meta);
    }
    // The open's mode was filtered by the umask.
    let _ = tmp.set_permissions(std::fs::Permissions::from_mode(mode));
    let mut out = std::io::BufWriter::with_capacity(256 << 10, crate::fs::HashingWriter::new(tmp));
    let total = replace.len() + add.len() + job.remove.len();
    if total == 0 {
        // A copy of the source as it is (a template used unchanged).
        source
            .seek(SeekFrom::Start(0))
            .and_then(|_| std::io::copy(&mut (&mut source).take(source_meta.len()), &mut out))
            .map_err(|e| format!("{what}: {e}"))?;
    } else {
        let edit = zip_splice::Edit {
            replace: edits(&mut replace),
            add: edits(&mut add),
            remove: job.remove.iter().map(String::as_str).collect(),
        };
        zip_splice::splice_edit(&mut source, &archive, edit, &mut out)
            .map_err(|e| splice_err(&what, e))?;
    }
    let (tmp, new_hash) = out
        .into_inner()
        .map_err(|e| format!("{what}: {}", e.into_error()))?
        .finish();
    tmp.sync_all().map_err(|e| format!("{what}: {e}"))?;
    drop(tmp);
    drop(source);
    drop(replace);
    drop(add);
    // The package read must not have changed under the splice.
    let source_now = source_file
        .metadata()
        .map_err(|e| format!("{source_what}: {e}"))?;
    if file_key(&source_now) != file_key(&source_meta) {
        if job.source.is_none() {
            return Ok(Done::Changed(Some(hash_or(&mut source_file, &what)?)));
        }
        return Err(format!(
            "{source_what}: changed while it was read; nothing was written, try again"
        ));
    }
    drop(source_file);

    #[cfg(test)]
    BEFORE_RENAME.with(|hook| {
        if let Some(hook) = hook.borrow_mut().take() {
            hook();
        }
    });

    // As late as possible: the workspace, the hold, the version on disk.
    if (checks.root_now)().as_deref() != Some(job.root.as_path()) {
        return Err("the workspace moved or is gone; nothing was written".into());
    }
    let held_now = (checks.held)();
    if let Some(by) = held_now {
        if !job.over_hold {
            return Ok(Done::Held(by));
        }
    }
    let over_hold = if job.over_hold {
        held_now.or(held_first)
    } else {
        None
    };
    match (&seen, open_target(&parent, name, &what)?) {
        (Some(_), None) => return Ok(Done::Changed(None)),
        (None, Some(_)) => return Ok(Done::Changed(None)),
        (Some((meta, _)), Some(mut now)) => {
            let now_meta = now.metadata().map_err(|e| format!("{what}: {e}"))?;
            if file_key(&now_meta) != file_key(meta) {
                check_target(&now_meta, &what)?;
                let hash = hash_or(&mut now, &what)?;
                if job.expect.as_deref() != Some(hash.as_str()) {
                    return Ok(Done::Changed(Some(hash)));
                }
            }
        }
        (None, None) => {}
    }

    let renamed = if seen.is_none() {
        // A new file: never over one that appeared since the check.
        match rustix::fs::renameat_with(&parent, &temp.name, &parent, name, RenameFlags::NOREPLACE)
        {
            Err(rustix::io::Errno::EXIST) => return Ok(Done::Changed(None)),
            Err(
                rustix::io::Errno::INVAL | rustix::io::Errno::NOSYS | rustix::io::Errno::NOTSUP,
            ) => rustix::fs::renameat(&parent, &temp.name, &parent, name),
            other => other,
        }
    } else {
        rustix::fs::renameat(&parent, &temp.name, &parent, name)
    };
    renamed.map_err(|e| format!("{what}: could not move the new version into place: {e}"))?;
    temp.armed = false;
    // Best effort: some filesystems refuse to sync a directory.
    let _ = parent.sync_all();
    Ok(Done::Written {
        hash: new_hash,
        old: seen.map(|(_, h)| h),
        over_hold,
    })
}

fn clip(text: &str, max: usize) -> String {
    super::runtime::clip(text, max)
}

/// The activity entry for a write that landed (`activity.rs` caps entries
/// at 4 KiB: names at most 16, each at most 120 bytes).
fn activity_entry(job: &WriteJob, done: &Done) -> Value {
    let Done::Written {
        hash,
        old,
        over_hold,
    } = done
    else {
        return Value::Null;
    };
    let names: Vec<String> = job
        .replace
        .iter()
        .chain(&job.add)
        .map(|(n, _)| n.as_str())
        .chain(job.remove.iter().map(String::as_str))
        .take(ACTIVITY_NAMES)
        .map(|n| clip(n, ACTIVITY_NAME_MAX))
        .collect();
    json!({
        "kind": "package-write",
        "ws": job.ws,
        "path": clip(&shown(&job.target), ACTIVITY_PATH_MAX),
        "old": old,
        "new": hash,
        "source": job.source.as_ref().map(|s| clip(&s.shown(), ACTIVITY_PATH_MAX)),
        "parts": {
            "replaced": job.replace.len(),
            "added": job.add.len(),
            "removed": job.remove.len(),
        },
        "names": names,
        "over_hold": over_hold.map(HoldBy::as_str),
        "session": job.session,
        "note": job.note,
    })
}

/// `package-read`, off the reactor.
pub(super) async fn read(
    app: Arc<AppState>,
    root: PathBuf,
    rel: PathBuf,
    parts: Vec<String>,
    offset: u64,
    cap: u32,
) -> Result<wit::PackageView, String> {
    super::hostfns::blocking(move || {
        read_blocking(
            &app.plugin_platform.package,
            &root,
            &rel,
            &parts,
            offset,
            cap,
        )
    })
    .await
}

/// `package-write`: one at a time daemon-wide, off the reactor, then
/// announced like any outside write and logged. Its own task: the write,
/// its announcement and its entry finish even when the guest call that
/// asked is abandoned.
pub(super) async fn write(app: Arc<AppState>, job: WriteJob) -> Result<wit::WriteOutcome, String> {
    let task = tokio::spawn(async move {
        let writer = app.plugin_platform.package.writer.clone();
        let turn = tokio::time::timeout(WRITER_WAIT, writer.acquire_owned())
            .await
            .map_err(|_| "another package write is still running; try again shortly".to_string())?
            .map_err(|_| "the package writer is closed".to_string())?;
        let work = app.clone();
        let (done, job) = super::hostfns::blocking(move || {
            let _turn = turn;
            let root_now = || crate::lock(&work.workspaces).get(&job.ws).map(|w| w.root);
            let held = || super::holds::held_blocking(&work, &job.root, &job.target);
            let done = write_blocking(
                &job,
                &Checks {
                    root_now: &root_now,
                    held: &held,
                },
            );
            Ok((done, job))
        })
        .await?;
        let done = done?;
        if matches!(done, Done::Written { .. }) {
            let abs = job.root.join(&job.target);
            crate::git::mark_path_dirty(&app, &abs.to_string_lossy()).await;
            super::activity::record(&app, &job.plugin, activity_entry(&job, &done)).await;
        }
        Ok(done.to_wit())
    });
    task.await
        .map_err(|e| format!("the package write failed: {e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use std::os::unix::fs::symlink;

    use zip::write::SimpleFileOptions;
    use zip::CompressionMethod;

    const TYPES: &[u8] = b"<Types><Override ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml\"/></Types>";
    const RELS: &[u8] =
        b"<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"/>";
    const SLIDE: &[u8] = b"<p:sld><p:cSld><p:spTree/></p:cSld></p:sld>";

    fn zip_of(parts: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in parts {
            zip.start_file(
                *name,
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
            )
            .unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn deck() -> Vec<u8> {
        zip_of(&[
            (CONTENT_TYPES, TYPES),
            (ROOT_RELS, RELS),
            ("ppt/slides/slide1.xml", SLIDE),
            ("ppt/media/image1.png", &[0x89, b'P', b'N', b'G', 9, 9, 9]),
        ])
    }

    fn sha(bytes: &[u8]) -> String {
        crate::fs::sha256_hex(bytes)
    }

    fn manifest(writes: &[&str], files: bool) -> Manifest {
        let writes = writes
            .iter()
            .map(|w| format!("{w:?}"))
            .collect::<Vec<_>>()
            .join(", ");
        let files = if files { "files = \"read\"\n" } else { "" };
        super::super::parse_manifest(&format!(
            "id = \"pkg-unit\"\nname = \"Pkg\"\nversion = \"0.1.0\"\nsummary = \"s\"\napi = \"0.5\"\n\n[access]\n{files}writes = [{writes}]\n"
        ))
        .expect("manifest parses")
    }

    /// A fresh workspace-like directory.
    fn tree(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "chimaera-pkg-{tag}-{}-{}",
            std::process::id(),
            &chimaera_core::generate_token()[..8]
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::canonicalize(dir).unwrap()
    }

    fn edit() -> wit::PackageEdit {
        wit::PackageEdit {
            replace: Vec::new(),
            add: Vec::new(),
            remove: Vec::new(),
            over_hold: false,
            note: None,
        }
    }

    fn bytes(name: &str, data: &[u8]) -> wit::PartWrite {
        wit::PartWrite {
            name: name.into(),
            source: wit::PartSource::Bytes(data.to_vec()),
        }
    }

    fn job(
        root: &Path,
        target: &str,
        expect: Option<String>,
        e: wit::PackageEdit,
    ) -> Result<WriteJob, String> {
        prepare(
            &manifest(&["*.pptx", "decks/**/*.docx"], true),
            true,
            root.to_path_buf(),
            root.join(".out"),
            "w1",
            Some("s1".into()),
            target,
            None,
            expect,
            e,
        )
    }

    fn run(job: &WriteJob) -> Result<Done, String> {
        run_held(job, None)
    }

    fn run_held(job: &WriteJob, held: Option<HoldBy>) -> Result<Done, String> {
        let root = job.root.clone();
        let root_now = move || Some(root.clone());
        let held = move || held;
        write_blocking(
            job,
            &Checks {
                root_now: &root_now,
                held: &held,
            },
        )
    }

    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn contents(bytes: &[u8]) -> HashMap<String, Vec<u8>> {
        let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        (0..zip.len())
            .map(|i| {
                let mut f = zip.by_index(i).unwrap();
                let mut data = Vec::new();
                f.read_to_end(&mut data).unwrap();
                (f.name().unwrap().into_owned(), data)
            })
            .collect()
    }

    fn raw_record(bytes: &[u8], name: &str) -> Vec<u8> {
        let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let cd = zip.central_directory_start();
        let mut starts: Vec<(u64, String)> = (0..zip.len())
            .map(|i| {
                let f = zip.by_index_raw(i).unwrap();
                (f.header_start(), f.name().unwrap().into_owned())
            })
            .collect();
        starts.sort();
        let at = starts.iter().position(|(_, n)| n == name).unwrap();
        let end = starts.get(at + 1).map_or(cd, |n| n.0);
        bytes[starts[at].0 as usize..end as usize].to_vec()
    }

    #[test]
    fn edits_in_place_keeping_untouched_parts_byte_identical() {
        let root = tree("inplace");
        let before = deck();
        std::fs::write(root.join("a.pptx"), &before).unwrap();
        let mut e = edit();
        e.replace
            .push(bytes("ppt/slides/slide1.xml", b"<p:sld>new</p:sld>"));
        e.add.push(bytes("ppt/slides/slide2.xml", SLIDE));
        e.note = Some("added slide 2".into());
        let job = job(&root, "a.pptx", Some(sha(&before)), e).unwrap();
        let done = run(&job).unwrap();
        let after = std::fs::read(root.join("a.pptx")).unwrap();
        assert_eq!(
            done,
            Done::Written {
                hash: sha(&after),
                old: Some(sha(&before)),
                over_hold: None
            }
        );
        let parts = contents(&after);
        assert_eq!(parts["ppt/slides/slide1.xml"], b"<p:sld>new</p:sld>");
        assert_eq!(parts["ppt/slides/slide2.xml"], SLIDE);
        for untouched in [CONTENT_TYPES, ROOT_RELS, "ppt/media/image1.png"] {
            assert_eq!(
                raw_record(&before, untouched),
                raw_record(&after, untouched)
            );
        }
        assert_eq!(entries(&root), ["a.pptx"]);
        let entry = activity_entry(&job, &done);
        assert_eq!(entry["kind"], "package-write");
        assert_eq!(entry["path"], "a.pptx");
        assert_eq!(
            entry["parts"],
            json!({"replaced": 1, "added": 1, "removed": 0})
        );
        assert_eq!(
            entry["names"],
            json!(["ppt/slides/slide1.xml", "ppt/slides/slide2.xml"])
        );
        assert_eq!(entry["over_hold"], Value::Null);
        assert_eq!(entry["note"], "added slide 2");
        assert_eq!(entry["session"], "s1");
        assert_eq!(entry["source"], Value::Null);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn keeps_the_mode_of_the_file_it_replaces() {
        let root = tree("mode");
        let before = deck();
        let path = root.join("a.pptx");
        std::fs::write(&path, &before).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        let mut e = edit();
        e.remove.push("ppt/media/image1.png".into());
        run(&job(&root, "a.pptx", Some(sha(&before)), e).unwrap()).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn refuses_paths_that_leave_the_workspace_or_no_pattern_covers() {
        let root = tree("paths");
        let m = manifest(&["*.pptx", "decks/**/*.docx"], true);
        let p = |target: &str, m: &Manifest| {
            let mut e = edit();
            e.remove.push("x".into());
            prepare(
                m,
                true,
                root.clone(),
                root.join(".out"),
                "w",
                None,
                target,
                None,
                Some("0".repeat(64)),
                e,
            )
            .map(|_| ())
            .unwrap_err()
        };
        assert!(p("../a.pptx", &m).contains("`..` is refused"));
        assert!(p("/etc/a.pptx", &m).contains("absolute"));
        // A glob miss: `*.docx` only under decks/.
        assert!(
            p("notes/a.docx", &m).contains("no [access] writes pattern"),
            "{}",
            p("notes/a.docx", &m)
        );
        assert!(p("a.pptm", &m).contains("only .pptx"));
        assert!(p("a.zip", &m).contains("only .pptx"));
        let none = manifest(&[], true);
        assert!(p("a.pptx", &none).contains("doesn't allow changing files"));
        // A covered path passes.
        let mut e = edit();
        e.remove.push("x".into());
        assert!(prepare(
            &m,
            true,
            root.clone(),
            root.join(".out"),
            "w",
            None,
            "decks/q/a.docx",
            None,
            Some("0".repeat(64)),
            e
        )
        .is_ok());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn refuses_bad_arguments_before_touching_a_file() {
        let root = tree("args");
        let m = manifest(&["*.pptx"], false);
        let go =
            |source: Option<&str>, expect: Option<String>, e: wit::PackageEdit, files: bool| {
                prepare(
                    &m,
                    files,
                    root.clone(),
                    root.join(".out"),
                    "w",
                    None,
                    "a.pptx",
                    source.map(String::from),
                    expect,
                    e,
                )
                .map(|_| ())
            };
        let one = || {
            let mut e = edit();
            e.remove.push("x".into());
            e
        };
        assert!(go(None, None, one(), false)
            .unwrap_err()
            .contains("needs `expect`"));
        assert!(go(None, Some("ABC".into()), one(), false)
            .unwrap_err()
            .contains("not a sha256"));
        assert!(go(None, Some("0".repeat(64)), edit(), false)
            .unwrap_err()
            .contains("changes nothing"));
        // A workspace source needs files read; an output source does not.
        assert!(go(Some("t.potx"), None, one(), false)
            .unwrap_err()
            .contains("[access] files"));
        assert!(go(Some("output:t.potx"), None, one(), false).is_ok());
        let mut file = one();
        file.add.push(wit::PartWrite {
            name: "ppt/media/big.mp4".into(),
            source: wit::PartSource::File("film.mp4".into()),
        });
        assert!(go(None, Some("0".repeat(64)), file, false)
            .unwrap_err()
            .contains("[access] files"));
        // Caps: bytes, entries, the note.
        let mut big = edit();
        big.add
            .push(bytes("ppt/media/a.bin", &vec![0; WRITE_BYTES_MAX + 1]));
        assert!(go(None, Some("0".repeat(64)), big, false)
            .unwrap_err()
            .contains("MiB a write may hold"));
        let mut many = edit();
        many.remove = (0..=zip_splice::MAX_EDITED_ENTRIES)
            .map(|i| format!("p{i}"))
            .collect();
        assert!(go(None, Some("0".repeat(64)), many, false)
            .unwrap_err()
            .contains("too many parts"));
        let mut long = one();
        long.note = Some("x".repeat(NOTE_MAX + 1));
        assert!(go(None, Some("0".repeat(64)), long, false)
            .unwrap_err()
            .contains("at most 200"));
        // An edit that adds a VBA project.
        let mut vba = edit();
        vba.add.push(bytes("ppt/vbaProject.bin", b"x"));
        assert!(go(None, Some("0".repeat(64)), vba, false)
            .unwrap_err()
            .contains("macro-enabled"));
        let _ = std::fs::remove_dir_all(root);
    }

    fn written_with(root: &Path, file: &[u8], e: wit::PackageEdit) -> Result<Done, String> {
        std::fs::write(root.join("a.pptx"), file).unwrap();
        run(&job(root, "a.pptx", Some(sha(file)), e)?)
    }

    fn one_edit() -> wit::PackageEdit {
        let mut e = edit();
        e.replace.push(bytes("ppt/slides/slide1.xml", b"<p:sld/>"));
        e
    }

    #[test]
    fn refuses_what_is_not_a_macro_free_package() {
        let root = tree("kinds");
        let err = written_with(&root, b"just text, not a zip at all", one_edit()).unwrap_err();
        assert!(err.contains("not a zip archive"), "{err}");
        let mut cfb = vec![0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
        cfb.extend(vec![0; 600]);
        let err = written_with(&root, &cfb, one_edit()).unwrap_err();
        assert!(err.contains("an encrypted or legacy Office file"), "{err}");
        let no_types = zip_of(&[("ppt/slides/slide1.xml", SLIDE)]);
        let err = written_with(&root, &no_types, one_edit()).unwrap_err();
        assert!(err.contains("not an Office package"), "{err}");
        // Macro-enabled by its content types, or by a VBA part.
        let macro_types = zip_of(&[
            (CONTENT_TYPES, b"<Types><Default ContentType=\"application/vnd.ms-powerpoint.presentation.macroEnabled.main+xml\"/></Types>"),
            ("ppt/slides/slide1.xml", SLIDE),
        ]);
        let err = written_with(&root, &macro_types, one_edit()).unwrap_err();
        assert!(err.contains("macro-enabled"), "{err}");
        let vba = zip_of(&[
            (CONTENT_TYPES, TYPES),
            ("ppt/slides/slide1.xml", SLIDE),
            ("ppt/vbaProject.bin", b"x"),
        ]);
        let err = written_with(&root, &vba, one_edit()).unwrap_err();
        assert!(err.contains("macro-enabled"), "{err}");
        let strict = zip_of(&[
            (CONTENT_TYPES, TYPES),
            (ROOT_RELS, b"<Relationships><Relationship Type=\"http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument\"/></Relationships>"),
            ("ppt/slides/slide1.xml", SLIDE),
        ]);
        let err = written_with(&root, &strict, one_edit()).unwrap_err();
        assert!(err.contains("Strict Open XML"), "{err}");
        // An edit whose new content types or root relationships say so.
        let mut to_macro = edit();
        to_macro.replace.push(bytes(
            CONTENT_TYPES,
            b"<Types>vnd.ms-office.vbaProject</Types>",
        ));
        let err = written_with(&root, &deck(), to_macro).unwrap_err();
        assert!(err.contains("macro-enabled"), "{err}");
        let mut to_strict = edit();
        to_strict
            .replace
            .push(bytes(ROOT_RELS, b"http://purl.oclc.org/ooxml/x"));
        let err = written_with(&root, &deck(), to_strict).unwrap_err();
        assert!(err.contains("Strict"), "{err}");
        // A checked part over its cap.
        let huge_types = zip_of(&[
            (CONTENT_TYPES, &vec![b' '; CHECKED_PART_MAX + 1]),
            ("x", b"1"),
        ]);
        let err = written_with(&root, &huge_types, one_edit()).unwrap_err();
        assert!(err.contains("too large to check"), "{err}");
        // Nothing was left behind by any refusal.
        assert_eq!(entries(&root), ["a.pptx"]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn never_writes_over_a_version_it_was_not_told_about() {
        let root = tree("versions");
        let before = deck();
        std::fs::write(root.join("a.pptx"), &before).unwrap();
        // A stale expect: changed, with the hash on disk.
        let stale = job(&root, "a.pptx", Some("0".repeat(64)), one_edit()).unwrap();
        assert_eq!(run(&stale).unwrap(), Done::Changed(Some(sha(&before))));
        // A missing target.
        let missing = job(&root, "gone.pptx", Some(sha(&before)), one_edit()).unwrap();
        assert_eq!(run(&missing).unwrap(), Done::Changed(None));
        // A new file asked for where one exists.
        let mut from = prepare(
            &manifest(&["*.pptx"], true),
            true,
            root.clone(),
            root.join(".out"),
            "w",
            None,
            "a.pptx",
            Some("t.potx".into()),
            None,
            one_edit(),
        )
        .unwrap();
        std::fs::write(root.join("t.potx"), deck()).unwrap();
        assert_eq!(run(&from).unwrap(), Done::Changed(None));
        // A writer landing after the temp was written: caught by the late
        // check, and the temp is gone.
        let landed = zip_of(&[
            (CONTENT_TYPES, TYPES),
            ("ppt/slides/slide1.xml", b"<theirs/>"),
        ]);
        let path = root.join("a.pptx");
        let theirs = landed.clone();
        BEFORE_RENAME.with(|h| {
            *h.borrow_mut() = Some(Box::new(move || {
                let tmp = path.with_file_name("other.tmp");
                std::fs::write(&tmp, &theirs).unwrap();
                std::fs::rename(&tmp, &path).unwrap();
            }))
        });
        let raced = job(&root, "a.pptx", Some(sha(&before)), one_edit()).unwrap();
        assert_eq!(run(&raced).unwrap(), Done::Changed(Some(sha(&landed))));
        assert_eq!(std::fs::read(root.join("a.pptx")).unwrap(), landed);
        assert_eq!(entries(&root), ["a.pptx", "t.potx"]);
        // Create from a template: the target appears, the template stays.
        from.target = PathBuf::from("b.pptx");
        let done = run(&from).unwrap();
        let made = std::fs::read(root.join("b.pptx")).unwrap();
        assert!(matches!(&done, Done::Written { hash, old: None, .. } if *hash == sha(&made)));
        assert_eq!(contents(&made)["ppt/slides/slide1.xml"], b"<p:sld/>");
        assert_eq!(
            std::fs::metadata(root.join("b.pptx"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o644
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_failed_splice_leaves_no_temp_and_the_file_as_it_was() {
        let root = tree("failed");
        let before = deck();
        std::fs::write(root.join("a.pptx"), &before).unwrap();
        // Replacing a part the package lacks is refused by the splice.
        let mut e = edit();
        e.replace.push(bytes("ppt/slides/slide9.xml", SLIDE));
        let err = run(&job(&root, "a.pptx", Some(sha(&before)), e).unwrap()).unwrap_err();
        assert!(err.contains("no entry"), "{err}");
        assert_eq!(entries(&root), ["a.pptx"]);
        assert_eq!(std::fs::read(root.join("a.pptx")).unwrap(), before);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn refuses_symlinks_and_hard_links() {
        let root = tree("links");
        let before = deck();
        let real = tree("links-real");
        std::fs::write(real.join("a.pptx"), &before).unwrap();
        // A symlinked parent.
        symlink(&real, root.join("decks")).unwrap();
        let err =
            run(&job(&root, "decks/a.pptx", Some(sha(&before)), one_edit()).unwrap()).unwrap_err();
        assert!(err.contains("is a symlink"), "{err}");
        // A symlink as the target.
        symlink(real.join("a.pptx"), root.join("l.pptx")).unwrap();
        let err = run(&job(&root, "l.pptx", Some(sha(&before)), one_edit()).unwrap()).unwrap_err();
        assert!(err.contains("is a symlink"), "{err}");
        // A hard-linked target.
        std::fs::hard_link(real.join("a.pptx"), root.join("h.pptx")).unwrap();
        let err = run(&job(&root, "h.pptx", Some(sha(&before)), one_edit()).unwrap()).unwrap_err();
        assert!(err.contains("hard links"), "{err}");
        assert_eq!(std::fs::read(real.join("a.pptx")).unwrap(), before);
        assert_eq!(entries(&real), ["a.pptx"]);
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(real);
    }

    /// The parent swapped for a symlink after it was opened: the write
    /// stays in the directory it opened (now moved aside), never the link's
    /// target.
    #[test]
    fn a_parent_swapped_for_a_symlink_mid_write_cannot_redirect_it() {
        let root = tree("swap");
        let elsewhere = tree("swap-elsewhere");
        std::fs::create_dir(root.join("d")).unwrap();
        let before = deck();
        std::fs::write(root.join("d/a.pptx"), &before).unwrap();
        std::fs::write(elsewhere.join("a.pptx"), &before).unwrap();
        let (r, e) = (root.clone(), elsewhere.clone());
        BEFORE_RENAME.with(|h| {
            *h.borrow_mut() = Some(Box::new(move || {
                std::fs::rename(r.join("d"), r.join("moved")).unwrap();
                symlink(&e, r.join("d")).unwrap();
            }))
        });
        let mut j = job(&root, "d/a.pptx", Some(sha(&before)), one_edit()).unwrap();
        j.target = PathBuf::from("d/a.pptx");
        let done = run(&j).unwrap();
        assert!(matches!(done, Done::Written { .. }), "{done:?}");
        assert_eq!(std::fs::read(elsewhere.join("a.pptx")).unwrap(), before);
        assert_eq!(entries(&elsewhere), ["a.pptx"]);
        assert_ne!(std::fs::read(root.join("moved/a.pptx")).unwrap(), before);
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(elsewhere);
    }

    #[test]
    fn a_held_file_is_written_only_over_hold() {
        let root = tree("held");
        let before = deck();
        std::fs::write(root.join("a.pptx"), &before).unwrap();
        let j = job(&root, "a.pptx", Some(sha(&before)), one_edit()).unwrap();
        assert_eq!(
            run_held(&j, Some(HoldBy::Office)).unwrap(),
            Done::Held(HoldBy::Office)
        );
        assert_eq!(std::fs::read(root.join("a.pptx")).unwrap(), before);
        assert_eq!(entries(&root), ["a.pptx"]);
        let mut over = one_edit();
        over.over_hold = true;
        let j = job(&root, "a.pptx", Some(sha(&before)), over).unwrap();
        let done = run_held(&j, Some(HoldBy::App)).unwrap();
        assert!(
            matches!(
                done,
                Done::Written {
                    over_hold: Some(HoldBy::App),
                    ..
                }
            ),
            "{done:?}"
        );
        assert_eq!(activity_entry(&j, &done)["over_hold"], "app");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn streams_parts_from_workspace_and_output_files() {
        let root = tree("stream");
        let before = deck();
        std::fs::write(root.join("a.pptx"), &before).unwrap();
        std::fs::write(root.join("film.mp4"), vec![7u8; 3 << 20]).unwrap();
        std::fs::create_dir_all(root.join(".out/pics")).unwrap();
        std::fs::write(root.join(".out/pics/p.png"), b"png bytes").unwrap();
        let mut e = edit();
        e.add.push(wit::PartWrite {
            name: "ppt/media/media1.mp4".into(),
            source: wit::PartSource::File("film.mp4".into()),
        });
        e.replace.push(wit::PartWrite {
            name: "ppt/media/image1.png".into(),
            source: wit::PartSource::Output("pics/p.png".into()),
        });
        let j = job(&root, "a.pptx", Some(sha(&before)), e).unwrap();
        assert!(matches!(run(&j).unwrap(), Done::Written { .. }));
        let parts = contents(&std::fs::read(root.join("a.pptx")).unwrap());
        assert_eq!(parts["ppt/media/media1.mp4"].len(), 3 << 20);
        assert_eq!(parts["ppt/media/image1.png"], b"png bytes");
        // A streamed source may not leave its folder.
        let mut e = edit();
        e.add.push(wit::PartWrite {
            name: "ppt/media/x.png".into(),
            source: wit::PartSource::Output("../a.pptx".into()),
        });
        assert!(job(&root, "a.pptx", Some(sha(&before)), e).is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn reads_one_consistent_version_within_its_caps() {
        let root = tree("read");
        let before = deck();
        std::fs::write(root.join("a.pptx"), &before).unwrap();
        let writes = Writes::default();
        let view = read_blocking(&writes, &root, Path::new("a.pptx"), &[], 0, 1 << 20).unwrap();
        assert_eq!(view.sha256, sha(&before));
        assert_eq!(view.size, before.len() as u64);
        assert_eq!(view.parts.len(), 4);
        assert!(view.data.is_empty());
        // The first named part from an offset, the rest from 0, cut at cap.
        let names = vec![
            "ppt/slides/slide1.xml".to_string(),
            CONTENT_TYPES.to_string(),
        ];
        let view = read_blocking(&writes, &root, Path::new("a.pptx"), &names, 7, 20).unwrap();
        assert_eq!(view.data[0].bytes, &SLIDE[7..27]);
        assert!(view.data[0].truncated);
        assert_eq!(view.data[1].bytes, b"");
        assert!(view.data[1].truncated);
        let err = read_blocking(&writes, &root, Path::new("a.pptx"), &["nope".into()], 0, 10)
            .unwrap_err();
        assert!(err.contains("no part"), "{err}");
        let many: Vec<String> = (0..=PARTS_NAMED_MAX).map(|i| format!("p{i}")).collect();
        assert!(read_blocking(&writes, &root, Path::new("a.pptx"), &many, 0, 10).is_err());
        // A package with more parts than a read lists.
        let names: Vec<String> = (0..=PARTS_LISTED_MAX)
            .map(|i| format!("p/{i}.xml"))
            .collect();
        let mut parts: Vec<(&str, &[u8])> = vec![(CONTENT_TYPES, TYPES)];
        parts.extend(names.iter().map(|n| (n.as_str(), &b""[..])));
        std::fs::write(root.join("many.pptx"), zip_of(&parts)).unwrap();
        let err = read_blocking(&writes, &root, Path::new("many.pptx"), &[], 0, 10).unwrap_err();
        assert!(err.contains("more than the 4096"), "{err}");
        // Symlinks refused for reads too.
        symlink(root.join("a.pptx"), root.join("l.pptx")).unwrap();
        let err = read_blocking(&writes, &root, Path::new("l.pptx"), &[], 0, 10).unwrap_err();
        assert!(err.contains("is a symlink"), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn rate_limits_per_plugin_and_workspace() {
        let writes = Writes::default();
        let now = Instant::now();
        for _ in 0..WRITES_PER_MINUTE {
            writes.take_at("p", "w", Kind::Write, now).unwrap();
        }
        let err = writes.take_at("p", "w", Kind::Write, now).unwrap_err();
        assert!(err.contains("at most 30 a minute"), "{err}");
        // Another workspace, and reads, have their own allowance.
        writes.take_at("p", "w2", Kind::Write, now).unwrap();
        writes.take_at("p", "w", Kind::Read, now).unwrap();
        // A minute on, the window is open again.
        writes.take_at("p", "w", Kind::Write, now + WINDOW).unwrap();
        for _ in 0..READS_PER_MINUTE - 1 {
            writes.take_at("q", "w", Kind::Read, now).unwrap();
        }
        assert!(writes.take_at("q", "w", Kind::Read, now).is_ok());
        assert!(writes.take_at("q", "w", Kind::Read, now).is_err());
    }
}
