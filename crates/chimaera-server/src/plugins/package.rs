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
//!   plugin's own output folder. The plugin must still be current (not
//!   switched off, removed, updated or revoked) when the write starts and
//!   again at the late check (`Checks::current`).
//! - **Names.** A target whose file name starts with `.` or `~$` is refused:
//!   a plugin can't make an office owner or lock file (which would make
//!   every reader see a deck as open) or a name another write's temp could
//!   use. A NEW file's path may not hold control or text-direction
//!   characters (an existing file's name is the person's own). The
//!   activity note is cleaned of both.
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
//!   the ones it was told about (a symlink, a directory or a hard-linked
//!   file found there is refused whatever its bytes). A new file is renamed
//!   with `RENAME_NOREPLACE` (`renameatx_np(RENAME_EXCL)` on macOS), so one
//!   that appeared meanwhile is never replaced; a filesystem without that
//!   flag (some NFS servers) falls back to the late check and a plain
//!   rename. **The race that remains:** for an existing file, a writer that
//!   replaces it between that last check and `renameat` (microseconds) loses
//!   its version. POSIX has no compare-and-rename, and Linux
//!   `renameat2(RENAME_EXCHANGE)` cannot close it either: exchanging puts
//!   the new file in place first, and the version swapped out can only be
//!   judged afterwards, when readers may already have seen the new one.
//!   Package writes are serialized daemon-wide (`Writes::writer`), so two
//!   plugin writes never interleave on one file.
//! - **On Windows** the same steps go through cap-std beneath the parent's
//!   handle (`create_temp`): no modes or owners to carry, a read-only target
//!   is refused, the link count and a version's file id (volume serial and
//!   file index) come from the open handle, and the move renames the temp
//!   by its handle (`rename_into`) to a full path taken from the parent's
//!   handle, with replacing off for a new file, so one that appeared
//!   meanwhile is never replaced there either.
//! - **What may be written.** A zip `zip_splice::read_archive` accepts, with
//!   `[Content_Types].xml`; never a CFB file (an encrypted or legacy Office
//!   file), a macro-enabled package or Strict Open XML, and never an edit
//!   that would make one. The content types and the root relationships
//!   (under any ASCII case of their names, as Office matches them; two
//!   spellings in one package are refused) are read whole, at most
//!   `CHECKED_PART_MAX` each, and judged as XML (`judge`): only UTF-8, no
//!   DOCTYPE (so no entity declarations), well-formed, at most
//!   `XML_ELEMENTS_MAX` elements; then every `ContentType`, and every
//!   relationship `Type` and `Target`, decoded (character references
//!   resolved) and compared ASCII-case-insensitively against
//!   `MACRO_MARKERS`, and a relationship `Type` against `STRICT_MARKER`. A
//!   part named `vbaProject.bin` is refused by name as well.
//! - **No new active content** (API 0.6, `active.rs`): a write is refused,
//!   naming what it added, when a part it writes can do something the
//!   package it starts from can do nowhere: embed an object or control (by
//!   relationship type and payload bytes), link outside the package other
//!   than by an http or https hyperlink, use a web hyperlink as a picture,
//!   media or data source, act other than by navigating the show
//!   (`ppaction://program`, `macro`, `hlinkfile`, `hlinkpres`, unknown
//!   ones), or hold a DDE field. A repeat of what the deck already does (a
//!   duplicated slide, with its own copy of a payload) is written, and a
//!   chart may bring its own macro-free data workbook. Judged on parsed,
//!   decoded XML after the parts are opened and before the temp exists. A
//!   template from the plugin's output folder has no baseline.
//! - **Caps.** The package ≤ `fs::MAX_PACKAGE_BYTES` from either origin
//!   (workspace or output folder), and so is the package plus every new
//!   part's bytes, summed from `fstat` before anything is deflated; ≤
//!   `zip_splice::MAX_EDITED_ENTRIES` parts per edit, of which ≤
//!   `STREAMED_PARTS_MAX` streamed (each with a `STREAM_BUFFER`); ≤
//!   `WRITE_BYTES_MAX` of part bytes in memory per write (a write's bytes
//!   and their deflated copies are held at once, and the daemon targets
//!   ~150 MB RSS); larger parts come as `file` / `output` sources and
//!   stream. Counts are checked before any per-part work. A package with
//!   more than `PARTS_LISTED_MAX` parts is refused from its end record,
//!   before its central directory is read. A read returns ≤ `READ_CAP`
//!   bytes and names ≤ `PARTS_NAMED_MAX`; a part is inflated no further than
//!   its declared size. Per (plugin, workspace): ≤ `WRITES_PER_MINUTE`
//!   writes, ≤ `READS_PER_MINUTE` reads, and ≤ `WRITE_BUDGET` bytes written
//!   in a rolling `BUDGET_WINDOW` (`Writes::room`, checked before the work
//!   against the projected size, counted when a write lands).
//! - **Off the reactor.** Every byte of file work runs on the blocking pool
//!   behind `fs::FILESYSTEM_WORK`, inside `HostState::host_work`, so hashing
//!   and splicing a large deck spends no guest budget (a read inside a
//!   view's `render` gets no grant). Reads first take one of `READERS`
//!   permits of their own (before `FILESYSTEM_WORK`, never inside it; at
//!   most `READER_WAIT`), so they can't fill the permits every UI file
//!   route waits on. A write runs as its own task: a caller abandoned
//!   mid-write still gets its write recorded, announced and logged.
//! - **After a write** it lands like any outside write: `git::mark_path_dirty`
//!   (git status, plugin file events, and the `fs_touched` broadcast that
//!   makes `/ws/events` clients watching the file re-stat it, so an open
//!   viewer reloads), then one activity entry (`kind: "package-write"`). A
//!   write over a held file says so there: the notice feed is session-scoped
//!   and its kinds are wire, so the Activity dialog is that write's surface.
//!
//! **What this does not protect against.**
//!
//! - Refusing new active content is not a proof that a deck is inert
//!   (`active.rs` lists what it does not catch). What the file could
//!   already do may stay, move and be repeated anywhere (Office asks before
//!   it uses each); an allowed web or mail link can point anywhere; kinds the scan does not
//!   know (Office add-ins, fields other than DDE, types Office adds later)
//!   and parts that are not XML (pictures, media, fonts) are not judged.
//! - A plugin that may only write learns things about files it can't read:
//!   a covered file's sha256 from `changed`, and part names from refusals.
//! - A daemon killed mid-write leaves its dot-temp beside the target; the
//!   target itself is never partial.
//! - A write stuck in the kernel on a stalled network filesystem holds the
//!   one writer (and a `FILESYSTEM_WORK` permit) until the call returns:
//!   later writes everywhere answer "another package write is still
//!   running" after `WRITER_WAIT`. If it returns, the late checks still run
//!   before the rename.

use std::collections::{HashMap, VecDeque};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(unix)]
use rustix::fs::{AtFlags, Mode, OFlags, RenameFlags};
use serde_json::{json, Value};

use super::holds::HoldBy;
use super::runtime::wit;
use super::Manifest;
use crate::download::Beneath;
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
/// Elements one checked part may have: a real deck's content types hold a
/// few hundred.
const XML_ELEMENTS_MAX: usize = 16_384;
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
/// Package reads at once, daemon-wide: each may hold a central directory,
/// an 8 MiB answer and hash a 256 MiB file, and they take their permit
/// before the daemon's shared `fs::FILESYSTEM_WORK`, so reads never fill
/// the permits every UI file route waits on.
const READERS: usize = 2;
/// How long a read waits for a reader.
const READER_WAIT: Duration = Duration::from_secs(30);
/// Bytes written per (plugin, workspace) in a rolling `BUDGET_WINDOW`: 30
/// writes a minute of a 256 MiB package would otherwise be ~7.5 GiB a
/// minute into the person's workspace.
const WRITE_BUDGET: u64 = 1 << 30;
const BUDGET_WINDOW: Duration = Duration::from_secs(10 * 60);
/// Parts one write may stream from files: each holds a descriptor and a
/// buffer, and is read twice (measured, then deflated) under the writer.
const STREAMED_PARTS_MAX: usize = 16;
const STREAM_BUFFER: usize = 64 << 10;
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

/// The version of the open `file` whose metadata is `meta`.
#[cfg(unix)]
fn file_key(_file: &File, meta: &std::fs::Metadata) -> FileKey {
    let ns = |s: i64, n: i64| i128::from(s) * 1_000_000_000 + i128::from(n);
    (
        meta.dev(),
        meta.ino(),
        meta.len(),
        ns(meta.mtime(), meta.mtime_nsec()),
        ns(meta.ctime(), meta.ctime_nsec()),
    )
}

/// Windows: the handle's volume serial and file index stand in for device
/// and inode (a replace makes a new index), the write time for mtime, and
/// the creation time for ctime, which Windows doesn't keep. A handle that
/// can't be asked keeps a zero id, so the times and size still decide.
#[cfg(windows)]
fn file_key(file: &File, meta: &std::fs::Metadata) -> FileKey {
    use std::os::windows::fs::MetadataExt;
    let (volume, index) = crate::fs::handle_info(file).map_or((0, 0), |info| {
        (
            u64::from(info.dwVolumeSerialNumber),
            (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        )
    });
    (
        volume,
        index,
        meta.len(),
        i128::from(meta.last_write_time()),
        i128::from(meta.creation_time()),
    )
}

/// Bytes written, with when.
type Spent = VecDeque<(Instant, u64)>;

/// Package writes and reads, daemon-wide (`plugin_platform.package`).
pub(crate) struct Writes {
    /// One package write at a time.
    writer: Arc<tokio::sync::Semaphore>,
    /// `READERS` package reads at a time.
    readers: Arc<tokio::sync::Semaphore>,
    /// Calls in the last minute, per (plugin, workspace).
    windows: Mutex<HashMap<(String, String), Windows>>,
    /// Bytes written in the last `BUDGET_WINDOW`, per (plugin, workspace).
    budgets: Mutex<HashMap<(String, String), Spent>>,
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
            readers: Arc::new(tokio::sync::Semaphore::new(READERS)),
            windows: Mutex::default(),
            budgets: Mutex::default(),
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

    /// Bytes (plugin, ws) wrote in the window ending `now`; older ones are
    /// forgotten.
    fn spent_at(&self, plugin: &str, ws: &str, now: Instant) -> u64 {
        let mut budgets = crate::lock(&self.budgets);
        budgets.retain(|_, q| {
            while q
                .front()
                .is_some_and(|(t, _)| now.duration_since(*t) >= BUDGET_WINDOW)
            {
                q.pop_front();
            }
            !q.is_empty()
        });
        budgets
            .get(&(plugin.to_string(), ws.to_string()))
            .map_or(0, |q| q.iter().map(|(_, n)| n).sum())
    }

    /// Whether (plugin, ws) may write up to `bytes` more now: refused in
    /// words when that would pass `WRITE_BUDGET` in the window. Writes are
    /// serialized (`writer`), so a check and the `spend` after it never
    /// interleave with another write's.
    pub(super) fn room(&self, plugin: &str, ws: &str, bytes: u64) -> Result<(), String> {
        self.room_at(plugin, ws, bytes, Instant::now())
    }

    fn room_at(&self, plugin: &str, ws: &str, bytes: u64, now: Instant) -> Result<(), String> {
        let spent = self.spent_at(plugin, ws, now);
        if spent < WRITE_BUDGET && spent.saturating_add(bytes) <= WRITE_BUDGET {
            return Ok(());
        }
        let minutes = BUDGET_WINDOW.as_secs() / 60;
        let adds = if bytes == 0 {
            String::new()
        } else {
            format!(
                " (this write could add up to {} MiB)",
                bytes.div_ceil(1 << 20)
            )
        };
        Err(format!(
            "this plugin has written {} MiB to this workspace in the last {minutes} minutes; at \
             most {} MiB in {minutes} minutes{adds}; try again later",
            spent >> 20,
            WRITE_BUDGET >> 20,
        ))
    }

    /// Count a landed write's `bytes` against (plugin, ws).
    pub(super) fn spend(&self, plugin: &str, ws: &str, bytes: u64) {
        self.spend_at(plugin, ws, bytes, Instant::now());
    }

    fn spend_at(&self, plugin: &str, ws: &str, bytes: u64, now: Instant) {
        crate::lock(&self.budgets)
            .entry((plugin.to_string(), ws.to_string()))
            .or_default()
            .push_back((now, bytes));
    }

    /// A turn among the `READERS`, waiting at most `wait`.
    async fn reader(&self, wait: Duration) -> Result<tokio::sync::OwnedSemaphorePermit, String> {
        tokio::time::timeout(wait, self.readers.clone().acquire_owned())
            .await
            .map_err(|_| "other package reads are still running; try again shortly".to_string())?
            .map_err(|_| "the package reader is closed".to_string())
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

/// Shown as written: no control character (C0, DEL, C1) and no direction
/// override or isolate (U+202A–202E, U+2066–2069), the rule `status/1`
/// text follows.
fn plain(c: char) -> bool {
    super::surfaces::plain_char(c, false)
}

/// A path as a plugin and the Activity dialog read it: `/`-separated on
/// every platform.
fn shown(rel: &Path) -> String {
    chimaera_core::paths::wire_path(rel)
}

/// `rel` as written, '/'-separated: what `writes` patterns match.
fn slash(rel: &Path) -> Result<String, String> {
    // By component: Windows joins them with `\`.
    rel.components()
        .map(|c| c.as_os_str().to_str())
        .collect::<Option<Vec<_>>>()
        .map(|parts| parts.join("/"))
        .ok_or_else(|| format!("{}: not UTF-8", rel.display()))
}

#[cfg(unix)]
fn open_dir(path: &Path, what: &str) -> Result<File, String> {
    rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map(File::from)
    .map_err(|e| format!("{what}: {e}"))
}

#[cfg(windows)]
fn open_dir(path: &Path, what: &str) -> Result<File, String> {
    crate::download::open_dir_path(path).map_err(|e| format!("{what}: {e}"))
}

/// A regular file `rel` beneath `root_fd` (`root` names it in messages),
/// with no symlink anywhere on the way.
fn open_file(root_fd: &File, root: &Path, rel: &Path) -> Result<(File, std::fs::Metadata), String> {
    let file = crate::download::open_beneath(root_fd, rel, Beneath::Any)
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

/// Decoded content types and relationship types (ASCII-lowercased) that
/// make a package carry code: VBA, Excel 4 macro sheets, ActiveX, add-ins.
const MACRO_MARKERS: &[&str] = &[
    "macroenabled",
    "vbaproject",
    "vnd.ms-excel.macrosheet",
    "intlmacrosheet",
    "vnd.ms-office.activex",
    "vnd.ms-excel.addin",
];
/// A relationship type under this names Strict Open XML.
const STRICT_MARKER: &str = "purl.oclc.org/ooxml";

/// A part whose contents decide what the package is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Checked {
    ContentTypes,
    RootRels,
}

impl Checked {
    /// By name, ASCII-case-insensitively: Office compares part names that
    /// way, so `[CONTENT_TYPES].XML` is the same part to it.
    fn of(name: &[u8]) -> Option<Checked> {
        if name.eq_ignore_ascii_case(CONTENT_TYPES.as_bytes()) {
            Some(Checked::ContentTypes)
        } else if name.eq_ignore_ascii_case(ROOT_RELS.as_bytes()) {
            Some(Checked::RootRels)
        } else {
            None
        }
    }
}

/// What a checked part says the package is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Plain,
    Macro,
    Strict,
}

/// Judge a checked part as XML: the attribute values Office acts on
/// (`ContentType` in the content types; `Type` and `Target` in the root
/// relationships), with character and predefined entity references
/// decoded, never the raw bytes, which `macro&#69;nabled` or UTF-16 slip
/// past. Only what this reader can judge the way Office reads it is
/// accepted: UTF-8 (a UTF-8 BOM at most), no DOCTYPE (so no entity
/// declarations), well-formed, at most `XML_ELEMENTS_MAX` elements. The
/// error says why, without the part's name.
fn judge(xml: &[u8], kind: Checked) -> Result<Verdict, String> {
    use quick_xml::events::Event;
    let not_utf8 = || "not UTF-8 (only UTF-8 XML is read)".to_string();
    let bad = |why: &dyn std::fmt::Display| format!("not well-formed XML ({why})");
    let xml = xml.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(xml);
    if xml.starts_with(&[0xFE, 0xFF]) || xml.starts_with(&[0xFF, 0xFE]) || xml.contains(&0) {
        return Err(not_utf8());
    }
    let text = std::str::from_utf8(xml).map_err(|_| not_utf8())?;
    let mut reader = quick_xml::Reader::from_str(text);
    let (mut depth, mut elements, mut verdict) = (0usize, 0usize, Verdict::Plain);
    loop {
        let event = reader.read_event().map_err(|e| bad(&e))?;
        let start = matches!(event, Event::Start(_));
        match event {
            Event::Eof => break,
            Event::Decl(decl) => {
                if let Some(encoding) = decl.encoding() {
                    let encoding = encoding.map_err(|e| bad(&e))?;
                    if !(encoding.eq_ignore_ascii_case(b"utf-8")
                        || encoding.eq_ignore_ascii_case(b"utf8"))
                    {
                        return Err(not_utf8());
                    }
                }
            }
            Event::DocType(_) => {
                return Err("it has a DOCTYPE, and entity declarations are refused".into());
            }
            Event::GeneralRef(r) => {
                if r.is_char_ref() {
                    r.resolve_char_ref().map_err(|e| bad(&e))?;
                } else {
                    let name = r.decode().map_err(|e| bad(&e))?;
                    if quick_xml::escape::resolve_predefined_entity(&name).is_none() {
                        return Err(bad(&format!("an undeclared entity &{name};")));
                    }
                }
            }
            Event::Start(e) | Event::Empty(e) => {
                elements += 1;
                if elements > XML_ELEMENTS_MAX {
                    return Err(format!(
                        "more than {XML_ELEMENTS_MAX} elements, too many to check"
                    ));
                }
                if start {
                    depth += 1;
                }
                for attr in e.attributes() {
                    let attr = attr.map_err(|e| bad(&e))?;
                    // Every value is decoded: an undeclared entity anywhere
                    // makes the part malformed.
                    let value = attr
                        .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                        .map_err(|e| bad(&e))?;
                    let key = attr.key.local_name();
                    let key = key.as_ref();
                    let (macro_judged, strict_judged) = match kind {
                        Checked::ContentTypes => (key.eq_ignore_ascii_case(b"ContentType"), false),
                        Checked::RootRels => {
                            let is_type = key.eq_ignore_ascii_case(b"Type");
                            (is_type || key.eq_ignore_ascii_case(b"Target"), is_type)
                        }
                    };
                    let value = value.to_ascii_lowercase();
                    if macro_judged && MACRO_MARKERS.iter().any(|m| value.contains(m)) {
                        verdict = Verdict::Macro;
                    } else if strict_judged
                        && value.contains(STRICT_MARKER)
                        && verdict == Verdict::Plain
                    {
                        verdict = Verdict::Strict;
                    }
                }
            }
            Event::End(_) => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    if depth != 0 {
        return Err(bad(&"an element is not closed"));
    }
    Ok(verdict)
}

/// `judge`, in words for `what` (the package or the edit) and the part.
fn judged(xml: &[u8], kind: Checked, what: &str, name: &str) -> Result<(), String> {
    match judge(xml, kind) {
        Ok(Verdict::Plain) => Ok(()),
        Ok(Verdict::Macro) => Err(format!(
            "{what}: {name} makes the package macro-enabled; only macro-free documents are \
             read and written"
        )),
        Ok(Verdict::Strict) => Err(format!(
            "{what}: {name} makes the package Strict Open XML, which is not read or written"
        )),
        Err(why) => Err(format!("{what}: {name} can't be checked: {why}")),
    }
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
    let archive = zip_splice::read_archive_within(r, len, PARTS_LISTED_MAX)
        .map_err(|e| splice_err(what, e))?;
    if archive.find(CONTENT_TYPES.as_bytes()).is_none() {
        return Err(format!(
            "{what}: not an Office package (no {CONTENT_TYPES})"
        ));
    }
    if archive.parts().any(|p| is_vba_project(p.name)) {
        return Err(format!(
            "{what}: a macro-enabled package (it has a VBA project); only macro-free documents \
             are read and written"
        ));
    }
    let checked: Vec<(usize, Checked, String)> = archive
        .parts()
        .enumerate()
        .filter_map(|(i, p)| {
            Checked::of(p.name).map(|k| (i, k, String::from_utf8_lossy(p.name).into_owned()))
        })
        .collect();
    for kind in [Checked::ContentTypes, Checked::RootRels] {
        if checked.iter().filter(|(_, k, _)| *k == kind).count() > 1 {
            return Err(format!(
                "{what}: two parts whose names differ only in case ({}), which Office reads as \
                 one; not read or written",
                checked
                    .iter()
                    .filter(|(_, k, _)| *k == kind)
                    .map(|(_, _, n)| n.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    for (index, kind, name) in &checked {
        let bytes = checked_part(r, &archive, *index, what, name)?;
        judged(&bytes, *kind, what, name)?;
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
        let key = file_key(&file, &meta);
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
        if file_key(&file, &after) == key {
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
    // At most `PARTS_LISTED_MAX` parts: `check_package` refuses more before
    // the central directory is read.
    let archive = check_package(&mut r, len, &what)?;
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
            Origin::Output(rel) => format!("output:{}", shown(rel)),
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
        /// The new file's size: what the write spends of `WRITE_BUDGET`.
        size: u64,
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
    // An office owner file (`~$talk.pptx`, LibreOffice's `.~lock.talk.pptx#`)
    // made by a plugin would make every reader see its deck as open; a
    // dot-name may also be another write's temp.
    let file_name = name.to_string_lossy();
    if file_name.starts_with('.') || file_name.starts_with("~$") {
        return Err(format!(
            "{written}: a file name starting with \".\" or \"~$\" is not written (those are \
             hidden, temporary and office lock files)"
        ));
    }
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
    // The counts first: nothing below is done per part before them.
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
    let streamed = edit
        .replace
        .iter()
        .chain(&edit.add)
        .filter(|p| !matches!(p.source, wit::PartSource::Bytes(_)))
        .count();
    if streamed > STREAMED_PARTS_MAX {
        return Err(format!(
            "the write streams {streamed} parts from files, more than the \
             {STREAMED_PARTS_MAX} a write may"
        ));
    }
    let note = match edit.note {
        // A character is at most 4 bytes: a longer note is refused before
        // it is copied.
        Some(note) if note.len() > NOTE_MAX * 4 => {
            return Err(format!("a note is at most {NOTE_MAX} characters"));
        }
        Some(note) => {
            // Plain text in the Activity dialog: no control characters, and
            // no direction overrides or isolates that would reorder it.
            let note: String = note
                .chars()
                .map(|c| if plain(c) { c } else { ' ' })
                .collect();
            let note = note.trim().to_string();
            if note.chars().count() > NOTE_MAX {
                return Err(format!("a note is at most {NOTE_MAX} characters"));
            }
            (!note.is_empty()).then_some(note)
        }
        None => None,
    };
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

/// What the blocking half asks of the daemon: may the plugin still act
/// (not switched off, removed, updated or revoked since the call began),
/// is the workspace still at this root, does a person hold the target now,
/// and may the plugin write this many more bytes (`Writes::room`).
pub(super) struct Checks<'a> {
    pub(super) current: &'a dyn Fn() -> Result<(), String>,
    pub(super) root_now: &'a dyn Fn() -> Option<PathBuf>,
    pub(super) held: &'a dyn Fn() -> Option<HoldBy>,
    pub(super) room: &'a dyn Fn(u64) -> Result<(), String>,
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
            #[cfg(unix)]
            let _ = rustix::fs::unlinkat(self.dir, &self.name, AtFlags::empty());
            #[cfg(windows)]
            let _ = crate::download::cap_dir(self.dir).and_then(|dir| dir.remove_file(&self.name));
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
/// descriptor, or an output file beneath the output folder's. Either is a
/// regular file of at most `MAX_PACKAGE_BYTES`.
fn open_from(
    root_fd: &File,
    job: &WriteJob,
    from: &Origin,
) -> Result<(File, std::fs::Metadata), String> {
    match from {
        Origin::Workspace(rel) => open_file(root_fd, &job.root, rel),
        Origin::Output(rel) => {
            let dir = open_dir(&job.output_dir, &from.shown())?;
            let file = crate::download::open_beneath(&dir, rel, Beneath::Any)
                .map_err(|e| format!("{}: {e}", from.shown()))?;
            let meta = file
                .metadata()
                .map_err(|e| format!("{}: {e}", from.shown()))?;
            if !meta.is_file() {
                return Err(format!("{}: not a regular file", from.shown()));
            }
            if meta.len() > MAX_PACKAGE_BYTES {
                return Err(format!(
                    "{}: too large ({} bytes, limit {MAX_PACKAGE_BYTES})",
                    from.shown(),
                    meta.len()
                ));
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

/// Open the edit's parts, and add what they bring to `bytes` (in memory or
/// streamed, uncompressed, as `fstat` tells a stream now). New contents for
/// the content types or the root relationships, under any spelling of
/// their names, are read whole and judged (they decide what the package
/// is).
fn open_parts<'a>(
    root_fd: &File,
    job: &WriteJob,
    list: &'a [(String, Part)],
    bytes: &mut u64,
) -> Result<Vec<(&'a str, Opened<'a>)>, String> {
    let mut out = Vec::with_capacity(list.len());
    for (name, part) in list {
        let checked = Checked::of(name.as_bytes());
        let opened = match part {
            Part::Bytes(b) => Opened::Bytes(std::borrow::Cow::Borrowed(b)),
            Part::Stream(from) => {
                let (file, meta) = open_from(root_fd, job, from)?;
                if meta.len() > zip_splice::MAX_STREAMED_ENTRY_BYTES {
                    return Err(format!("{}: too large for a part", from.shown()));
                }
                if checked.is_some() {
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
                    *bytes += meta.len();
                    Opened::Stream(BufReader::with_capacity(STREAM_BUFFER, file))
                }
            }
        };
        if let Opened::Bytes(b) = &opened {
            *bytes += b.len() as u64;
            if let Some(kind) = checked {
                if b.len() > CHECKED_PART_MAX {
                    return Err(format!(
                        "{name}: new contents over {} KiB, too large to check",
                        CHECKED_PART_MAX >> 10
                    ));
                }
                judged(b, kind, "the edit", name)?;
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
#[cfg(unix)]
fn open_target(parent: &File, name: &OsStr, what: &str) -> Result<Option<File>, String> {
    match rustix::fs::openat(
        parent,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    ) {
        Ok(fd) => Ok(Some(File::from(fd))),
        Err(rustix::io::Errno::NOENT) => Ok(None),
        Err(rustix::io::Errno::LOOP) => Err(format!(
            "{what} is a symlink — refused (no component of a path may be one)"
        )),
        Err(e) => Err(format!("{what}: {e}")),
    }
}

#[cfg(windows)]
fn open_target(parent: &File, name: &OsStr, what: &str) -> Result<Option<File>, String> {
    // ERROR_INVALID_NAME: a name Windows can't hold (a newline, say) is not
    // there, as on Unix; the new-name check then refuses it in words.
    const ERROR_INVALID_NAME: i32 = 123;
    match crate::download::open_beneath(parent, Path::new(name), Beneath::Any) {
        Ok(file) => Ok(Some(file)),
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound
                || e.raw_os_error() == Some(ERROR_INVALID_NAME) =>
        {
            Ok(None)
        }
        Err(e) => Err(format!("{what}: {e}")),
    }
}

/// A target that may be replaced: a regular file with one link (`file` is
/// the open target `meta` came from).
fn check_target(file: &File, meta: &std::fs::Metadata, what: &str) -> Result<(), String> {
    if !meta.is_file() {
        return Err(format!("{what}: not a regular file"));
    }
    // Windows won't rename over a read-only file.
    #[cfg(windows)]
    if meta.permissions().readonly() {
        return Err(format!("{what}: read-only; refused"));
    }
    if crate::fs::file_hard_linked(file).map_err(|e| format!("{what}: {e}"))? {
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
    (checks.current)()?;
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
    let parent = crate::download::open_beneath(&root_fd, parent_rel, Beneath::Dir)
        .map_err(|e| super::hostfns::refused(&job.root, parent_rel, e))?;

    // The target now, and the version check against `expect`.
    let mut target = open_target(&parent, name, &what)?;
    let mut seen: Option<(std::fs::Metadata, String)> = None;
    // The version `seen` was taken at, kept apart from the handle it came
    // from: the late check compares a fresh open against it.
    let mut seen_key: Option<FileKey> = None;
    if let Some(file) = target.as_mut() {
        let meta = file.metadata().map_err(|e| format!("{what}: {e}"))?;
        check_target(file, &meta, &what)?;
        if job.source.is_some() && job.expect.is_none() {
            // A new file was asked for, and one is there.
            return Ok(Done::Changed(None));
        }
        let key = file_key(file, &meta);
        let hash = hash_or(file, &what)?;
        let after = file.metadata().map_err(|e| format!("{what}: {e}"))?;
        if file_key(file, &after) != key {
            return Ok(Done::Changed(Some(hash_or(file, &what)?)));
        }
        if job.expect.as_deref() != Some(hash.as_str()) {
            return Ok(Done::Changed(Some(hash)));
        }
        seen = Some((meta, hash));
        seen_key = Some(key);
    } else if job.expect.is_some() {
        return Ok(Done::Changed(None));
    } else if let Some(c) = job.target.to_string_lossy().chars().find(|c| !plain(*c)) {
        // A name the plugin makes up is shown in file lists and the
        // Activity dialog; an existing file's name is the person's own.
        return Err(format!(
            "{}: a new file's path may not hold control or text-direction characters \
             (found U+{:04X})",
            what.escape_debug(),
            u32::from(c)
        ));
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
    // What the output could reach, before anything is deflated: the package
    // plus every new part's bytes (an over-count when parts are replaced or
    // removed, which errs toward refusing).
    let mut projected = source_meta.len();
    let mut replace = open_parts(&root_fd, job, &job.replace, &mut projected)?;
    let mut add = open_parts(&root_fd, job, &job.add, &mut projected)?;
    if projected > MAX_PACKAGE_BYTES {
        return Err(format!(
            "{what}: the package and its new parts come to {projected} bytes, over the \
             {MAX_PACKAGE_BYTES}-byte limit for a package; nothing was written"
        ));
    }
    (checks.room)(projected)?;
    // Before the temp exists: a refusal leaves nothing behind. A template
    // from the plugin's own output folder has no baseline; the target or a
    // workspace source is its own.
    {
        let baseline = match &job.source {
            Some(Origin::Output(_)) => super::active::Baseline::Empty,
            _ => super::active::Baseline::Package,
        };
        fn new<'b>(list: &'b mut [(&str, Opened<'_>)]) -> Vec<(&'b str, super::active::New<'b>)> {
            list.iter_mut()
                .map(|(name, opened)| {
                    let content = match opened {
                        Opened::Bytes(b) => super::active::New::Bytes(b),
                        Opened::Stream(r) => super::active::New::Stream(r),
                    };
                    (*name, content)
                })
                .collect()
        }
        super::active::refuse_added(
            &mut source,
            &archive,
            baseline,
            &mut new(&mut replace),
            &mut new(&mut add),
            &job.remove,
        )
        .map_err(|why| format!("{what}: {why}"))?;
    }

    // The temp, beside the target in the same descriptor.
    let tmp_name = crate::fs::temp_name(name);
    let tmp = create_temp(&parent, &tmp_name, seen.as_ref().map(|(meta, _)| meta))
        .map_err(|e| format!("{what}: could not create a temporary file beside it: {e}"))?;
    let mut temp = TempAt {
        dir: &parent,
        name: tmp_name,
        armed: true,
    };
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
    let new_size = tmp.metadata().map_err(|e| format!("{what}: {e}"))?.len();
    drop(tmp);
    drop(source);
    drop(replace);
    drop(add);
    // The package read must not have changed under the splice.
    let source_now = source_file
        .metadata()
        .map_err(|e| format!("{source_what}: {e}"))?;
    if file_key(&source_file, &source_now) != file_key(&source_file, &source_meta) {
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

    // As late as possible: the plugin, the workspace, the hold, the version
    // on disk.
    (checks.current)()?;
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
        (Some(_), Some(mut now)) => {
            let now_meta = now.metadata().map_err(|e| format!("{what}: {e}"))?;
            if Some(file_key(&now, &now_meta)) != seen_key {
                check_target(&now, &now_meta, &what)?;
                let hash = hash_or(&mut now, &what)?;
                if job.expect.as_deref() != Some(hash.as_str()) {
                    return Ok(Done::Changed(Some(hash)));
                }
            }
        }
        (None, None) => {}
    }

    // A new file: never over one that appeared since the check.
    let moved = rename_into(&parent, &temp.name, name, seen.is_none())
        .map_err(|e| format!("{what}: could not move the new version into place: {e}"))?;
    if !moved {
        return Ok(Done::Changed(None));
    }
    temp.armed = false;
    // Best effort: some filesystems refuse to sync a directory.
    let _ = parent.sync_all();
    Ok(Done::Written {
        hash: new_hash,
        size: new_size,
        old: seen.map(|(_, h)| h),
        over_hold,
    })
}

/// The temp beside the target in `parent`, created exclusively, born with
/// the target's mode (0644 for a new file) and given its owner where
/// allowed.
#[cfg(unix)]
fn create_temp(
    parent: &File,
    name: &OsStr,
    target: Option<&std::fs::Metadata>,
) -> std::io::Result<File> {
    let mode = target.map_or(0o644, |meta| meta.permissions().mode() & 0o7777);
    let fd = rustix::fs::openat(
        parent,
        name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(mode as _),
    )?;
    let tmp = File::from(fd);
    if let Some(meta) = target {
        crate::fs::carry_owner(&tmp, meta);
    }
    // The open's mode was filtered by the umask.
    let _ = tmp.set_permissions(std::fs::Permissions::from_mode(mode));
    Ok(tmp)
}

/// Windows: created exclusively beneath `parent` (cap-std confines the
/// name to it); there are no modes or owners to carry.
#[cfg(windows)]
fn create_temp(
    parent: &File,
    name: &OsStr,
    _target: Option<&std::fs::Metadata>,
) -> std::io::Result<File> {
    let mut options = cap_std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    crate::download::cap_dir(parent)?
        .open_with(name, &options)
        .map(cap_std::fs::File::into_std)
}

/// Move the temp `from` onto `to` within `parent`. A `new_file` never
/// replaces one that appeared since the check: `Ok(false)` then.
#[cfg(unix)]
fn rename_into(parent: &File, from: &OsStr, to: &OsStr, new_file: bool) -> std::io::Result<bool> {
    let renamed = if new_file {
        match rustix::fs::renameat_with(parent, from, parent, to, RenameFlags::NOREPLACE) {
            Err(rustix::io::Errno::EXIST) => return Ok(false),
            Err(
                rustix::io::Errno::INVAL | rustix::io::Errno::NOSYS | rustix::io::Errno::NOTSUP,
            ) => rustix::fs::renameat(parent, from, parent, to),
            other => other,
        }
    } else {
        rustix::fs::renameat(parent, from, parent, to)
    };
    renamed?;
    Ok(true)
}

/// Windows: the temp, opened beneath `parent` without following a link, is
/// renamed by its handle (`FileRenameInfo`) to `to` in the folder `parent`
/// names now. A new file is renamed with `ReplaceIfExists` off, which fails
/// with `ERROR_ALREADY_EXISTS` on one that appeared since the check, as
/// `RENAME_NOREPLACE` does on Unix. The destination is a full path taken from
/// `parent`'s handle: kernel32 resolves a bare name against the process's
/// current folder and refuses a name relative to a `RootDirectory` handle.
#[cfg(windows)]
fn rename_into(parent: &File, from: &OsStr, to: &OsStr, new_file: bool) -> std::io::Result<bool> {
    use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
    use cap_std::fs::OpenOptionsExt;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::ERROR_ALREADY_EXISTS;
    use windows_sys::Win32::Storage::FileSystem::{
        FileRenameInfo, SetFileInformationByHandle, DELETE, FILE_READ_ATTRIBUTES, FILE_RENAME_INFO,
    };

    // Read-attributes: cap-std stats the handle to refuse a link.
    let mut options = cap_std::fs::OpenOptions::new();
    options
        .access_mode(DELETE | FILE_READ_ATTRIBUTES)
        .follow(FollowSymlinks::No);
    let temp = crate::download::cap_dir(parent)?
        .open_with(from, &options)?
        .into_std();
    let mut dest: Vec<u16> = final_path(parent)?;
    dest.push(u16::from(b'\\'));
    dest.extend(to.encode_wide());
    let name_bytes = dest.len() * 2;
    let size = std::mem::offset_of!(FILE_RENAME_INFO, FileName) + name_bytes;
    // u64 words keep the struct's handle field aligned; the extra word
    // leaves room for a terminator the call doesn't need but tolerates.
    let mut buf = vec![0u64; size.div_ceil(8) + 1];
    let info = buf.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: `buf` is zeroed, aligned for FILE_RENAME_INFO and holds its
    // header plus `dest`; the name is copied in bounds, and the handle is
    // the open temp's for the whole call.
    let ok = unsafe {
        (*info).Anonymous.ReplaceIfExists = !new_file;
        (*info).FileNameLength = name_bytes as u32;
        std::ptr::copy_nonoverlapping(
            dest.as_ptr(),
            std::ptr::addr_of_mut!((*info).FileName).cast::<u16>(),
            dest.len(),
        );
        SetFileInformationByHandle(
            temp.as_raw_handle(),
            FileRenameInfo,
            info.cast(),
            (buf.len() * 8) as u32,
        )
    };
    if ok == 0 {
        let err = std::io::Error::last_os_error();
        if new_file && err.raw_os_error() == Some(ERROR_ALREADY_EXISTS as i32) {
            return Ok(false);
        }
        return Err(err);
    }
    Ok(true)
}

/// The folder `dir` names now, as a `\\?\` path in UTF-16 (no terminator).
#[cfg(windows)]
fn final_path(dir: &File) -> std::io::Result<Vec<u16>> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{GetFinalPathNameByHandleW, VOLUME_NAME_DOS};
    let mut buf = vec![0u16; 512];
    loop {
        // SAFETY: the handle is `dir`'s for the call, and the buffer's
        // length is passed with it.
        let n = unsafe {
            GetFinalPathNameByHandleW(
                dir.as_raw_handle(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                VOLUME_NAME_DOS,
            )
        } as usize;
        if n == 0 {
            return Err(std::io::Error::last_os_error());
        }
        if n < buf.len() {
            buf.truncate(n);
            return Ok(buf);
        }
        // Too small: `n` is the length needed, terminator included.
        buf.resize(n, 0);
    }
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
        ..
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

/// `package-read`, off the reactor: one of `READERS` reads daemon-wide,
/// taken before the shared `fs::FILESYSTEM_WORK` permit (never inside it),
/// and held by the blocking work itself, so a read abandoned by its caller
/// still counts until its file work ends.
pub(super) async fn read(
    app: Arc<AppState>,
    root: PathBuf,
    rel: PathBuf,
    parts: Vec<String>,
    offset: u64,
    cap: u32,
) -> Result<wit::PackageView, String> {
    if parts.len() > PARTS_NAMED_MAX {
        return Err(format!(
            "at most {PARTS_NAMED_MAX} parts a read ({} named)",
            parts.len()
        ));
    }
    let reader = app.plugin_platform.package.reader(READER_WAIT).await?;
    super::hostfns::blocking(move || {
        let _reader = reader;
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
/// asked is abandoned; `m` is the build that asked, checked again inside
/// the write (`Checks::current`), so one switched off, removed, updated or
/// revoked while it waited writes nothing.
pub(super) async fn write(
    app: Arc<AppState>,
    m: Arc<Manifest>,
    job: WriteJob,
) -> Result<wit::WriteOutcome, String> {
    // Refused before any wait when the window is already spent.
    app.plugin_platform.package.room(&job.plugin, &job.ws, 0)?;
    let task = tokio::spawn(async move {
        let writer = app.plugin_platform.package.writer.clone();
        let turn = tokio::time::timeout(WRITER_WAIT, writer.acquire_owned())
            .await
            .map_err(|_| "another package write is still running; try again shortly".to_string())?
            .map_err(|_| "the package writer is closed".to_string())?;
        let work = app.clone();
        let (done, job) = super::hostfns::blocking(move || {
            let _turn = turn;
            let package = &work.plugin_platform.package;
            let current = || super::hostfns::build_current(&work, Some(&m), Some(&job.ws));
            let root_now = || crate::lock(&work.workspaces).get(&job.ws).map(|w| w.root);
            let held = || super::holds::held_blocking(&work, &job.root, &job.target);
            let room = |bytes| package.room(&job.plugin, &job.ws, bytes);
            let done = write_blocking(
                &job,
                &Checks {
                    current: &current,
                    root_now: &root_now,
                    held: &held,
                    room: &room,
                },
            );
            // Counted while the writer is still held: the next write's
            // `room` sees it.
            if let Ok(Done::Written { size, .. }) = &done {
                package.spend(&job.plugin, &job.ws, *size);
            }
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
    #[cfg(unix)]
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
        let dir = chimaera_core::test_support::temp_path(format!(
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
            &manifest(&["*.pptx", "decks/**/*.potx"], true),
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
                current: &|| Ok(()),
                root_now: &root_now,
                held: &held,
                room: &|_| Ok(()),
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
                size: after.len() as u64,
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

    // Windows files have no mode.
    #[cfg(unix)]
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
        let m = manifest(&["*.pptx", "decks/**/*.potx"], true);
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
        // A glob miss: `*.potx` only under decks/.
        assert!(
            p("notes/a.potx", &m).contains("no [access] writes pattern"),
            "{}",
            p("notes/a.potx", &m)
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
            "decks/q/a.potx",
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
            b"<Types><Default Extension=\"bin\" ContentType=\"application/vnd.ms-office.vbaProject\"/></Types>",
        ));
        let err = written_with(&root, &deck(), to_macro).unwrap_err();
        assert!(err.contains("macro-enabled"), "{err}");
        let mut to_strict = edit();
        to_strict.replace.push(bytes(
            ROOT_RELS,
            b"<Relationships><Relationship Id=\"r\" Type=\"http://purl.oclc.org/ooxml/x\" Target=\"p.xml\"/></Relationships>",
        ));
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

    /// Content types and root relationships that say "macro-enabled" or
    /// "Strict" in a form a byte scan misses: character references, UTF-16,
    /// a DOCTYPE, upper case. Each is refused as a source and as new bytes.
    #[test]
    fn refuses_macro_and_strict_markers_however_they_are_spelled() {
        let root = tree("spelled");
        let types = |ct: &str| {
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/ppt/presentation.xml\" ContentType=\"{ct}\"/></Types>"
            )
            .into_bytes()
        };
        let macro_forms: Vec<Vec<u8>> = vec![
            types("application/vnd.ms-powerpoint.presentation.macro&#69;nabled.main+xml"),
            types("application/vnd.ms-powerpoint.presentation.macro&#x45;nabled.main+xml"),
            types("application/vnd.ms-office.vba&#80;roject"),
            types("APPLICATION/VND.MS-POWERPOINT.PRESENTATION.MACROENABLED.MAIN+XML"),
            types("application/vnd.ms-excel.intlmacrosheet"),
            types("application/vnd.ms-excel.macrosheet+xml"),
            types("application/vnd.ms-office.activeX+xml"),
            types("application/vnd.ms-excel.addin.macroEnabled.main+xml"),
        ];
        for form in &macro_forms {
            let file = zip_of(&[(CONTENT_TYPES, form), ("ppt/slides/slide1.xml", SLIDE)]);
            let err = written_with(&root, &file, one_edit()).unwrap_err();
            assert!(err.contains("macro-enabled"), "{err}");
            let mut e = edit();
            e.replace.push(bytes(CONTENT_TYPES, form));
            let err = written_with(&root, &deck(), e).unwrap_err();
            assert!(err.contains("macro-enabled"), "{err}");
        }
        // UTF-16 (a BOM and NULs), an encoding declared other than UTF-8, a
        // DOCTYPE with an entity, malformed XML: not judged, refused.
        let utf16: Vec<u8> = std::iter::once(0xFEFFu16)
            .chain(
                String::from_utf8(types(
                    "application/vnd.ms-powerpoint.presentation.macroEnabled.main+xml",
                ))
                .unwrap()
                .encode_utf16(),
            )
            .flat_map(u16::to_le_bytes)
            .collect();
        let declared = String::from_utf8(types("application/xml"))
            .unwrap()
            .replace("UTF-8", "utf-16")
            .into_bytes();
        let doctype = b"<?xml version=\"1.0\"?><!DOCTYPE Types [<!ENTITY m \"macroEnabled\">]><Types><Override PartName=\"/p.xml\" ContentType=\"application/x.&m;.main+xml\"/></Types>".to_vec();
        let malformed = b"<Types><Override ContentType=\"a/b\"></Types>".to_vec();
        let unknown = b"<Types><Override ContentType=\"a/&bogus;\"/></Types>".to_vec();
        let unclosed = b"<Types><Override ContentType=\"a/b\"/>".to_vec();
        for (form, says) in [
            (&utf16, "not UTF-8"),
            (&declared, "not UTF-8"),
            (&doctype, "DOCTYPE"),
            (&malformed, "not well-formed XML"),
            (&unknown, "not well-formed XML"),
            (&unclosed, "not well-formed XML"),
        ] {
            let file = zip_of(&[(CONTENT_TYPES, form), ("ppt/slides/slide1.xml", SLIDE)]);
            let err = written_with(&root, &file, one_edit()).unwrap_err();
            assert!(err.contains(says), "{says}: {err}");
            let mut e = edit();
            e.replace.push(bytes(CONTENT_TYPES, form));
            let err = written_with(&root, &deck(), e).unwrap_err();
            assert!(err.contains(says), "{says}: {err}");
        }
        // Strict, by a relationship type spelled with a reference.
        let strict = b"<Relationships><Relationship Id=\"r1\" Type=\"http://purl.oclc.org/&#111;oxml/officeDocument/relationships/officeDocument\" Target=\"ppt/presentation.xml\"/></Relationships>";
        let mut e = edit();
        e.replace.push(bytes(ROOT_RELS, strict));
        let err = written_with(&root, &deck(), e).unwrap_err();
        assert!(err.contains("Strict"), "{err}");
        // A root relationship to a VBA project.
        let vba_rel = b"<Relationships><Relationship Id=\"r1\" Type=\"http://schemas.microsoft.com/office/2006/relationships/vba&#80;roject\" Target=\"x.bin\"/></Relationships>";
        let mut e = edit();
        e.replace.push(bytes(ROOT_RELS, vba_rel));
        let err = written_with(&root, &deck(), e).unwrap_err();
        assert!(err.contains("macro-enabled"), "{err}");
        // Too many elements to judge.
        let mut flood = String::from("<Types>");
        for i in 0..=XML_ELEMENTS_MAX {
            flood.push_str(&format!(
                "<Default Extension=\"e{i}\" ContentType=\"a/b\"/>"
            ));
        }
        flood.push_str("</Types>");
        let mut e = edit();
        e.replace.push(bytes(CONTENT_TYPES, flood.as_bytes()));
        let err = written_with(&root, &deck(), e).unwrap_err();
        assert!(err.contains("elements"), "{err}");
        // The plain, macro-free forms still pass, with a UTF-8 BOM too.
        let mut bom = vec![0xEF, 0xBB, 0xBF];
        bom.extend(types(
            "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml",
        ));
        let mut e = edit();
        e.replace.push(bytes(CONTENT_TYPES, &bom));
        assert!(matches!(
            written_with(&root, &deck(), e).unwrap(),
            Done::Written { .. }
        ));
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
        #[cfg(unix)]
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

    // Symlinks need privileges on Windows (`refuses_a_hard_linked_target`
    // covers the hard link there).
    #[cfg(unix)]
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

    /// Every platform, Windows included: the link count comes from the
    /// open target's handle.
    #[test]
    fn refuses_a_hard_linked_target() {
        let root = tree("hardlink");
        let real = tree("hardlink-real");
        let before = deck();
        std::fs::write(real.join("a.pptx"), &before).unwrap();
        std::fs::hard_link(real.join("a.pptx"), root.join("h.pptx")).unwrap();
        let err = run(&job(&root, "h.pptx", Some(sha(&before)), one_edit()).unwrap()).unwrap_err();
        assert!(err.contains("hard links"), "{err}");
        assert_eq!(std::fs::read(real.join("a.pptx")).unwrap(), before);
        assert_eq!(entries(&root), ["h.pptx"]);
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(real);
    }

    /// The move itself: a new file never replaces one already there, and an
    /// update does. A parent renamed after it was opened keeps the write on
    /// Unix (the rename follows the descriptor); on Windows the open handle,
    /// which doesn't share delete, keeps the parent from being renamed at
    /// all, so the final path read from it stays the folder that was opened.
    #[test]
    fn the_move_never_replaces_a_file_that_appeared() {
        let root = tree("move");
        std::fs::create_dir(root.join("d")).unwrap();
        let parent = crate::download::open_dir_path(&root.join("d")).unwrap();
        std::fs::write(root.join("d/.t1"), b"new").unwrap();
        std::fs::write(root.join("d/a.pptx"), b"theirs").unwrap();
        let moved = rename_into(&parent, OsStr::new(".t1"), OsStr::new("a.pptx"), true).unwrap();
        assert!(!moved, "a new file never replaces one that appeared");
        assert_eq!(std::fs::read(root.join("d/a.pptx")).unwrap(), b"theirs");
        assert_eq!(std::fs::read(root.join("d/.t1")).unwrap(), b"new");
        assert!(rename_into(&parent, OsStr::new(".t1"), OsStr::new("a.pptx"), false).unwrap());
        assert_eq!(std::fs::read(root.join("d/a.pptx")).unwrap(), b"new");
        std::fs::write(root.join("d/.t2"), b"fresh").unwrap();
        #[cfg(unix)]
        let now = {
            std::fs::rename(root.join("d"), root.join("e")).unwrap();
            root.join("e")
        };
        #[cfg(windows)]
        let now = {
            std::fs::rename(root.join("d"), root.join("e"))
                .expect_err("an opened parent can't be renamed on Windows");
            root.join("d")
        };
        assert!(rename_into(&parent, OsStr::new(".t2"), OsStr::new("b.pptx"), true).unwrap());
        assert_eq!(std::fs::read(now.join("b.pptx")).unwrap(), b"fresh");
        assert_eq!(entries(&now), ["a.pptx", "b.pptx"]);
        drop(parent);
        let _ = std::fs::remove_dir_all(root);
    }

    /// The parent swapped for a symlink after it was opened: the write
    /// stays in the directory it opened (now moved aside), never the link's
    /// target.
    // Symlinks need privileges on Windows.
    #[cfg(unix)]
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
        // Symlinks refused for reads too (making one needs privileges on
        // Windows).
        #[cfg(unix)]
        {
            symlink(root.join("a.pptx"), root.join("l.pptx")).unwrap();
            let err = read_blocking(&writes, &root, Path::new("l.pptx"), &[], 0, 10).unwrap_err();
            assert!(err.contains("is a symlink"), "{err}");
        }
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

    /// `write_blocking` with every check given.
    fn run_checks(
        job: &WriteJob,
        current: &dyn Fn() -> Result<(), String>,
        root_now: &dyn Fn() -> Option<PathBuf>,
        held: &dyn Fn() -> Option<HoldBy>,
        room: &dyn Fn(u64) -> Result<(), String>,
    ) -> Result<Done, String> {
        write_blocking(
            job,
            &Checks {
                current,
                root_now,
                held,
                room,
            },
        )
    }

    /// A check that answers `first` the first time and `then` after.
    fn flips<T: Clone>(first: T, then: T) -> impl Fn() -> T {
        let calls = std::cell::Cell::new(0);
        move || {
            calls.set(calls.get() + 1);
            if calls.get() == 1 {
                first.clone()
            } else {
                then.clone()
            }
        }
    }

    /// `prepare` for a write from `source`.
    fn from_source(
        root: &Path,
        target: &str,
        source: &str,
        e: wit::PackageEdit,
    ) -> Result<WriteJob, String> {
        prepare(
            &manifest(&["*.pptx"], true),
            true,
            root.to_path_buf(),
            root.join(".out"),
            "w1",
            None,
            target,
            Some(source.into()),
            None,
            e,
        )
    }

    fn sparse(path: &Path, len: u64) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        File::create(path).unwrap().set_len(len).unwrap();
    }

    fn output(name: &str) -> wit::PartWrite {
        wit::PartWrite {
            name: format!("ppt/media/{name}"),
            source: wit::PartSource::Output(name.into()),
        }
    }

    /// M2: a template from the output folder is held to the package cap
    /// like a workspace file, the unchanged copy included.
    #[test]
    fn a_source_from_either_origin_is_held_to_the_package_cap() {
        let root = tree("srccap");
        sparse(&root.join(".out/big.pptx"), MAX_PACKAGE_BYTES + 1);
        sparse(&root.join("big.pptx"), MAX_PACKAGE_BYTES + 1);
        for source in ["output:big.pptx", "big.pptx"] {
            let j = from_source(&root, "n.pptx", source, edit()).unwrap();
            let err = run(&j).unwrap_err();
            assert!(err.contains("too large"), "{source}: {err}");
        }
        assert!(!root.join("n.pptx").exists());
        // Within the cap, the unchanged copy is written.
        std::fs::write(root.join(".out/t.potx"), deck()).unwrap();
        let j = from_source(&root, "n.pptx", "output:t.potx", edit()).unwrap();
        assert!(
            matches!(run(&j).unwrap(), Done::Written { size, .. } if size == deck().len() as u64)
        );
        assert_eq!(std::fs::read(root.join("n.pptx")).unwrap(), deck());
        let _ = std::fs::remove_dir_all(root);
    }

    /// M2: bytes written per plugin and workspace in ten minutes.
    #[test]
    fn writes_spend_a_byte_budget_per_plugin_and_workspace() {
        let writes = Writes::default();
        let now = Instant::now();
        writes.spend_at("p", "w", WRITE_BUDGET - (1 << 20), now);
        assert!(writes.room_at("p", "w", 1 << 20, now).is_ok());
        let err = writes.room_at("p", "w", (1 << 20) + 1, now).unwrap_err();
        assert!(err.contains("at most 1024 MiB in 10 minutes"), "{err}");
        assert!(err.contains("could add up to 2 MiB"), "{err}");
        writes.spend_at("p", "w", 1 << 20, now);
        let err = writes.room_at("p", "w", 0, now).unwrap_err();
        assert!(err.contains("written 1024 MiB"), "{err}");
        // Another plugin or workspace has its own budget; the window rolls.
        assert!(writes.room_at("p", "w2", 1 << 20, now).is_ok());
        assert!(writes.room_at("q", "w", 1 << 20, now).is_ok());

        // Refused inside the write before anything is spliced: no temp.
        let root = tree("budget");
        let before = deck();
        std::fs::write(root.join("a.pptx"), &before).unwrap();
        let j = job(&root, "a.pptx", Some(sha(&before)), one_edit()).unwrap();
        let root_now = || Some(root.clone());
        let room = |bytes: u64| writes.room_at("p", "w", bytes, now);
        let err = run_checks(&j, &|| Ok(()), &root_now, &|| None, &room).unwrap_err();
        assert!(err.contains("try again later"), "{err}");
        assert_eq!(entries(&root), ["a.pptx"]);
        assert_eq!(std::fs::read(root.join("a.pptx")).unwrap(), before);
        // Ten minutes on, the window has rolled.
        assert!(writes
            .room_at("p", "w", 1 << 20, now + BUDGET_WINDOW)
            .is_ok());
        let _ = std::fs::remove_dir_all(root);
    }

    /// M3: at most `STREAMED_PARTS_MAX` streamed parts, and streams whose
    /// sizes add up past the package cap are refused before any deflate.
    #[test]
    fn streamed_parts_are_counted_and_measured_before_any_work() {
        let root = tree("streams");
        let before = deck();
        std::fs::write(root.join("a.pptx"), &before).unwrap();
        let mut e = edit();
        e.add = (0..=STREAMED_PARTS_MAX).map(|_| output("p.png")).collect();
        let err = job(&root, "a.pptx", Some(sha(&before)), e)
            .map(|_| ())
            .unwrap_err();
        assert!(err.contains("more than the 16 a write may"), "{err}");
        // Two sparse 200 MiB files: 400 MiB of parts, refused at once (a
        // deflate of them would take seconds).
        sparse(&root.join(".out/v1.mp4"), 200 << 20);
        sparse(&root.join(".out/v2.mp4"), 200 << 20);
        let mut e = edit();
        e.add = vec![output("v1.mp4"), output("v2.mp4")];
        let j = job(&root, "a.pptx", Some(sha(&before)), e).unwrap();
        let started = Instant::now();
        let err = run(&j).unwrap_err();
        assert!(err.contains("over the 268435456-byte limit"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(entries(&root), [".out", "a.pptx"]);
        let _ = std::fs::remove_dir_all(root);
    }

    /// S1: a plugin switched off, removed, updated or revoked while its write
    /// waited writes nothing, whether that is seen first or at the late
    /// check.
    #[test]
    fn a_plugin_no_longer_current_writes_nothing() {
        let root = tree("current");
        let before = deck();
        std::fs::write(root.join("a.pptx"), &before).unwrap();
        let j = job(&root, "a.pptx", Some(sha(&before)), one_edit()).unwrap();
        let root_now = || Some(root.clone());
        let gone = || Err::<(), _>("Pkg is not switched on in this workspace".to_string());
        let err = run_checks(&j, &gone, &root_now, &|| None, &|_| Ok(())).unwrap_err();
        assert!(err.contains("not switched on"), "{err}");
        let late = flips(Ok(()), Err("Pkg was updated; call again".to_string()));
        let err = run_checks(&j, &late, &root_now, &|| None, &|_| Ok(())).unwrap_err();
        assert!(err.contains("was updated"), "{err}");
        assert_eq!(std::fs::read(root.join("a.pptx")).unwrap(), before);
        assert_eq!(entries(&root), ["a.pptx"]);
        let _ = std::fs::remove_dir_all(root);
    }

    /// S2: a plugin can't make an office owner file, a lock file or a
    /// dot-name (another write's temp is one).
    #[test]
    fn refuses_owner_lock_and_dot_names_as_targets() {
        let root = tree("owner");
        for target in [
            "~$talk.pptx",
            "decks/~$talk.pptx",
            ".talk.pptx",
            ".~lock.talk.pptx",
        ] {
            let err = from_source(&root, target, "output:t.potx", edit())
                .map(|_| ())
                .unwrap_err();
            assert!(
                err.contains("starting with \".\" or \"~$\""),
                "{target}: {err}"
            );
        }
        // A source may be named so: reading one is harmless.
        assert!(from_source(&root, "talk.pptx", "output:~$t.potx", edit()).is_ok());
        let _ = std::fs::remove_dir_all(root);
    }

    /// S8: the note is cleaned of control and direction characters; a new
    /// file's path may not hold them, an existing file's may (it is the
    /// person's).
    #[test]
    fn hidden_characters_never_reach_the_activity_entry_or_a_new_name() {
        let root = tree("hidden");
        let before = deck();
        std::fs::write(root.join("a.pptx"), &before).unwrap();
        let mut e = one_edit();
        e.note = Some("slide\u{202e}3\u{2066} added\n\u{85}ok".into());
        let j = job(&root, "a.pptx", Some(sha(&before)), e).unwrap();
        assert_eq!(j.note.as_deref(), Some("slide 3  added  ok"));
        std::fs::create_dir_all(root.join(".out")).unwrap();
        std::fs::write(root.join(".out/t.potx"), deck()).unwrap();
        for target in ["x\u{202e}xtpp.pptx", "a\nb.pptx", "d\u{2067}/n.pptx"] {
            if let Some(dir) = Path::new(target).parent() {
                std::fs::create_dir_all(root.join(dir)).unwrap();
            }
            let j = from_source(&root, target, "output:t.potx", edit()).unwrap();
            let err = run(&j).unwrap_err();
            assert!(
                err.contains("control or text-direction characters"),
                "{err}"
            );
            assert!(!root.join(target).exists());
        }
        // The person's own file with such a name is still edited.
        let theirs = "r\u{202e}x.pptx";
        std::fs::write(root.join(theirs), &before).unwrap();
        let j = job(&root, theirs, Some(sha(&before)), one_edit()).unwrap();
        assert!(matches!(run(&j).unwrap(), Done::Written { .. }));
        let _ = std::fs::remove_dir_all(root);
    }

    /// What lands between the temp and the rename, staged by
    /// `BEFORE_RENAME`, and what the late check answers.
    #[cfg(unix)]
    fn raced(root: &Path, target: &str, stage: impl FnOnce() + 'static) -> Result<Done, String> {
        let before = deck();
        let j = job(root, target, Some(sha(&before)), one_edit()).unwrap();
        BEFORE_RENAME.with(|h| *h.borrow_mut() = Some(Box::new(stage)));
        run(&j)
    }

    // Symlinks need privileges on Windows.
    #[cfg(unix)]
    #[test]
    fn the_late_check_refuses_what_replaced_the_target() {
        let root = tree("late");
        let other = tree("late-other");
        let before = deck();
        std::fs::write(other.join("x.pptx"), &before).unwrap();
        // A symlink to a file with the very bytes expected.
        std::fs::write(root.join("a.pptx"), &before).unwrap();
        let (path, to) = (root.join("a.pptx"), other.join("x.pptx"));
        let err = raced(&root, "a.pptx", move || {
            std::fs::remove_file(&path).unwrap();
            symlink(&to, &path).unwrap();
        })
        .unwrap_err();
        assert!(err.contains("is a symlink"), "{err}");
        assert_eq!(std::fs::read(other.join("x.pptx")).unwrap(), before);
        assert_eq!(entries(&root), ["a.pptx"]);
        // A directory.
        std::fs::write(root.join("b.pptx"), &before).unwrap();
        let path = root.join("b.pptx");
        let err = raced(&root, "b.pptx", move || {
            std::fs::remove_file(&path).unwrap();
            std::fs::create_dir(&path).unwrap();
        })
        .unwrap_err();
        assert!(err.contains("not a regular file"), "{err}");
        assert!(root.join("b.pptx").is_dir());
        // A hard-linked file with the very bytes expected.
        std::fs::write(root.join("c.pptx"), &before).unwrap();
        let (path, to) = (root.join("c.pptx"), other.join("x.pptx"));
        let err = raced(&root, "c.pptx", move || {
            std::fs::remove_file(&path).unwrap();
            std::fs::hard_link(&to, &path).unwrap();
        })
        .unwrap_err();
        assert!(err.contains("hard links"), "{err}");
        assert_eq!(std::fs::read(other.join("x.pptx")).unwrap(), before);
        // A new inode with the same bytes: still the version expected, so
        // the write goes ahead.
        std::fs::write(root.join("d.pptx"), &before).unwrap();
        let path = root.join("d.pptx");
        let same = before.clone();
        let done = raced(&root, "d.pptx", move || {
            let tmp = path.with_file_name("d.again");
            std::fs::write(&tmp, &same).unwrap();
            std::fs::rename(&tmp, &path).unwrap();
        })
        .unwrap();
        assert!(matches!(done, Done::Written { .. }), "{done:?}");
        assert_ne!(std::fs::read(root.join("d.pptx")).unwrap(), before);
        // A new file asked for, and one appears meanwhile.
        std::fs::create_dir_all(root.join(".out")).unwrap();
        std::fs::write(root.join(".out/t.potx"), &before).unwrap();
        let j = from_source(&root, "e.pptx", "output:t.potx", one_edit()).unwrap();
        let path = root.join("e.pptx");
        BEFORE_RENAME.with(|h| {
            *h.borrow_mut() = Some(Box::new(move || std::fs::write(&path, b"theirs").unwrap()))
        });
        assert_eq!(run(&j).unwrap(), Done::Changed(None));
        assert_eq!(std::fs::read(root.join("e.pptx")).unwrap(), b"theirs");
        let mut left = entries(&root);
        left.retain(|n| n.starts_with('.') && n != ".out");
        assert!(left.is_empty(), "temps left: {left:?}");
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(other);
    }

    /// A hold, or a moved workspace, seen only at the late check.
    #[test]
    fn a_hold_or_a_move_seen_only_late_is_honoured() {
        let root = tree("late-hold");
        let before = deck();
        std::fs::write(root.join("a.pptx"), &before).unwrap();
        let root_now = || Some(root.clone());
        let held = flips(None, Some(HoldBy::Office));
        let j = job(&root, "a.pptx", Some(sha(&before)), one_edit()).unwrap();
        let done = run_checks(&j, &|| Ok(()), &root_now, &held, &|_| Ok(())).unwrap();
        assert_eq!(done, Done::Held(HoldBy::Office));
        assert_eq!(std::fs::read(root.join("a.pptx")).unwrap(), before);
        let mut over = one_edit();
        over.over_hold = true;
        let j = job(&root, "a.pptx", Some(sha(&before)), over).unwrap();
        let held = flips(None, Some(HoldBy::Office));
        let done = run_checks(&j, &|| Ok(()), &root_now, &held, &|_| Ok(())).unwrap();
        assert!(
            matches!(
                done,
                Done::Written {
                    over_hold: Some(HoldBy::Office),
                    ..
                }
            ),
            "{done:?}"
        );
        assert_eq!(activity_entry(&j, &done)["over_hold"], "office");
        // The workspace moved.
        let now = std::fs::read(root.join("a.pptx")).unwrap();
        let j = job(&root, "a.pptx", Some(sha(&now)), one_edit()).unwrap();
        let moved = flips(Some(root.clone()), Some(root.join("elsewhere")));
        let err = run_checks(&j, &|| Ok(()), &moved, &|| None, &|_| Ok(())).unwrap_err();
        assert!(err.contains("the workspace moved"), "{err}");
        assert_eq!(std::fs::read(root.join("a.pptx")).unwrap(), now);
        assert_eq!(entries(&root), ["a.pptx"]);
        let _ = std::fs::remove_dir_all(root);
    }

    /// S3: reads wait their turn among `READERS`, and give up in words.
    #[tokio::test]
    async fn reads_take_a_turn_of_their_own() {
        let writes = Writes::default();
        let a = writes.reader(Duration::from_millis(10)).await.unwrap();
        let _b = writes.reader(Duration::from_millis(10)).await.unwrap();
        let err = writes.reader(Duration::from_millis(50)).await.unwrap_err();
        assert!(
            err.contains("other package reads are still running"),
            "{err}"
        );
        drop(a);
        assert!(writes.reader(Duration::from_millis(10)).await.is_ok());
    }

    /// The real decks PowerPoint wrote pass every check, and read whole.
    #[test]
    fn real_decks_pass_the_checks() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../web-ui/src/lib/previews/fixtures/pptx-timing/decks");
        let mut seen = 0;
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(OsStr::to_str) != Some("pptx") {
                continue;
            }
            let bytes = std::fs::read(&path).unwrap();
            let archive = check_package(&mut Cursor::new(&bytes), bytes.len() as u64, "deck")
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            assert!(archive.find(CONTENT_TYPES.as_bytes()).is_some());
            seen += 1;
        }
        assert!(seen >= 5, "{seen} decks");
    }

    /// Two spellings of the content types' name are one part to Office:
    /// refused, and new bytes under another spelling are judged too.
    #[test]
    fn content_types_under_another_spelling_are_judged() {
        let root = tree("spelling");
        let two = zip_of(&[
            (CONTENT_TYPES, TYPES),
            ("[CONTENT_TYPES].XML", b"<Types/>"),
            ("ppt/slides/slide1.xml", SLIDE),
        ]);
        let err = written_with(&root, &two, one_edit()).unwrap_err();
        assert!(err.contains("differ only in case"), "{err}");
        let mut e = edit();
        e.add.push(bytes(
            "[content_types].XML",
            b"<Types><Default Extension=\"bin\" ContentType=\"application/vnd.ms-office.vbaProject\"/></Types>",
        ));
        let err = written_with(&root, &deck(), e).unwrap_err();
        assert!(err.contains("macro-enabled"), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// New active content is refused before the temp exists: the target is
    /// untouched and nothing is left beside it; from an output template the
    /// whole template counts, from a workspace source it is the baseline.
    #[test]
    fn new_active_content_is_refused_before_anything_is_written() {
        let root = tree("active");
        let program = b"<p:sld><a:hlinkClick action=\"ppaction://program\"/></p:sld>";
        let mut e = edit();
        e.replace.push(bytes("ppt/slides/slide1.xml", program));
        let err = written_with(&root, &deck(), e).unwrap_err();
        assert!(
            err.starts_with("a.pptx: the write adds active content")
                && err.contains("the action ppaction://program (in ppt/slides/slide1.xml)"),
            "{err}"
        );
        assert_eq!(std::fs::read(root.join("a.pptx")).unwrap(), deck());
        assert_eq!(entries(&root), ["a.pptx"]);

        let active = zip_of(&[(CONTENT_TYPES, TYPES), ("ppt/slides/slide1.xml", program)]);
        std::fs::write(root.join("t.potx"), &active).unwrap();
        std::fs::create_dir_all(root.join(".out")).unwrap();
        std::fs::write(root.join(".out/t.potx"), &active).unwrap();
        let err = run(&from_source(&root, "b.pptx", "output:t.potx", edit()).unwrap()).unwrap_err();
        assert!(err.contains("the action ppaction://program"), "{err}");
        assert!(!root.join("b.pptx").exists());
        let done = run(&from_source(&root, "b.pptx", "t.potx", edit()).unwrap()).unwrap();
        assert!(matches!(done, Done::Written { .. }), "{done:?}");
        let _ = std::fs::remove_dir_all(root);
    }
}
