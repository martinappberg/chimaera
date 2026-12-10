//! Side programs a plugin installs (`[[tools]]`, docs/design/plugin-platform-plan.md
//! §8): declared downloads the host fetches on the user's click, never
//! install scripts.
//!
//! - **The download** is the artifact the manifest names for this host,
//!   over HTTPS only, from its fixed URL: its sha256 is checked while it
//!   streams, and it stops past its declared size (never more than 2 GiB).
//!   The manifest pins the sha256 and the lock pins the manifest, so a
//!   verified plugin's downloads are verified by the same review.
//! - **The unpacker is trusted core** (a bad archive is how a download path
//!   becomes an escape). It extracts into a fresh, empty folder, creating
//!   every entry relative to that folder's descriptor and never following a
//!   link on the way; refuses absolute paths, `..`, hard links, devices and
//!   FIFOs; allows a symbolic link only when it is relative and stays inside
//!   the folder, and never writes through one (`O_EXCL | O_NOFOLLOW`); and
//!   stops at 4 GiB unpacked or 200,000 entries. On Windows the same walk
//!   runs on cap-std (junctions refused like links), and a link entry is
//!   checked but never made: symbolic links need privileges there. An
//!   archive's own root entry (`./`) is nothing to unpack.
//! - **An agent's package** (`unpack_package`, called only by
//!   `runtimes::install`) goes through the same unpacker with the same
//!   confinement and three allowances a plugin's tool does not get, because
//!   the vendors' real archives need them: a hard link to a regular file
//!   this same unpack already wrote lands as a copy of it; a file listed
//!   twice is replaced by its later entry, only when the earlier one is a
//!   regular file this unpack wrote; and one member can be taken alone, as
//!   `tar -x <member>` does. A hard link to anything else still refuses
//!   the archive.
//! - **Nothing outside the folder changes**: no PATH edit, no rc file. A
//!   tool's `bin` joins the PATH of that plugin's jobs only (`jobs`).
//! - **Layout**: `<data dir>/tools/<plugin>/<tool>/<version>/` behind an
//!   atomic `current` link (on Windows a `current` file naming the version,
//!   renamed into place: a link there needs privileges, and a junction
//!   can't be swapped atomically); two versions kept. `setup` steps run
//!   once after unpacking, as jobs of the tool's own programs, before
//!   `current` moves.
//! - **Data packs** (0.6, `kind = "data"`): each pack installs into its own
//!   slot `<plugin>/<tool>+<pack>/` (`+` is never in a tool id, so a slot
//!   can't be a program tool's folder) through the same download, check and
//!   swap, with no platform gate, no setup and no `bin`. Its unpacker is
//!   stricter (`unpack_data`): every link refused, plain files and folders
//!   only, execute bits stripped, and `PACK_UNPACKED_MAX`,
//!   `PACK_ENTRIES_MAX`, `PACK_FILE_MAX` and `PACK_DEPTH_MAX` enforced
//!   while it unpacks.
//!   Nothing in a pack runs: no job resolves it (`jobs` and `browser` look
//!   for tools by their programs, and a data tool has none), no route or
//!   ticket serves its folder, and the plugin reads it only through
//!   `packs::read`. A pack's slot keeps one version, not two: the install
//!   that makes a new version current removes every other (a pack is up to
//!   512 MiB, and nothing reads the old copy), in an order that leaves the
//!   old one current and readable when anything fails (`place_pack`), and
//!   never under a read (`packs`' gate). Remove renames the whole slot out
//!   of the way in one step and removes it after (`remove_pack`). What an
//!   earlier daemon or a stop in between left is taken at the next install
//!   and at daemon start.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::extract::{Path as AxPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
#[cfg(unix)]
use rustix::fs::{FileType, Mode, OFlags};
use serde_json::{json, Value};
use tokio::io::AsyncReadExt;

use super::platform::{PackDecl, SetupStep, ToolDecl};
use super::Manifest;
use crate::AppState;

/// An unpacked tool's ceiling: bytes and entries.
pub(crate) const UNPACKED_MAX: u64 = 4 << 30;
pub(crate) const ENTRIES_MAX: usize = 200_000;
/// An unpacked data pack's ceilings: bytes, entries, and any one file.
pub(crate) const PACK_UNPACKED_MAX: u64 = 512 << 20;
pub(crate) const PACK_ENTRIES_MAX: usize = 65_536;
pub(crate) const PACK_FILE_MAX: u64 = 16 << 20;
/// Names in a path inside a data pack, its folders and the file: what
/// `packs` can always remove again (its removal goes `TREE_DEPTH_MAX`
/// deep, a descriptor a level).
pub(crate) const PACK_DEPTH_MAX: usize = 32;
const VERSIONS_KEPT: usize = 2;
const DOWNLOAD_TIMEOUT_S: u64 = 3600;
/// The small record beside an unpacked tool.
pub(super) const RECORD: &str = ".chimaera-tool.json";
/// The record's ceiling, in bytes.
pub(super) const RECORD_MAX: u64 = 64 << 10;

/// (plugin, tool) pairs installing now: one at a time each, and how far
/// each has got (the card and a screen show it while it runs).
#[derive(Default)]
pub(crate) struct Installs {
    busy: Mutex<HashSet<(String, String)>>,
    progress: Mutex<HashMap<(String, String), Progress>>,
}

/// An install's stage (`downloading`, `unpacking`, `setting up`; for a
/// pack also `replacing`, while it waits for reads to end, and `removing`,
/// while a removal does) and, while downloading, the bytes so far of the
/// declared size.
#[derive(Clone, Copy)]
struct Progress {
    stage: &'static str,
    done: u64,
    total: u64,
}

impl Installs {
    fn set(&self, key: &(String, String), stage: &'static str, done: u64, total: u64) {
        crate::lock(&self.progress).insert(key.clone(), Progress { stage, done, total });
    }
}

/// Tests only: downloads under a prefix (`https://example.invalid`) go to
/// a local server. One server per prefix, so test modules that use their
/// own prefix never fetch from another's server.
#[cfg(test)]
static DOWNLOAD_OVERRIDE: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

#[cfg(all(test, unix))]
pub(crate) fn set_downloads_for_tests(from: &str, to: &str) {
    let mut overrides = crate::lock(&DOWNLOAD_OVERRIDE);
    overrides.retain(|(f, _)| f != from);
    overrides.push((from.to_string(), to.to_string()));
}

fn download_url(url: &str) -> (String, bool) {
    #[cfg(test)]
    for (from, to) in crate::lock(&DOWNLOAD_OVERRIDE).iter() {
        if let Some(rest) = url.strip_prefix(from.as_str()) {
            return (format!("{to}{rest}"), true);
        }
    }
    (url.to_string(), false)
}

/// The host setting that moves plugins' tools out of the data dir: an HPC
/// home is often a small quota (a TeX Live is ~500 MB), `$SCRATCH` or a
/// group folder is not.
const TOOLS_DIR_SETTING: &str = "plugins.toolsDir";
/// What an install leaves free on the tools' filesystem, at least.
const FREE_AFTER_MIN: u64 = 1 << 30;

/// Where plugins' tools live: the `plugins.toolsDir` setting when it names
/// a folder (`tools_dir_setting`), else `<data dir>/tools`. Tools already
/// installed elsewhere stay there, unused, until installed again.
pub(crate) fn tools_root(state: &AppState) -> PathBuf {
    match tools_dir_setting(state) {
        Some(Ok(dir)) => dir,
        _ => {
            let plugins = &state.plugin_catalog.root;
            plugins.parent().unwrap_or(plugins).join("tools")
        }
    }
}

/// The `plugins.toolsDir` setting: None when unset; else the folder (`~` and
/// `$NAME` / `${NAME}` from the daemon's environment), or why it isn't one.
fn tools_dir_setting(state: &AppState) -> Option<Result<PathBuf, String>> {
    let raw = crate::lock(&state.settings)
        .map_cached()
        .get(TOOLS_DIR_SETTING)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)?;
    Some(expand_dir(
        &raw,
        chimaera_core::paths::home_dir().as_deref(),
        |name| std::env::var(name).ok(),
    ))
}

/// `raw` as an absolute folder: a leading `~` expanded to `home` (the
/// daemon's `paths::home_dir`, as every other `~` path: on Windows the
/// profile folder, never `HOME`), and `$NAME` or `${NAME}` anywhere,
/// expanded with `var`.
fn expand_dir(
    raw: &str,
    home: Option<&Path>,
    var: impl Fn(&str) -> Option<String>,
) -> Result<PathBuf, String> {
    let mut out = String::new();
    let mut rest = raw;
    if rest == "~" || rest.starts_with("~/") || (cfg!(windows) && rest.starts_with("~\\")) {
        let home = home.ok_or("there is no home folder, so ~ can't be expanded")?;
        out.push_str(&home.to_string_lossy());
        rest = &rest[1..];
    }
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let (name, after) = match rest.strip_prefix('{') {
            Some(inner) => {
                let end = inner.find('}').ok_or("a `${` without its `}`")?;
                (&inner[..end], &inner[end + 1..])
            }
            None => {
                let end = rest
                    .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .unwrap_or(rest.len());
                (&rest[..end], &rest[end..])
            }
        };
        if name.is_empty() {
            return Err("a `$` without a variable name".into());
        }
        out.push_str(&var(name).ok_or_else(|| {
            format!("${name} isn't set in the daemon's environment; write the folder out")
        })?);
        rest = after;
    }
    out.push_str(rest);
    let dir = PathBuf::from(out);
    if !dir.is_absolute() {
        return Err(format!("{} isn't an absolute folder", dir.display()));
    }
    Ok(dir)
}

/// What an unpack may write: `UNPACKED_MAX`, and never into the last
/// `FREE_AFTER_MIN` of the filesystem (`free` unknown: the cap alone).
fn unpack_limit(free: Option<u64>) -> u64 {
    free.map_or(UNPACKED_MAX, |f| {
        f.saturating_sub(FREE_AFTER_MIN).min(UNPACKED_MAX)
    })
}

pub(crate) use crate::fs::free_bytes;

fn tool_dir(state: &AppState, plugin: &str, tool: &str) -> PathBuf {
    tools_root(state).join(plugin).join(tool)
}

/// The folder a data pack installs into, beside its plugin's tools: `+` is
/// never in a tool id, so it can't be a program tool's.
pub(crate) fn pack_slot(tool: &str, pack: &str) -> String {
    format!("{tool}+{pack}")
}

/// What the record beside an unpacked version says.
#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub(super) struct Record {
    pub(super) version: String,
    /// The artifact's platform; `"any"` for a data pack.
    pub(super) platform: String,
    pub(super) sha256: String,
    pub(super) bytes: u64,
    pub(super) bin: Option<String>,
    pub(super) installed_ms: u64,
}

/// A record's bytes, read at most `RECORD_MAX`: one that names a `bin`
/// outside its folder isn't one this host wrote.
pub(super) fn parse_record(text: &[u8]) -> Option<Record> {
    if text.len() as u64 > RECORD_MAX {
        return None;
    }
    let record: Record = serde_json::from_slice(text).ok()?;
    if let Some(bin) = &record.bin {
        if !Path::new(bin)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
        {
            return None;
        }
    }
    Some(record)
}

fn read_record(version_dir: &Path) -> Option<Record> {
    let path = version_dir.join(RECORD);
    // The tool's own setup programs can write in its folder: a record that
    // became a link, or names a `bin` outside, isn't one this host wrote.
    if !std::fs::symlink_metadata(&path).ok()?.is_file() {
        return None;
    }
    // Capped as it is read: the tool's own setup could have grown it.
    let mut text = Vec::new();
    File::open(&path)
        .ok()?
        .take(RECORD_MAX + 1)
        .read_to_end(&mut text)
        .ok()?;
    parse_record(&text)
}

/// The version `current` names: the link's target (Unix), or the small
/// file's text (Windows).
fn current_name(dir: &Path) -> Option<String> {
    #[cfg(unix)]
    {
        let target = std::fs::read_link(dir.join("current")).ok()?;
        Some(target.file_name()?.to_str()?.to_string())
    }
    #[cfg(windows)]
    {
        let path = dir.join("current");
        // The tool's own setup programs can write here too: a plain file,
        // capped, or nothing.
        if !std::fs::symlink_metadata(&path).ok()?.is_file() {
            return None;
        }
        let mut text = String::new();
        File::open(&path)
            .ok()?
            .take(256)
            .read_to_string(&mut text)
            .ok()?;
        Some(text.trim().to_string())
    }
}

/// The installed version's folder and record (blocking). The name must be
/// one a manifest could give a version (`packs::version_name`): a pointer a
/// setup program rewrote to `..\x`, `C:x` or `C:\x` would otherwise lead
/// `dir.join` out of the tool's folder.
fn current(dir: &Path) -> Option<(PathBuf, Record)> {
    let name = current_name(dir)?;
    let name = super::packs::version_name(name.as_bytes())?;
    let version_dir = dir.join(name);
    let record = read_record(&version_dir)?;
    Some((version_dir, record))
}

/// The folder a plugin's installed tool keeps its programs in.
pub(crate) async fn installed_bin(state: &AppState, plugin: &str, tool: &str) -> Option<PathBuf> {
    let dir = tool_dir(state, plugin, tool);
    tokio::task::spawn_blocking(move || {
        let (version_dir, record) = current(&dir)?;
        Some(match &record.bin {
            Some(bin) => version_dir.join(bin),
            None => version_dir,
        })
    })
    .await
    .ok()
    .flatten()
}

/// The file `program` is in a tool's `bin` folder. A manifest names `jq` on
/// every platform, but Windows runs a file only by its extension: a lone
/// download is saved as `jq.exe` (`install`), and a Windows archive ships
/// `jq.exe`. So there the name is tried as written, then with each
/// `PATHEXT` extension appended unless it already ends in one (also after
/// a dot that is no such extension, `python3.11` → `python3.11.exe`; never
/// `jq.exe.exe`). Nothing found, or on Unix: the plain
/// join, which the caller checks as before.
pub(crate) async fn tool_program(bin: &Path, program: &str) -> PathBuf {
    let exe = bin.join(program);
    #[cfg(windows)]
    {
        let found = tokio::task::spawn_blocking({
            let exe = exe.clone();
            move || program_file(&exe)
        })
        .await
        .ok()
        .flatten();
        if let Some(found) = found {
            return found;
        }
    }
    exe
}

/// `exe`, or `exe` plus a `PATHEXT` extension unless it already ends in one,
/// whichever is an executable file first (blocking): core's own lookup of a
/// name with a folder, as a terminal would run it.
#[cfg(windows)]
fn program_file(exe: &Path) -> Option<PathBuf> {
    chimaera_core::paths::find_on_path(exe.to_str()?, None)
}

/// A slot's install state: whether it is installing, how far, and its
/// installed record (blocking work off the reactor).
async fn slot_state(
    state: &AppState,
    plugin: &str,
    slot: &str,
) -> (bool, Option<Value>, Option<Record>) {
    let dir = tool_dir(state, plugin, slot);
    let installed = tokio::task::spawn_blocking(move || current(&dir))
        .await
        .ok()
        .flatten()
        .map(|(_, r)| r);
    let key = (plugin.to_string(), slot.to_string());
    let busy = crate::lock(&state.plugin_platform.installs.busy).contains(&key);
    let progress = crate::lock(&state.plugin_platform.installs.progress)
        .get(&key)
        .copied()
        .map(|p| json!({"stage": p.stage, "done": p.done, "total": p.total}));
    (busy, progress, installed)
}

fn installed_json(r: &Record) -> Value {
    json!({
        "version": r.version,
        "bytes": r.bytes,
        "installed_ms": r.installed_ms,
    })
}

/// One pack's state: `tool-state`'s `packs[]` and, with the tool's words, a
/// row of the card's Tools section. `current`: the installed copy is the
/// file this manifest declares (its sha256), the only copy `packs::read`
/// serves.
async fn pack_json(state: &AppState, m: &Manifest, tool: &ToolDecl, pack: &PackDecl) -> Value {
    // No gate needed: `current` only ever moves in one step from one whole
    // version to another (`packs::place`), or goes with its slot.
    let (busy, progress, installed) =
        slot_state(state, &m.id, &pack_slot(&tool.id, &pack.id)).await;
    json!({
        "pack": pack.id,
        "name": pack.name,
        "version": pack.version,
        "installing": busy,
        "progress": progress,
        "installed": installed.as_ref().map(installed_json),
        "current": installed
            .as_ref()
            .is_some_and(|r| r.sha256.eq_ignore_ascii_case(&pack.sha256)),
        "download": {
            "host": super::platform::https_host(&pack.url),
            "size": pack.size,
        },
    })
}

/// `tool-state` and the card's Tools section: declared, installed (which
/// version, how big, when), and what this host could download. A data
/// tool answers its packs, each with its own state.
pub(crate) async fn tool_json(state: &AppState, m: &Manifest, tool: &ToolDecl) -> Value {
    if tool.is_data() {
        let mut packs = Vec::new();
        for p in &tool.packs {
            packs.push(pack_json(state, m, tool, p).await);
        }
        return json!({
            "tool": tool.id,
            "declared": true,
            "kind": tool.kind.as_str(),
            "name": tool.name,
            "home": tool.home,
            "packs": packs,
        });
    }
    let (busy, progress, installed) = slot_state(state, &m.id, &tool.id).await;
    json!({
        "tool": tool.id,
        "declared": true,
        "kind": tool.kind.as_str(),
        "name": tool.name,
        "version": tool.version,
        "programs": tool.programs,
        "installing": busy,
        "progress": progress,
        "installed": installed.as_ref().map(installed_json),
        "current": installed.as_ref().is_some_and(|r| r.version == tool.version),
        "download": tool.artifact().map(|a| json!({
            "host": super::platform::https_host(&a.url),
            "size": a.size,
        })),
    })
}

// --- the unpacker -------------------------------------------------------------

/// A path inside an archive as plain components: absolute, `..`, and empty
/// paths refused.
fn entry_path(raw: &[u8]) -> Result<PathBuf, String> {
    entry_rel(raw)?.ok_or_else(|| "an entry with no name".to_string())
}

/// [`entry_path`], with the archive's own root (`.`, `./`: what `tar -C dir .`
/// writes first) answered as None instead of refused.
fn entry_rel(raw: &[u8]) -> Result<Option<PathBuf>, String> {
    let text = std::str::from_utf8(raw).map_err(|_| "an entry's name is not UTF-8".to_string())?;
    if text.starts_with('/') {
        return Err(format!("{text}: an absolute path"));
    }
    let mut out = PathBuf::new();
    for part in Path::new(text).components() {
        match part {
            // NTFS reads `bin:x` as the stream `x` of `bin`, hidden from
            // listings and sizes, and a name ending in a dot or a space is
            // one Windows programs can't open: no archive for Windows has
            // either, and the same archive must unpack to the same tree.
            #[cfg(windows)]
            Component::Normal(p)
                if p.to_str()
                    .is_some_and(|p| p.contains(':') || p.ends_with('.') || p.ends_with(' ')) =>
            {
                return Err(format!("{text}: a name Windows can't hold as written"));
            }
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            Component::ParentDir => return Err(format!("{text}: `..` leaves the folder")),
            _ => return Err(format!("{text}: not a relative path")),
        }
    }
    Ok((!out.as_os_str().is_empty()).then_some(out))
}

#[cfg(unix)]
fn dir_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

/// The folder `rel` names beneath `root`, each component made if missing,
/// none ever a link.
#[cfg(unix)]
fn dir_beneath(root: &File, rel: &Path) -> Result<File, String> {
    let mut dir = root.try_clone().map_err(|e| e.to_string())?;
    for part in rel.components() {
        let Component::Normal(name) = part else {
            return Err(format!("{}: not a plain path", rel.display()));
        };
        match rustix::fs::mkdirat(&dir, name, Mode::from_raw_mode(0o755)) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(e) => return Err(format!("{}: {e}", rel.display())),
        }
        dir = File::from(
            rustix::fs::openat(&dir, name, dir_flags(), Mode::empty())
                .map_err(|e| format!("{}: {e} (a link where a folder must be)", rel.display()))?,
        );
    }
    Ok(dir)
}

#[cfg(windows)]
fn dir_beneath(root: &File, rel: &Path) -> Result<File, String> {
    use cap_fs_ext::DirExt;
    let mut dir = crate::download::cap_dir(root).map_err(|e| e.to_string())?;
    for part in rel.components() {
        let Component::Normal(name) = part else {
            return Err(format!("{}: not a plain path", rel.display()));
        };
        match dir.create_dir(name) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("{}: {e}", rel.display())),
        }
        dir = dir
            .open_dir_nofollow(name)
            .map_err(|e| format!("{}: {e} (a link where a folder must be)", rel.display()))?;
    }
    Ok(dir.into_std_file())
}

/// A new regular file `name` in `parent`: never over an entry already
/// there, never through a link. `perms` is a Unix mode (Windows: the
/// folder's ACL applies).
fn create_new_file(parent: &File, name: &std::ffi::OsStr, perms: u32) -> std::io::Result<File> {
    #[cfg(unix)]
    {
        Ok(File::from(rustix::fs::openat(
            parent,
            name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(perms as rustix::fs::RawMode),
        )?))
    }
    #[cfg(windows)]
    {
        use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
        let _ = perms;
        let mut options = cap_std::fs::OpenOptions::new();
        options
            .write(true)
            .create_new(true)
            .follow(FollowSymlinks::No);
        crate::download::cap_dir(parent)?
            .open_with(name, &options)
            .map(cap_std::fs::File::into_std)
    }
}

/// The regular file `name` in `parent`, for reading: never through a link.
fn open_file(parent: &File, name: &std::ffi::OsStr) -> std::io::Result<File> {
    #[cfg(unix)]
    {
        Ok(File::from(rustix::fs::openat(
            parent,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?))
    }
    #[cfg(windows)]
    {
        use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
        let mut options = cap_std::fs::OpenOptions::new();
        options.read(true).follow(FollowSymlinks::No);
        crate::download::cap_dir(parent)?
            .open_with(name, &options)
            .map(cap_std::fs::File::into_std)
    }
}

/// Remove the file `name` from `parent` (a link itself, never its target).
fn remove_file(parent: &File, name: &std::ffi::OsStr) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        Ok(rustix::fs::unlinkat(
            parent,
            name,
            rustix::fs::AtFlags::empty(),
        )?)
    }
    #[cfg(windows)]
    {
        crate::download::cap_dir(parent)?.remove_file(name)
    }
}

/// The parent folder of `rel` beneath `root`, and its last name.
fn parent_beneath(root: &File, rel: &Path) -> Result<(File, std::ffi::OsString), String> {
    let name = rel
        .file_name()
        .ok_or_else(|| format!("{}: no name", rel.display()))?
        .to_os_string();
    let parent = rel.parent().unwrap_or(Path::new(""));
    Ok((dir_beneath(root, parent)?, name))
}

/// Whether link `target`, placed at `at` (relative to the folder), stays
/// inside the folder, read lexically.
fn link_stays_inside(at: &Path, target: &str) -> bool {
    if target.is_empty() || target.starts_with('/') {
        return false;
    }
    let mut depth: i64 = at.parent().map_or(0, |p| p.components().count() as i64);
    for part in Path::new(target).components() {
        match part {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

/// Counts what has been unpacked against the limits.
struct Budget {
    bytes: u64,
    entries: usize,
    max_bytes: u64,
    max_entries: usize,
    /// Every link made (on Windows, every link entry, which is checked but
    /// never made), checked once the whole tree is there.
    links: Vec<PathBuf>,
    /// Windows: each link entry's target, so a chain is followed through
    /// the archive's own links as Unix follows the ones on disk.
    #[cfg(windows)]
    link_targets: HashMap<PathBuf, String>,
    /// A data pack: no link of any kind, no execute bit, no file over
    /// `max_file`, and no path over `PACK_DEPTH_MAX` components.
    data: bool,
    max_file: u64,
    /// Asked before every entry and every chunk: true ends the unpack with
    /// [`UNPACK_STOPPED`] (an agent install the user cancelled).
    stopped: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    /// An agent's own package ([`unpack_package`]), unpacked as `tar` would
    /// where that stays inside the folder: the regular files this unpack has
    /// made so far, each with the mode it was written with. A hard link to
    /// one of them is written as a copy, and a second entry of one of their
    /// names replaces it. None everywhere else: both are refused.
    made: Option<HashMap<PathBuf, u32>>,
    /// Unpack this one member and read past every other.
    only: Option<PathBuf>,
}

/// The refusal of an unpack that was told to stop.
pub(crate) const UNPACK_STOPPED: &str = "the unpack was stopped";

impl Budget {
    fn new(max_bytes: u64, max_entries: usize) -> Budget {
        Budget {
            bytes: 0,
            entries: 0,
            max_bytes,
            max_entries,
            links: Vec::new(),
            #[cfg(windows)]
            link_targets: HashMap::new(),
            data: false,
            max_file: u64::MAX,
            stopped: None,
            made: None,
            only: None,
        }
    }

    /// Whether `rel` is a member this unpack leaves out.
    fn skips(&self, rel: &Path) -> bool {
        self.only.as_deref().is_some_and(|only| only != rel)
    }

    fn running(&self) -> Result<(), String> {
        match &self.stopped {
            Some(stopped) if stopped() => Err(UNPACK_STOPPED.into()),
            _ => Ok(()),
        }
    }

    fn entry(&mut self) -> Result<(), String> {
        self.running()?;
        self.entries += 1;
        if self.entries > self.max_entries {
            return Err(format!("more than {} entries", self.max_entries));
        }
        Ok(())
    }

    /// An entry's path, checked before anything of it is written.
    fn path(&self, rel: &Path) -> Result<(), String> {
        if self.data && rel.components().count() > PACK_DEPTH_MAX {
            return Err(format!(
                "{}: a path of more than {PACK_DEPTH_MAX} names (folders and the file)",
                rel.display()
            ));
        }
        Ok(())
    }
}

/// Write one regular file (never over an entry already there, never
/// through a link) with `mode`'s execute bits (none in a data pack).
fn write_entry(
    root: &File,
    rel: &Path,
    mode: u32,
    from: &mut dyn Read,
    budget: &mut Budget,
) -> Result<(), String> {
    let (parent, name) = parent_beneath(root, rel)?;
    let perms = if mode & 0o111 != 0 && !budget.data {
        0o755
    } else {
        0o644
    };
    let mut file = match create_new_file(&parent, name.as_os_str(), perms) {
        // The later entry of a name wins, as with `tar`: only in an agent's
        // package, and only over a regular file this same unpack wrote, so
        // nothing that was there before and no link is ever written over.
        Err(e)
            if e.kind() == std::io::ErrorKind::AlreadyExists
                && budget.made.as_ref().is_some_and(|m| m.contains_key(rel)) =>
        {
            remove_file(&parent, name.as_os_str())
                .and_then(|()| create_new_file(&parent, name.as_os_str(), perms))
        }
        other => other,
    }
    .map_err(|e| format!("{}: {e}", rel.display()))?;
    if let Some(made) = budget.made.as_mut() {
        made.insert(rel.to_path_buf(), perms);
    }
    let mut buf = vec![0u8; 64 << 10];
    let mut written: u64 = 0;
    loop {
        let n = from
            .read(&mut buf)
            .map_err(|e| format!("{}: {e}", rel.display()))?;
        if n == 0 {
            break;
        }
        budget.running()?;
        written += n as u64;
        if written > budget.max_file {
            return Err(format!(
                "{}: a file over {} MiB",
                rel.display(),
                budget.max_file >> 20
            ));
        }
        budget.bytes += n as u64;
        if budget.bytes > budget.max_bytes {
            return Err(format!("more than {} MiB unpacked", budget.max_bytes >> 20));
        }
        file.write_all(&buf[..n])
            .map_err(|e| format!("{}: {e}", rel.display()))?;
    }
    Ok(())
}

/// A hard link. In an agent's package, one whose target is a regular file
/// this unpack already wrote becomes a copy of it (what `tar` leaves, less
/// the shared inode), counted against the budget like any file. Anything
/// else (a target outside the folder, a link, a folder, a name not unpacked
/// yet), and every hard link outside a package, refuses the archive.
fn hard_link_entry(
    root: &File,
    rel: &Path,
    target: &[u8],
    budget: &mut Budget,
) -> Result<(), String> {
    let shown = String::from_utf8_lossy(target).into_owned();
    let Some(made) = budget.made.as_ref() else {
        return Err(format!("{}: a hard link (refused)", rel.display()));
    };
    let from = entry_path(target).map_err(|e| format!("{}: a hard link to {e}", rel.display()))?;
    let Some(&mode) = made.get(&from).filter(|_| from != rel) else {
        return Err(format!(
            "{}: a hard link to {shown:?}, which is not a file this archive unpacked before it",
            rel.display()
        ));
    };
    let (parent, name) = parent_beneath(root, &from)?;
    let mut source =
        open_file(&parent, name.as_os_str()).map_err(|e| format!("{}: {e}", from.display()))?;
    write_entry(root, rel, mode, &mut source, budget)
}

fn link_entry(root: &File, rel: &Path, target: &str, budget: &mut Budget) -> Result<(), String> {
    if budget.data {
        return Err(format!(
            "{}: a link (a data pack holds plain files and folders only)",
            rel.display()
        ));
    }
    if !link_stays_inside(rel, target) {
        return Err(format!(
            "{}: a link to {target:?}, which leaves the folder",
            rel.display()
        ));
    }
    #[cfg(unix)]
    {
        let (parent, name) = parent_beneath(root, rel)?;
        rustix::fs::symlinkat(target, &parent, name.as_os_str())
            .map_err(|e| format!("{}: {e}", rel.display()))?;
        budget.links.push(rel.to_path_buf());
    }
    // Checked like any link and recorded (a web bundle refuses it, and a
    // chain through it is judged at the end as on Unix), never made: a
    // symbolic link needs Developer Mode or an administrator on Windows.
    #[cfg(windows)]
    {
        let _ = root;
        // A second entry of one name fails on Unix, where the first is there.
        if budget
            .link_targets
            .insert(rel.to_path_buf(), target.to_string())
            .is_some()
        {
            return Err(format!("{}: already in the archive", rel.display()));
        }
        budget.links.push(rel.to_path_buf());
    }
    Ok(())
}

/// Whether the link at `rel` resolves inside `root` once every link on the
/// way is followed (blocking; the tree is the finished, private unpack). The
/// lexical check at creation can't see a chain: `d/e -> ..` is inside, and
/// so, read alone, is `f -> d/e/../..`, which lands above the folder. A
/// missing name is walked as written; more than 40 hops is refused.
#[cfg(unix)]
fn resolves_inside(root: &Path, rel: &Path) -> bool {
    resolves_inside_with(rel, |at| {
        let here = root.join(at);
        let meta = std::fs::symlink_metadata(&here).ok()?;
        meta.file_type()
            .is_symlink()
            .then(|| std::fs::read_link(&here).ok())
    })
}

/// Windows: the same walk through the archive's own link entries, which
/// are never made on disk.
#[cfg(windows)]
fn resolves_inside(links: &HashMap<PathBuf, String>, rel: &Path) -> bool {
    resolves_inside_with(rel, |at| links.get(at).map(|t| Some(PathBuf::from(t))))
}

/// The walk behind [`resolves_inside`]: `target_of(path)` (relative to the
/// folder) is None when the path is no link, `Some(None)` when it is one
/// that can't be read, else its target.
fn resolves_inside_with(rel: &Path, target_of: impl Fn(&Path) -> Option<Option<PathBuf>>) -> bool {
    use std::collections::VecDeque;
    use std::ffi::OsString;
    let mut at: Vec<OsString> = Vec::new();
    let mut pending: VecDeque<OsString> = rel
        .components()
        .map(|c| c.as_os_str().to_os_string())
        .collect();
    let mut hops = 0;
    while let Some(part) = pending.pop_front() {
        if part == ".." {
            if at.pop().is_none() {
                return false;
            }
            continue;
        }
        if part == "." || part.is_empty() {
            continue;
        }
        at.push(part);
        let here: PathBuf = at.iter().collect();
        let Some(target) = target_of(&here) else {
            continue;
        };
        hops += 1;
        if hops > 40 {
            return false;
        }
        let Some(target) = target else {
            return false;
        };
        // A root or a drive (`/x`, `C:x`, `\\host`) is never inside.
        if target
            .components()
            .any(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
        {
            return false;
        }
        at.pop();
        for c in target.components().rev() {
            pending.push_front(c.as_os_str().to_os_string());
        }
    }
    true
}

fn unpack_tar(reader: impl Read, root: &File, budget: &mut Budget) -> Result<(), String> {
    let mut archive = tar::Archive::new(reader);
    let entries = archive
        .entries()
        .map_err(|e| format!("not a tar archive: {e}"))?;
    for entry in entries {
        let mut entry = entry.map_err(|e| format!("a broken entry: {e}"))?;
        budget.entry()?;
        let kind = entry.header().entry_type();
        let Some(rel) = entry_rel(&entry.path_bytes())? else {
            // The archive's own root: the folder is already there.
            if kind == tar::EntryType::Directory {
                continue;
            }
            return Err("an entry with no name".into());
        };
        if budget.skips(&rel) {
            continue;
        }
        budget.path(&rel)?;
        match kind {
            tar::EntryType::Directory => {
                dir_beneath(root, &rel)?;
            }
            tar::EntryType::Regular | tar::EntryType::Continuous => {
                let mode = entry.header().mode().unwrap_or(0o644);
                write_entry(root, &rel, mode, &mut entry, budget)?;
            }
            tar::EntryType::Symlink => {
                let target = entry
                    .link_name_bytes()
                    .map(|t| String::from_utf8_lossy(&t).into_owned())
                    .unwrap_or_default();
                link_entry(root, &rel, &target, budget)?;
            }
            tar::EntryType::Link => {
                let target = entry
                    .link_name_bytes()
                    .map(|t| t.into_owned())
                    .unwrap_or_default();
                hard_link_entry(root, &rel, &target, budget)?;
            }
            tar::EntryType::XGlobalHeader | tar::EntryType::XHeader => {}
            other => {
                return Err(format!(
                    "{}: a {other:?} entry (only files, folders and links inside are unpacked)",
                    rel.display()
                ));
            }
        }
    }
    Ok(())
}

fn unpack_zip(file: File, root: &File, budget: &mut Budget) -> Result<(), String> {
    let mut zip =
        zip::ZipArchive::new(BufReader::new(file)).map_err(|e| format!("not a zip: {e}"))?;
    // The central directory says how many there are: refused before any is
    // written.
    if zip.len() > budget.max_entries {
        return Err(format!("more than {} entries", budget.max_entries));
    }
    for i in 0..zip.len() {
        let mut entry = zip
            .by_index(i)
            .map_err(|e| format!("a broken entry: {e}"))?;
        budget.entry()?;
        let name = entry.name_raw().to_vec();
        let Some(rel) = entry_rel(&name)? else {
            if entry.is_dir() {
                continue;
            }
            return Err("an entry with no name".into());
        };
        if budget.skips(&rel) {
            continue;
        }
        budget.path(&rel)?;
        let mode = entry.unix_mode().unwrap_or(0o644);
        let (is_link, is_regular) = zip_kind(mode);
        if entry.is_dir() {
            dir_beneath(root, &rel)?;
        } else if is_link {
            let mut target = String::new();
            (&mut entry)
                .take(4096)
                .read_to_string(&mut target)
                .map_err(|e| e.to_string())?;
            link_entry(root, &rel, &target, budget)?;
        } else if is_regular || mode & 0o170000 == 0 {
            write_entry(root, &rel, mode, &mut entry, budget)?;
        } else {
            return Err(format!("{}: not a file, folder or link", rel.display()));
        }
    }
    Ok(())
}

/// A zip entry's Unix mode as (a symbolic link, a regular file or a type
/// this host can't name).
#[cfg(unix)]
fn zip_kind(mode: u32) -> (bool, bool) {
    // zip keeps 16 bits of Unix mode; rustix's `RawMode` is u16 on macOS
    // and u32 on Linux.
    let ftype = FileType::from_raw_mode(mode as rustix::fs::RawMode);
    (
        ftype == FileType::Symlink,
        ftype == FileType::RegularFile || ftype == FileType::Unknown,
    )
}

#[cfg(windows)]
fn zip_kind(mode: u32) -> (bool, bool) {
    // The S_IFMT values every Unix shares (and `FileType::from_raw_mode`
    // reads); anything else is Unknown there, so a file here.
    const KNOWN: [u32; 6] = [0o010000, 0o020000, 0o040000, 0o060000, 0o120000, 0o140000];
    let ftype = mode & 0o170000;
    (
        ftype == 0o120000,
        ftype == 0o100000 || !KNOWN.contains(&ftype),
    )
}

/// Unpack a plain tar held in memory into `dest`, which must not exist yet
/// (blocking): a plugin's web bundle (`plugins::web`). Files and folders
/// only — a link anywhere refuses the whole bundle. Its bytes unpacked.
pub(crate) fn unpack_tar_bytes(
    bytes: &[u8],
    dest: &Path,
    max_bytes: u64,
    max_entries: usize,
) -> Result<u64, String> {
    std::fs::create_dir(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    let root = crate::download::open_dir_path(dest).map_err(|e| e.to_string())?;
    let mut budget = Budget::new(max_bytes, max_entries);
    let unpacked = unpack_tar(std::io::Cursor::new(bytes), &root, &mut budget).and_then(|()| {
        match budget.links.first() {
            Some(link) => Err(format!(
                "{}: a link (a web bundle holds files and folders only)",
                link.display()
            )),
            None => Ok(budget.bytes),
        }
    });
    // Windows can't remove a folder while a handle to it is open.
    drop(root);
    if unpacked.is_err() {
        let _ = std::fs::remove_dir_all(dest);
    }
    unpacked
}

/// Unpack `archive` (`kind`: tar, tar.gz, tar.xz, zip, none) into `dest`,
/// which must not exist yet (blocking). Its bytes unpacked.
pub(crate) fn unpack(
    archive: &Path,
    kind: &str,
    dest: &Path,
    name: &str,
    max_bytes: u64,
    max_entries: usize,
) -> Result<u64, String> {
    unpack_with(
        archive,
        kind,
        dest,
        name,
        Budget::new(max_bytes, max_entries),
    )
}

/// Unpack a managed agent's own package (`runtimes::install`, its only
/// caller) into `dest`, which must not exist yet (blocking). A vendor builds
/// these with `tar`, for `tar` to unpack, so two things a plugin's tool
/// archive is refused for are taken here, both still inside the folder:
///
/// - a hard link to a regular file this unpack already wrote is written as a
///   copy of it (a tree that installs `zsh` and `zsh-5.9` as one inode);
/// - a second entry of a file's name replaces the first, as `tar` does, but
///   only a regular file this same unpack wrote.
///
/// Every confinement rule is the one [`unpack`] has: entries are created
/// beneath `dest`'s descriptor and never through a link; an absolute path,
/// `..`, a hard link to anything else, a symbolic link that leaves the
/// folder, a device, a FIFO and a sparse file refuse the whole archive.
///
/// `only` unpacks that one member and reads past every other, whatever it
/// is (`tar -x <member>`). `stopped` is asked before every entry and every
/// chunk, and a true answer ends the unpack with [`UNPACK_STOPPED`]. What it
/// wrote so far stays at `dest` for the caller to remove.
pub(crate) fn unpack_package(
    archive: &Path,
    kind: &str,
    dest: &Path,
    max_bytes: u64,
    max_entries: usize,
    only: Option<&Path>,
    stopped: Arc<dyn Fn() -> bool + Send + Sync>,
) -> Result<u64, String> {
    let budget = Budget {
        stopped: Some(stopped),
        made: Some(HashMap::new()),
        only: only.map(Path::to_path_buf),
        ..Budget::new(max_bytes, max_entries)
    };
    unpack_with(archive, kind, dest, "", budget)
}

/// Unpack a data pack's `archive` (`kind`: tar, tar.gz, tar.xz, zip) into
/// `dest`, which must not exist yet (blocking): plain files and folders
/// only (any link, hard link, device or FIFO refuses the whole pack), files
/// 0644 and folders 0755 whatever the archive says, and `max_bytes`,
/// `max_entries` and `max_file` enforced as it goes. A refusal leaves
/// nothing at `dest`. Its bytes unpacked.
pub(crate) fn unpack_data(
    archive: &Path,
    kind: &str,
    dest: &Path,
    max_bytes: u64,
    max_entries: usize,
    max_file: u64,
) -> Result<u64, String> {
    if kind == "none" {
        return Err("a data pack is an archive (tar, tar.gz, tar.xz or zip)".into());
    }
    // Only what this call makes is removed on a refusal.
    if std::fs::symlink_metadata(dest).is_ok() {
        return Err(format!("{}: already there", dest.display()));
    }
    let budget = Budget {
        data: true,
        max_file,
        ..Budget::new(max_bytes, max_entries)
    };
    let unpacked = unpack_with(archive, kind, dest, "", budget);
    if unpacked.is_err() {
        let _ = std::fs::remove_dir_all(dest);
    }
    unpacked
}

fn unpack_with(
    archive: &Path,
    kind: &str,
    dest: &Path,
    name: &str,
    mut budget: Budget,
) -> Result<u64, String> {
    let max_bytes = budget.max_bytes;
    std::fs::create_dir(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    let root = crate::download::open_dir_path(dest).map_err(|e| e.to_string())?;
    let file = File::open(archive).map_err(|e| e.to_string())?;
    match kind {
        "tar" => unpack_tar(BufReader::new(file), &root, &mut budget)?,
        "tar.gz" => unpack_tar(
            flate2::read::MultiGzDecoder::new(BufReader::new(file)),
            &root,
            &mut budget,
        )?,
        "tar.xz" => {
            // The host's `xz` streams the tar into our own unpacker (a
            // login node always has one); only where there is none does
            // lzma-rs decode it, and lzma-rs holds a whole xz block in
            // memory (TinyTeX's is one 410 MiB block), so only small ones.
            if let Some(result) = unpack_tar_xz_streamed(archive, &root, &mut budget) {
                result?;
                return finish_links(dest, budget);
            }
            let size = std::fs::metadata(archive).map_err(|e| e.to_string())?.len();
            if size > XZ_IN_MEMORY_MAX {
                return Err(format!(
                    "a .tar.xz of {} MiB needs the xz program on this host to unpack",
                    size >> 20
                ));
            }
            // lzma-rs decodes to a writer: a capped temporary tar beside the
            // archive, then read as a tar.
            let tar_path = archive.with_extension("tar.tmp");
            {
                let out = File::create(&tar_path).map_err(|e| e.to_string())?;
                let mut capped = CappedWriter {
                    inner: std::io::BufWriter::new(out),
                    left: max_bytes + (max_bytes / 8) + (1 << 20),
                };
                let decoded = lzma_rs::xz_decompress(&mut BufReader::new(file), &mut capped);
                if let Err(err) = decoded {
                    let _ = std::fs::remove_file(&tar_path);
                    return Err(format!("not an xz archive (or over the cap): {err}"));
                }
                capped.inner.flush().map_err(|e| e.to_string())?;
            }
            let result = File::open(&tar_path)
                .map_err(|e| e.to_string())
                .and_then(|t| unpack_tar(BufReader::new(t), &root, &mut budget));
            let _ = std::fs::remove_file(&tar_path);
            result?;
        }
        "zip" => unpack_zip(file, &root, &mut budget)?,
        "none" => {
            budget.entry()?;
            let rel = entry_path(name.as_bytes())?;
            write_entry(&root, &rel, 0o755, &mut BufReader::new(file), &mut budget)?;
        }
        other => return Err(format!("unpack {other:?} is not supported")),
    }
    finish_links(dest, budget)
}

/// The links, checked once the whole tree is there; the bytes unpacked.
fn finish_links(dest: &Path, budget: Budget) -> Result<u64, String> {
    #[cfg(unix)]
    let inside = |link: &Path| resolves_inside(dest, link);
    #[cfg(windows)]
    let inside = |link: &Path| {
        let _ = dest;
        resolves_inside(&budget.link_targets, link)
    };
    for link in &budget.links {
        if !inside(link) {
            return Err(format!(
                "{}: a link that leaves the folder through another link",
                link.display()
            ));
        }
    }
    Ok(budget.bytes)
}

/// A `.tar.xz` lzma-rs may decode (it holds a whole xz block in memory).
const XZ_IN_MEMORY_MAX: u64 = 32 << 20;

/// What may follow a tar's end inside its xz stream (its zero padding is a
/// few KiB) before the rest is left unread.
const XZ_TAIL_MAX: u64 = 64 << 20;

/// Unpack `archive` through the host's `xz -dc`, streamed (blocking); None
/// when this host has no `xz`. xz only decompresses: the entries are read
/// by `unpack_tar`, with every check it makes. A tar reader stops quietly at
/// an early end, so xz must also end well — else a stream cut short (xz
/// killed, out of memory) would install half a tool.
fn unpack_tar_xz_streamed(
    archive: &Path,
    root: &File,
    budget: &mut Budget,
) -> Option<Result<(), String>> {
    let mut cmd = chimaera_core::proc::command("xz");
    cmd.args(["-dc", "--"])
        .arg(archive)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let mut child = cmd.spawn().ok()?;
    let mut out = BufReader::new(child.stdout.take()?);
    let result = unpack_tar(&mut out, root, budget).and_then(|()| {
        let tail = std::io::copy(&mut (&mut out).take(XZ_TAIL_MAX + 1), &mut std::io::sink())
            .map_err(|e| format!("reading from xz: {e}"))?;
        if tail > XZ_TAIL_MAX {
            return Err("more than the tar inside the .tar.xz".into());
        }
        let status = child.wait().map_err(|e| e.to_string())?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("xz could not decompress it ({status})"))
        }
    });
    // A refusal leaves xz with more to write: stop it and reap it.
    let _ = child.kill();
    let _ = child.wait();
    Some(result)
}

struct CappedWriter<W: Write> {
    inner: W,
    left: u64,
}

impl<W: Write> Write for CappedWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if buf.len() as u64 > self.left {
            return Err(std::io::Error::other("over the unpacked cap"));
        }
        self.left -= buf.len() as u64;
        self.inner.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

// --- the download -------------------------------------------------------------

/// Fetch `t`'s download into `dest`, hashing as it streams; refuse a size
/// or sha256 that isn't the declared one.
async fn download(
    t: &Target<'_>,
    dest: &Path,
    on_bytes: &(dyn Fn(u64) -> Result<(), String> + Send + Sync),
) -> Result<u64, String> {
    use sha2::{Digest, Sha256};
    use tokio::io::AsyncWriteExt;
    let (url, local) = download_url(t.url);
    let ceiling = if t.is_data() {
        super::platform::PACK_DOWNLOAD_MAX
    } else {
        super::platform::DOWNLOAD_MAX
    };
    let cap = t.size.min(ceiling);
    // The daemon's one curl command line; https for the address and its
    // redirects (the tests' fake host is the one exception).
    let schemes = if local {
        crate::agent_updates::Schemes::Any
    } else {
        crate::agent_updates::Schemes::HttpsOnly
    };
    let mut cmd = crate::agent_updates::curl_command(&url, &[], cap, DOWNLOAD_TIMEOUT_S, schemes);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("curl did not start: {e}"))?;
    let mut out = child.stdout.take().ok_or("curl has no stdout")?;
    let mut file = tokio::fs::File::create(dest)
        .await
        .map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 << 10];
    let mut total: u64 = 0;
    loop {
        let n = out.read(&mut buf).await.map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        total += n as u64;
        // An Err stops the download (curl is killed on drop).
        on_bytes(total)?;
        if total > cap {
            return Err(format!(
                "the download is larger than the {} bytes its plugin declared",
                t.size
            ));
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n]).await.map_err(|e| e.to_string())?;
    }
    file.sync_all().await.map_err(|e| e.to_string())?;
    let output = child.wait_with_output().await.map_err(|e| e.to_string())?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "the download failed: {}",
            stderr.lines().last().unwrap_or("curl failed").trim()
        ));
    }
    let got: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if !got.eq_ignore_ascii_case(t.sha256) {
        tracing::warn!(url = %t.url, expected = %t.sha256, %got, "plugin tool download refused: sha256 mismatch");
        return Err(
            "the download is not the file its plugin names (its checksum differs), so it wasn't \
             installed"
                .into(),
        );
    }
    Ok(total)
}

/// Point `current` at `version` atomically, and keep only the newest two
/// versions (blocking).
fn activate(dir: &Path, version: &str) -> Result<(), String> {
    let tmp = dir.join(format!(
        ".current-{}",
        &chimaera_core::generate_token()[..8]
    ));
    #[cfg(unix)]
    std::os::unix::fs::symlink(version, &tmp).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    std::fs::write(&tmp, version).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, dir.join("current")).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })?;
    let mut versions: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            !name.starts_with('.') && name != "current" && name != version
        })
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    versions.sort_by_key(|v| std::cmp::Reverse(v.0));
    for (_, old) in versions.into_iter().skip(VERSIONS_KEPT - 1) {
        let _ = std::fs::remove_dir_all(old);
    }
    Ok(())
}

/// One install: a program tool's artifact for this host, or a data pack.
struct Target<'a> {
    /// The folder under the plugin's tools: the tool's id, or `pack_slot`.
    slot: String,
    /// What messages call it.
    name: &'a str,
    tool: &'a str,
    pack: Option<&'a str>,
    version: &'a str,
    /// The artifact's platform, `"any"` for a pack.
    platform: &'a str,
    url: &'a str,
    sha256: &'a str,
    size: u64,
    unpack: &'a str,
    bin: Option<&'a str>,
    setup: &'a [SetupStep],
    /// `unpack = "none"`: the file is the program, so it takes the
    /// program's name (a release names it `jq-linux-amd64`; jobs ask for
    /// `jq`).
    single: String,
}

impl Target<'_> {
    fn is_data(&self) -> bool {
        self.pack.is_some()
    }
}

/// Install `tool` of `m`: download, check, unpack, set up, activate.
pub(crate) async fn install(
    state: &Arc<AppState>,
    m: &Arc<Manifest>,
    tool: &ToolDecl,
) -> Result<Value, String> {
    if tool.is_data() {
        return Err(data_tool_refusal(tool));
    }
    let Some(artifact) = tool.artifact() else {
        return Err(format!(
            "{} has no download for this host ({})",
            tool.name,
            super::platform::this_platform().unwrap_or("an unknown platform")
        ));
    };
    let target = Target {
        slot: tool.id.clone(),
        name: &tool.name,
        tool: &tool.id,
        pack: None,
        version: &tool.version,
        platform: &artifact.platform,
        url: &artifact.url,
        sha256: &artifact.sha256,
        size: artifact.size,
        unpack: &artifact.unpack,
        bin: artifact.bin.as_deref(),
        setup: &tool.setup,
        single: {
            let name = tool.programs.first().unwrap_or(&tool.id).clone();
            // Windows runs a file only by its extension.
            #[cfg(windows)]
            let name = format!("{name}.exe");
            name
        },
    };
    run_install(state, m, target).await
}

/// Install `pack` of `m`'s data tool `tool` into its own slot: download,
/// check, unpack as data, activate. Every platform: no platform gate, no
/// setup, no `bin`.
pub(crate) async fn install_pack(
    state: &Arc<AppState>,
    m: &Arc<Manifest>,
    tool: &ToolDecl,
    pack: &PackDecl,
) -> Result<Value, String> {
    if !tool.is_data() {
        return Err(format!("{} has no data packs", tool.name));
    }
    let target = Target {
        slot: pack_slot(&tool.id, &pack.id),
        name: &pack.name,
        tool: &tool.id,
        pack: Some(&pack.id),
        version: &pack.version,
        platform: super::platform::PLATFORM_ANY,
        url: &pack.url,
        sha256: &pack.sha256,
        size: pack.size,
        unpack: &pack.unpack,
        bin: None,
        setup: &[],
        single: String::new(),
    };
    run_install(state, m, target).await
}

/// What the program-tool routes answer for a data tool.
fn data_tool_refusal(tool: &ToolDecl) -> String {
    format!(
        "{} is a set of data packs: install or remove one by name",
        tool.name
    )
}

/// One install at a time per slot, then its activity entry: what was
/// fetched, from where, and the digest it was held to.
async fn run_install(
    state: &Arc<AppState>,
    m: &Arc<Manifest>,
    target: Target<'_>,
) -> Result<Value, String> {
    let key = (m.id.clone(), target.slot.clone());
    if !crate::lock(&state.plugin_platform.installs.busy).insert(key.clone()) {
        return Err(format!("{} is already installing", target.name));
    }
    let result = install_inner(state, m, &target).await;
    crate::lock(&state.plugin_platform.installs.busy).remove(&key);
    crate::lock(&state.plugin_platform.installs.progress).remove(&key);
    let mut entry = json!({
        "kind": "tool-install",
        "tool": target.tool,
        "version": target.version,
        "url": target.url,
        "sha256": target.sha256,
        "size": target.size,
    });
    if let Some(pack) = target.pack {
        entry["pack"] = json!(pack);
    }
    if let Err(err) = &result {
        entry["kind"] = json!("tool-install-failed");
        entry["error"] = json!(err);
    }
    super::activity::record(state, &m.id, entry).await;
    result
}

async fn install_inner(
    state: &Arc<AppState>,
    m: &Arc<Manifest>,
    target: &Target<'_>,
) -> Result<Value, String> {
    if let Some(Err(why)) = tools_dir_setting(state) {
        return Err(format!(
            "the Plugin Tools Folder setting ({TOOLS_DIR_SETTING}): {why}"
        ));
    }
    let dir = tool_dir(state, &m.id, &target.slot);
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| e.to_string())?;
    // A pack's old versions and removed packs' files go before room is
    // measured: on a small quota they are what the new one needs.
    if target.is_data() {
        sweep_stale_pack(state, &m.id, &target.slot).await;
    }
    // Room for the download and what it unpacks to (an archive is some
    // times its size), with a margin left: a small home quota fills before
    // the install ends, and a full home breaks everything else too.
    let need = target
        .size
        .saturating_mul(if target.unpack == "none" { 1 } else { 4 });
    let free = {
        let dir = dir.clone();
        tokio::task::spawn_blocking(move || free_bytes(&dir))
            .await
            .ok()
            .flatten()
    };
    if let Some(free) = free {
        if free < need.saturating_add(FREE_AFTER_MIN) {
            let _ = tokio::fs::remove_dir(&dir).await;
            return Err(format!(
                "{} needs about {} MB where plugin tools go ({}), with 1 GB to spare, and \
                 {} MB is free there. Choose a folder with room in Settings → Extensions → \
                 Plugin Tools Folder (on a cluster, $SCRATCH or a group folder).",
                target.name,
                need >> 20,
                tools_root(state).display(),
                free >> 20
            ));
        }
    }
    // An install that never finished left its files here (a 255 MB
    // download, a half-unpacked tree); this one holds the tool's slot.
    {
        let dir = dir.clone();
        let _ = tokio::task::spawn_blocking(move || sweep_leftovers(&dir)).await;
    }
    let nonce = &chimaera_core::generate_token()[..10];
    let archive = dir.join(format!(".download-{nonce}"));
    let staging_name = format!(".unpack-{nonce}");
    let staging = dir.join(&staging_name);
    let cleanup = |paths: Vec<PathBuf>| async move {
        for p in paths {
            let _ = tokio::fs::remove_dir_all(&p).await;
            let _ = tokio::fs::remove_file(&p).await;
        }
    };
    tracing::info!(plugin = %m.id, slot = %target.slot, url = %target.url, "plugin tool download started");
    let key = (m.id.clone(), target.slot.clone());
    let installs = &state.plugin_platform.installs;
    installs.set(&key, "downloading", 0, target.size);
    // A removal, an update or a block mid-download stops it at the next
    // chunk, not an hour later.
    let on_bytes = |done: u64| {
        installs.set(&key, "downloading", done, target.size);
        super::still_current(state, m, None)
    };
    let bytes = match download(target, &archive, &on_bytes).await {
        Ok(b) => b,
        Err(err) => {
            cleanup(vec![archive]).await;
            return Err(err);
        }
    };
    if let Err(err) = super::still_current(state, m, None) {
        cleanup(vec![archive]).await;
        return Err(err);
    }
    installs.set(&key, "unpacking", 0, 0);
    let unpacked = {
        let (archive, staging, kind) =
            (archive.clone(), staging.clone(), target.unpack.to_string());
        let (dir, name, data) = (dir.clone(), target.single.clone(), target.is_data());
        tokio::task::spawn_blocking(move || {
            // Measured now, with the download on disk: an archive that
            // unpacks to many times its size stops while the margin holds.
            let max = unpack_limit(free_bytes(&dir));
            if data {
                unpack_data(
                    &archive,
                    &kind,
                    &staging,
                    max.min(PACK_UNPACKED_MAX),
                    PACK_ENTRIES_MAX,
                    PACK_FILE_MAX,
                )
            } else {
                unpack(&archive, &kind, &staging, &name, max, ENTRIES_MAX)
            }
        })
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r)
    };
    cleanup(vec![archive]).await;
    let unpacked = match unpacked {
        Ok(n) => n,
        Err(err) => {
            cleanup(vec![staging]).await;
            return Err(format!("{} could not be unpacked: {err}", target.name));
        }
    };
    if target.is_data() {
        let staged = Staged {
            dir: &staging,
            name: staging_name,
            nonce,
        };
        return match place_pack(state, m, target, staged, unpacked).await {
            Ok(()) => {
                tracing::info!(plugin = %m.id, slot = %target.slot, version = %target.version, bytes, unpacked, "plugin data pack installed");
                Ok(json!({
                    "tool": target.tool,
                    "pack": target.pack,
                    "version": target.version,
                    "downloaded": bytes,
                    "bytes": unpacked,
                }))
            }
            Err(err) => {
                cleanup(vec![staging]).await;
                Err(err)
            }
        };
    }
    let version_dir = dir.join(target.version);
    // A version there already (a reinstall) is set aside, then replaced.
    let aside = dir.join(format!(".old-{nonce}"));
    let _ = tokio::fs::rename(&version_dir, &aside).await;
    if let Err(err) = tokio::fs::rename(&staging, &version_dir).await {
        let _ = tokio::fs::rename(&aside, &version_dir).await;
        cleanup(vec![staging]).await;
        return Err(err.to_string());
    }
    let record = Record {
        version: target.version.to_string(),
        platform: target.platform.to_string(),
        sha256: target.sha256.to_string(),
        bytes: unpacked,
        bin: target.bin.map(str::to_string),
        installed_ms: crate::timeline::now_ms(),
    };
    let text = serde_json::to_vec(&record).map_err(|e| e.to_string())?;
    // An archive entry of the record's name is replaced, never written
    // through (it could be a link).
    let record_path = version_dir.join(RECORD);
    let _ = tokio::fs::remove_file(&record_path).await;
    let written = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&record_path)
        .await;
    let written = match written {
        Ok(mut f) => {
            use tokio::io::AsyncWriteExt;
            f.write_all(&text).await
        }
        Err(e) => Err(e),
    };
    if let Err(err) = written {
        restore(&version_dir, &aside).await;
        return Err(format!("{}: {err}", target.name));
    }
    let bin = match target.bin {
        Some(b) => version_dir.join(b),
        None => version_dir.clone(),
    };
    if !target.setup.is_empty() {
        installs.set(&key, "setting up", 0, 0);
    }
    for step in target.setup {
        if let Err(err) =
            super::jobs::run_setup(state, m, &bin, &version_dir, &step.program, &step.args).await
        {
            restore(&version_dir, &aside).await;
            return Err(format!(
                "{} was unpacked but its setup failed: {err}",
                target.name
            ));
        }
    }
    if let Err(err) = super::still_current(state, m, None) {
        restore(&version_dir, &aside).await;
        return Err(err);
    }
    cleanup(vec![aside]).await;
    {
        let (dir, version) = (dir.clone(), target.version.to_string());
        tokio::task::spawn_blocking(move || activate(&dir, &version))
            .await
            .map_err(|e| e.to_string())??;
    }
    tracing::info!(plugin = %m.id, slot = %target.slot, version = %target.version, bytes, unpacked, "plugin tool installed");
    Ok(json!({
        "tool": target.tool,
        "version": target.version,
        "downloaded": bytes,
        "bytes": unpacked,
    }))
}

/// An unpacked pack, not yet in place: its folder, that folder's name in
/// the slot, and the install's nonce.
struct Staged<'a> {
    dir: &'a Path,
    name: String,
    nonce: &'a str,
}

/// An unpacked pack becomes the slot's one version. The order is what
/// keeps a failure harmless: the record is written into the unpacked
/// folder while nothing can read it; then, with the pack to itself (every
/// read inside has ended, later ones wait), `packs::place` renames it to a
/// name no folder has, moves `current` to it in one step and sets every
/// other version aside; only after the pack is let go are the old copies
/// removed, off the reactor. Any failure before `current` moves leaves the
/// old version current and readable, and the caller removes the unpacked
/// folder; a daemon stopped at any point leaves `current` on a whole
/// version.
async fn place_pack(
    state: &Arc<AppState>,
    m: &Arc<Manifest>,
    target: &Target<'_>,
    staged: Staged<'_>,
    unpacked: u64,
) -> Result<(), String> {
    let record = Record {
        version: target.version.to_string(),
        platform: target.platform.to_string(),
        sha256: target.sha256.to_string(),
        bytes: unpacked,
        bin: None,
        installed_ms: crate::timeline::now_ms(),
    };
    let text = serde_json::to_vec(&record).map_err(|e| e.to_string())?;
    // An archive entry of the record's name is replaced, never written
    // through.
    let record_path = staged.dir.join(RECORD);
    let _ = tokio::fs::remove_file(&record_path).await;
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&record_path)
        .await
        .map_err(|e| format!("{}: {e}", target.name))?;
    {
        use tokio::io::AsyncWriteExt;
        file.write_all(&text)
            .await
            .map_err(|e| format!("{}: {e}", target.name))?;
        file.flush()
            .await
            .map_err(|e| format!("{}: {e}", target.name))?;
    }
    drop(file);
    super::still_current(state, m, None)?;
    // Unpacked and checked; what is left waits for the reads inside.
    state
        .plugin_platform
        .installs
        .set(&(m.id.clone(), target.slot.clone()), "replacing", 0, 0);
    let alone = state
        .plugin_platform
        .packs
        .alone(&m.id, &target.slot)
        .await
        .ok_or_else(|| {
            format!(
                "{} is being read and could not be replaced; the installed copy is unchanged, \
                 try again shortly",
                target.name
            )
        })?;
    // The wait may have been long: a plugin removed, updated or blocked
    // meanwhile installs nothing (the gate goes with the error).
    super::still_current(state, m, None)?;
    let root = tools_root(state);
    let (plugin, slot) = (m.id.clone(), target.slot.clone());
    let (staging, version, nonce) = (
        staged.name,
        target.version.to_string(),
        staged.nonce.to_string(),
    );
    let aside = {
        let (root, plugin, slot) = (root.clone(), plugin.clone(), slot.clone());
        tokio::task::spawn_blocking(move || {
            let _alone = alone;
            super::packs::place(&root, &plugin, &slot, &staging, &version, &nonce)
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{}: {e}", target.name))?
    };
    // The new version is current. The old ones are out of every read's
    // reach; a large pack takes a while to remove.
    if !aside.is_empty() {
        tracing::info!(plugin = %m.id, slot = %target.slot, old = aside.len(), "old data pack versions being removed");
    }
    let _ = tokio::task::spawn_blocking(move || {
        super::packs::remove_aside(&root, &plugin, &slot, &aside)
    })
    .await;
    Ok(())
}

/// Before a pack installs, what earlier work left: a removed pack's files
/// (any of this plugin's), an unfinished install's files in this slot, and
/// versions of this pack other than its current one (an update before a
/// slot kept one version, or a daemon stopped between "made current" and
/// "old removed"). The pack is held alone only while those versions are
/// renamed aside, never while anything is removed; they wait when a read
/// is inside right then (the install that follows takes them). The caller
/// holds the install slot.
async fn sweep_stale_pack(state: &Arc<AppState>, plugin: &str, slot: &str) {
    let dir = tool_dir(state, plugin, slot);
    let (root, plugin, slot) = (tools_root(state), plugin.to_string(), slot.to_string());
    let state = state.clone();
    let _ = tokio::task::spawn_blocking(move || {
        super::packs::sweep_gone(&root, &plugin);
        sweep_leftovers(&dir);
        let Some(alone) = state.plugin_platform.packs.alone_now(&plugin, &slot) else {
            return;
        };
        let aside = super::packs::set_aside_stale(&root, &plugin, &slot);
        drop(alone);
        super::packs::remove_aside(&root, &plugin, &slot, &aside);
    })
    .await;
}

/// Whether a tools folder's entry is a data pack's slot by its name:
/// `<tool>+<pack>`, two ids (`pack_slot`). What is removed inside one is
/// decided by `packs`, from each version's own record.
fn pack_slot_name(name: &str) -> bool {
    name.split_once('+')
        .is_some_and(|(tool, pack)| super::valid_id(tool) && super::valid_id(pack))
}

/// A failed install: the new copy goes and the one it replaced (a
/// reinstall's) comes back, so `current` never names a missing folder.
async fn restore(version_dir: &Path, aside: &Path) {
    let _ = tokio::fs::remove_dir_all(version_dir).await;
    let _ = tokio::fs::rename(aside, version_dir).await;
}

/// Whether `name` is what an install leaves in a tool's folder while it
/// runs: the download, the unpack, a reinstall's set-aside copy, the xz
/// fallback's temporary tar (`install_inner`'s names).
fn install_leftover(name: &str) -> bool {
    [".download-", ".unpack-", ".old-"]
        .iter()
        .any(|p| name.starts_with(p))
}

/// Remove what an install that never finished (the daemon stopped, the
/// host rebooted) left in `dir`, a tool's folder — never a link, never a
/// version or `current` (blocking). The caller holds the tool's install
/// slot, or runs before any install can start.
fn sweep_leftovers(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name();
        if !install_leftover(&name.to_string_lossy()) {
            continue;
        }
        let path = e.path();
        let removed = match std::fs::symlink_metadata(&path) {
            Ok(m) if m.is_dir() => std::fs::remove_dir_all(&path),
            Ok(_) => std::fs::remove_file(&path),
            Err(_) => continue,
        };
        if let Err(err) = removed {
            tracing::warn!(path = %path.display(), %err, "plugin tool leftover not removed");
        }
    }
}

/// At boot: every tool folder's leftovers, every data pack's versions but
/// its current one, and removed packs' files, each slot swept holding its
/// install slot (one that is installing is left alone) (blocking).
pub(crate) fn sweep_all_leftovers(state: &AppState) {
    let Ok(plugins) = std::fs::read_dir(tools_root(state)) else {
        return;
    };
    let installs = &state.plugin_platform.installs;
    for p in plugins.flatten() {
        if !p.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        // A removed pack's files a stop left (`packs::uninstall`'s name).
        let plugin = p.file_name().to_string_lossy().into_owned();
        if super::valid_id(&plugin) {
            super::packs::sweep_gone(&tools_root(state), &plugin);
        }
        let Ok(tools) = std::fs::read_dir(p.path()) else {
            continue;
        };
        for t in tools.flatten() {
            if !t.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let key = (
                p.file_name().to_string_lossy().into_owned(),
                t.file_name().to_string_lossy().into_owned(),
            );
            if !crate::lock(&installs.busy).insert(key.clone()) {
                continue;
            }
            sweep_leftovers(&t.path());
            // A pack's slot keeps one version: what an older daemon, or a
            // stop between "made current" and "old removed", left goes.
            if super::valid_id(&key.0) && pack_slot_name(&key.1) {
                if let Some(alone) = state.plugin_platform.packs.alone_now(&key.0, &key.1) {
                    let root = tools_root(state);
                    let aside = super::packs::set_aside_stale(&root, &key.0, &key.1);
                    drop(alone);
                    super::packs::remove_aside(&root, &key.0, &key.1, &aside);
                }
            }
            crate::lock(&installs.busy).remove(&key);
        }
    }
}

/// A removed plugin: all of its tools (blocking).
pub(crate) fn forget_plugin(state: &AppState, plugin: &str) {
    let dir = tools_root(state).join(plugin);
    if dir.exists() && !dir.is_symlink() {
        if let Err(err) = std::fs::remove_dir_all(&dir) {
            tracing::warn!(%plugin, %err, "plugin tools not removed");
        }
    }
}

fn find<'a>(m: &'a Manifest, tool: &str) -> Option<&'a ToolDecl> {
    m.tools.iter().find(|t| t.id == tool)
}

/// `GET /plugins/{pid}/tools`: the card's Tools section, a row per program
/// tool and a row per data pack.
pub(crate) async fn list_route(
    State(state): State<Arc<AppState>>,
    AxPath(pid): AxPath<String>,
) -> Response {
    let Some(m) = super::manifest(&state, &pid) else {
        return super::not_found(&format!("plugin {pid}"));
    };
    let mut tools = Vec::new();
    for t in &m.tools {
        if t.is_data() {
            for p in &t.packs {
                let mut row = pack_json(&state, &m, t, p).await;
                row["tool"] = json!(t.id);
                row["kind"] = json!(t.kind.as_str());
                row["tool_name"] = json!(t.name);
                row["programs"] = json!([]);
                tools.push(row);
            }
            continue;
        }
        let mut row = tool_json(&state, &m, t).await;
        row["pack"] = Value::Null;
        tools.push(row);
    }
    Json(json!({"plugin": m.id, "tools": tools})).into_response()
}

/// Why `m` can't install anything now: a fault, a block, a policy or no
/// trust (a 409 with the reason).
fn install_refused(state: &AppState, m: &Manifest) -> Option<Response> {
    if let Some(fault) = &m.origin.fault {
        return Some((StatusCode::CONFLICT, Json(json!({"error": fault}))).into_response());
    }
    if super::trust::hold(state, m).is_some() {
        return Some(
            (
                StatusCode::CONFLICT,
                Json(json!({"error": format!("{} can't run here until it is trusted and allowed", m.name)})),
            )
                .into_response(),
        );
    }
    None
}

/// An install's answer: detached, so a window that goes away mid-download
/// doesn't strand it.
async fn answer_install(
    work: impl std::future::Future<Output = Result<Value, String>> + Send + 'static,
) -> Response {
    match tokio::spawn(work).await {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(err)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"error": err})),
        )
            .into_response(),
        Err(err) => super::bad_request(format!("the install failed: {err}")),
    }
}

/// `POST /plugins/{pid}/tools/{tool}/install`: the user's click (Install,
/// Update): download, check, unpack, set up. Held plugins can't; a data
/// tool installs one pack at a time (`install_pack_route`).
pub(crate) async fn install_route(
    State(state): State<Arc<AppState>>,
    AxPath((pid, tool)): AxPath<(String, String)>,
) -> Response {
    let Some(m) = super::manifest(&state, &pid) else {
        return super::not_found(&format!("plugin {pid}"));
    };
    if let Some(refused) = install_refused(&state, &m) {
        return refused;
    }
    let Some(decl) = find(&m, &tool).cloned() else {
        return super::not_found(&format!("tool {tool} of {}", m.name));
    };
    if decl.is_data() {
        return super::bad_request(data_tool_refusal(&decl));
    }
    let state2 = state.clone();
    answer_install(async move { install(&state2, &m, &decl).await }).await
}

/// `POST /plugins/{pid}/tools/{tool}/packs/{pack}/install`: the user's
/// click on one data pack (Install, Update): download, check, unpack as
/// data. The same gates as a tool's install.
pub(crate) async fn install_pack_route(
    State(state): State<Arc<AppState>>,
    AxPath((pid, tool, pack)): AxPath<(String, String, String)>,
) -> Response {
    let Some(m) = super::manifest(&state, &pid) else {
        return super::not_found(&format!("plugin {pid}"));
    };
    if let Some(refused) = install_refused(&state, &m) {
        return refused;
    }
    let Some(decl) = find(&m, &tool).cloned() else {
        return super::not_found(&format!("tool {tool} of {}", m.name));
    };
    if !decl.is_data() {
        return super::bad_request(format!(
            "{} is a program tool: install it without naming a pack",
            decl.name
        ));
    }
    let Some(p) = decl.pack(&pack).cloned() else {
        return super::not_found(&format!("pack {pack} of {}", decl.name));
    };
    let state2 = state.clone();
    answer_install(async move { install_pack(&state2, &m, &decl, &p).await }).await
}

/// Remove a slot's folder, every version of it, unless it is installing.
/// The error is the route's whole answer, as the upload routes return theirs.
#[allow(clippy::result_large_err)]
async fn remove_slot(state: &Arc<AppState>, pid: &str, slot: &str) -> Result<bool, Response> {
    if crate::lock(&state.plugin_platform.installs.busy)
        .contains(&(pid.to_string(), slot.to_string()))
    {
        return Err((
            StatusCode::CONFLICT,
            Json(json!({"error": "it is installing now"})),
        )
            .into_response());
    }
    let dir = tool_dir(state, pid, slot);
    let removed = tokio::task::spawn_blocking(move || {
        if dir.exists() && !dir.is_symlink() {
            std::fs::remove_dir_all(&dir).map(|()| true)
        } else {
            Ok(false)
        }
    })
    .await;
    match removed {
        Ok(Ok(removed)) => Ok(removed),
        Ok(Err(err)) => Err(super::bad_request(err.to_string())),
        Err(err) => Err(super::bad_request(err.to_string())),
    }
}

/// Remove a data pack: every version of it, whatever is current. With the
/// pack to itself (every read inside has ended) and its install slot held,
/// the whole slot is renamed out of the way in one step, so from then on
/// every read is told the pack is not installed and an install starts into
/// a fresh folder; its files are removed after, off the reactor, with
/// nothing held. Detached, so a window that goes away doesn't strand it; a
/// stop or a failure while the files go leaves a name the next start and
/// the next pack install take (`packs::sweep_gone`). While it waits for
/// reads the row shows `removing`.
#[allow(clippy::result_large_err)]
async fn remove_pack(state: &Arc<AppState>, pid: &str, slot: &str) -> Result<bool, Response> {
    let conflict = |why: &str| (StatusCode::CONFLICT, Json(json!({"error": why}))).into_response();
    let key = (pid.to_string(), slot.to_string());
    if !crate::lock(&state.plugin_platform.installs.busy).insert(key.clone()) {
        return Err(conflict("it is installing now"));
    }
    state.plugin_platform.installs.set(&key, "removing", 0, 0);
    let work = {
        let state = state.clone();
        tokio::spawn(async move {
            let root = tools_root(&state);
            let gone = match state.plugin_platform.packs.alone(&key.0, &key.1).await {
                None => Err(None),
                Some(alone) => {
                    let (root, plugin, slot) = (root.clone(), key.0.clone(), key.1.clone());
                    tokio::task::spawn_blocking(move || {
                        let _alone = alone;
                        super::packs::uninstall(&root, &plugin, &slot)
                    })
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r)
                    .map_err(Some)
                }
            };
            crate::lock(&state.plugin_platform.installs.busy).remove(&key);
            crate::lock(&state.plugin_platform.installs.progress).remove(&key);
            let Some(gone) = gone? else {
                return Ok(false);
            };
            let plugin = key.0.clone();
            let removed = tokio::task::spawn_blocking(move || {
                super::packs::remove_gone(&root, &plugin, &gone)
            })
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
            if let Err(err) = removed {
                // Not installed any more either way; the next start, or
                // this plugin's next pack install, takes what is left.
                tracing::warn!(plugin = %key.0, slot = %key.1, %err, "removed data pack's files not all removed");
            }
            Ok::<bool, Option<String>>(true)
        })
    };
    match work.await {
        Ok(Ok(removed)) => Ok(removed),
        Ok(Err(None)) => Err(conflict("it is being read now; try again shortly")),
        Ok(Err(Some(err))) => Err(super::bad_request(err)),
        Err(err) => Err(super::bad_request(err.to_string())),
    }
}

/// `DELETE /plugins/{pid}/tools/{tool}`: Remove — every version of it. A
/// data tool removes one pack at a time (`remove_pack_route`).
pub(crate) async fn remove_route(
    State(state): State<Arc<AppState>>,
    AxPath((pid, tool)): AxPath<(String, String)>,
) -> Response {
    if !super::valid_id(&pid) || !super::valid_id(&tool) {
        return super::not_found("unknown tool");
    }
    if let Some(m) = super::manifest(&state, &pid) {
        if let Some(decl) = find(&m, &tool).filter(|t| t.is_data()) {
            return super::bad_request(data_tool_refusal(decl));
        }
    }
    match remove_slot(&state, &pid, &tool).await {
        Ok(removed) => {
            super::activity::record(&state, &pid, json!({"kind": "tool-remove", "tool": tool}))
                .await;
            Json(json!({"tool": tool, "removed": removed})).into_response()
        }
        Err(refused) => refused,
    }
}

/// `DELETE /plugins/{pid}/tools/{tool}/packs/{pack}`: Remove one data pack,
/// every version of it.
pub(crate) async fn remove_pack_route(
    State(state): State<Arc<AppState>>,
    AxPath((pid, tool, pack)): AxPath<(String, String, String)>,
) -> Response {
    if !super::valid_id(&pid) || !super::valid_id(&tool) || !super::valid_id(&pack) {
        return super::not_found("unknown pack");
    }
    if let Some(m) = super::manifest(&state, &pid) {
        if let Some(decl) = find(&m, &tool).filter(|t| !t.is_data()) {
            return super::bad_request(format!(
                "{} is a program tool: remove it without naming a pack",
                decl.name
            ));
        }
    }
    match remove_pack(&state, &pid, &pack_slot(&tool, &pack)).await {
        Ok(removed) => {
            super::activity::record(
                &state,
                &pid,
                json!({"kind": "tool-remove", "tool": tool, "pack": pack}),
            )
            .await;
            Json(json!({"tool": tool, "pack": pack, "removed": removed})).into_response()
        }
        Err(refused) => refused,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(label: &str) -> PathBuf {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-unpack-{}-{label}-{}",
            std::process::id(),
            &chimaera_core::generate_token()[..8]
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A manifest names `jq` on every platform; on Windows the tool's folder
    /// holds `jq.exe` (a lone download is saved so, archives ship it so).
    #[tokio::test]
    async fn a_tool_program_is_found_by_its_windows_extension() {
        let bin = temp("program");
        let on_disk = |name: &str| {
            if cfg!(windows) {
                format!("{name}.exe")
            } else {
                name.to_string()
            }
        };
        for name in ["jq", "python3.11"] {
            std::fs::write(bin.join(on_disk(name)), b"x").unwrap();
            assert_eq!(tool_program(&bin, name).await, bin.join(on_disk(name)));
        }
        // A named-alike file Windows wouldn't run never wins over the program.
        #[cfg(windows)]
        {
            std::fs::write(bin.join("jq"), b"x").unwrap();
            assert_eq!(tool_program(&bin, "jq").await, bin.join("jq.exe"));
        }
        // Nothing there: the plain join, which the caller checks as before.
        assert_eq!(tool_program(&bin, "absent").await, bin.join("absent"));
    }

    /// A tar whose entries are written raw (the builder refuses `..` and
    /// absolute names, which is the point here). A link name longer than the
    /// header's 100 bytes (an absolute path under macOS's long `$TMPDIR`)
    /// rides a GNU long-link entry ahead of its own, as GNU tar writes it.
    fn tar_of(entries: &[(&str, tar::EntryType, &[u8], &str)]) -> Vec<u8> {
        let mut out = tar::Builder::new(Vec::new());
        for (name, kind, body, link) in entries {
            let mut h = tar::Header::new_old();
            let short_link = link.len() <= h.as_old().linkname.len();
            if !short_link {
                let mut long = tar::Header::new_gnu();
                let marker = b"././@LongLink";
                long.as_gnu_mut().unwrap().name[..marker.len()].copy_from_slice(marker);
                long.set_entry_type(tar::EntryType::GNULongLink);
                let mut text = link.as_bytes().to_vec();
                text.push(0);
                long.set_size(text.len() as u64);
                long.set_cksum();
                out.append(&long, &text[..]).unwrap();
            }
            {
                let raw = h.as_old_mut();
                raw.name[..name.len()].copy_from_slice(name.as_bytes());
                if short_link {
                    raw.linkname[..link.len()].copy_from_slice(link.as_bytes());
                }
            }
            h.set_entry_type(*kind);
            h.set_mode(0o755);
            h.set_size(body.len() as u64);
            h.set_cksum();
            out.append(&h, *body).unwrap();
        }
        out.into_inner().unwrap()
    }

    fn unpack_bytes(bytes: &[u8], label: &str) -> Result<(PathBuf, u64), String> {
        let dir = temp(label);
        let archive = dir.join("a.tar");
        std::fs::write(&archive, bytes).unwrap();
        let dest = dir.join("out");
        unpack(&archive, "tar", &dest, "x", 1 << 20, 100).map(|n| (dest, n))
    }

    #[cfg(unix)]
    #[test]
    fn a_good_archive_unpacks_with_its_inside_links() {
        let bytes = tar_of(&[
            ("tool/", tar::EntryType::Directory, b"", ""),
            ("tool/bin/", tar::EntryType::Directory, b"", ""),
            (
                "tool/bin/run",
                tar::EntryType::Regular,
                b"#!/bin/sh\necho hi\n",
                "",
            ),
            ("tool/run-link", tar::EntryType::Symlink, b"", "bin/run"),
        ]);
        let (dest, n) = unpack_bytes(&bytes, "good").unwrap();
        assert_eq!(n, 18);
        assert!(dest.join("tool/bin/run").is_file());
        assert_eq!(
            std::fs::read_link(dest.join("tool/run-link")).unwrap(),
            PathBuf::from("bin/run")
        );
        use std::os::unix::fs::PermissionsExt;
        assert_ne!(
            std::fs::metadata(dest.join("tool/bin/run"))
                .unwrap()
                .permissions()
                .mode()
                & 0o111,
            0
        );
    }

    /// `bytes` through the host's `xz` (None where it has none).
    fn xz_of(bytes: &[u8]) -> Option<Vec<u8>> {
        use std::io::Write as _;
        let mut child = std::process::Command::new("xz")
            .args(["-c", "-T1"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .ok()?;
        child.stdin.take()?.write_all(bytes).ok()?;
        let out = child.wait_with_output().ok()?;
        out.status.success().then_some(out.stdout)
    }

    fn unpack_xz(bytes: &[u8], label: &str) -> Result<PathBuf, String> {
        let dir = temp(label);
        let archive = dir.join("a.tar.xz");
        std::fs::write(&archive, bytes).unwrap();
        let dest = dir.join("out");
        unpack(&archive, "tar.xz", &dest, "x", 1 << 20, 100).map(|_| dest)
    }

    #[test]
    fn a_tar_xz_streams_through_xz_with_every_check_and_a_cut_one_is_refused() {
        let tar = tar_of(&[
            ("tool/", tar::EntryType::Directory, b"", ""),
            ("tool/run", tar::EntryType::Regular, b"#!/bin/sh\n", ""),
        ]);
        let Some(xz) = xz_of(&tar) else {
            eprintln!("no xz on this host: the streamed path is untested here");
            return;
        };
        let dest = unpack_xz(&xz, "xz-good").unwrap();
        assert_eq!(
            std::fs::read(dest.join("tool/run")).unwrap(),
            b"#!/bin/sh\n"
        );
        // The entries are still ours to check.
        let evil = xz_of(&tar_of(&[("../evil", tar::EntryType::Regular, b"x", "")])).unwrap();
        assert!(unpack_xz(&evil, "xz-evil").unwrap_err().contains("`..`"));
        // A stream cut short installs nothing, even where the tar reader
        // would have stopped quietly.
        let cut = &xz[..xz.len() - 16];
        assert!(unpack_xz(cut, "xz-cut").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_tools_folder_setting_expands_home_and_variables() {
        let var = |name: &str| match name {
            "SCRATCH" => Some("/scratch/users/me".to_string()),
            _ => None,
        };
        let home = Some(Path::new("/home/me"));
        assert_eq!(
            expand_dir("~/tools", home, var).unwrap(),
            PathBuf::from("/home/me/tools")
        );
        assert!(expand_dir("~/tools", None, var).is_err());
        assert_eq!(
            expand_dir("$SCRATCH/chimaera-tools", home, var).unwrap(),
            PathBuf::from("/scratch/users/me/chimaera-tools")
        );
        assert_eq!(
            expand_dir("${SCRATCH}/t", home, var).unwrap(),
            PathBuf::from("/scratch/users/me/t")
        );
        assert_eq!(
            expand_dir("/opt/tools", home, var).unwrap(),
            PathBuf::from("/opt/tools")
        );
        assert!(expand_dir("$GROUP_HOME/t", home, var)
            .unwrap_err()
            .contains("GROUP_HOME"));
        assert!(expand_dir("tools", home, var)
            .unwrap_err()
            .contains("absolute"));
        assert!(expand_dir("${SCRATCH/t", home, var).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn an_unfinished_installs_leftovers_go_and_nothing_else() {
        let dir = temp("leftovers");
        let outside = temp("leftovers-outside");
        std::fs::write(outside.join("keep"), b"x").unwrap();
        std::fs::write(dir.join(".download-abc"), b"x").unwrap();
        std::fs::write(dir.join(".download-abc.tar.tmp"), b"x").unwrap();
        std::fs::create_dir_all(dir.join(".unpack-abc/a")).unwrap();
        std::fs::create_dir_all(dir.join(".old-abc")).unwrap();
        std::os::unix::fs::symlink(&outside, dir.join(".old-link")).unwrap();
        std::fs::create_dir_all(dir.join("1.0.0/bin")).unwrap();
        std::os::unix::fs::symlink("1.0.0", dir.join("current")).unwrap();
        sweep_leftovers(&dir);
        let mut left: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, ["1.0.0", "current"]);
        assert!(
            outside.join("keep").exists(),
            "a link is removed, never followed"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_hostile_archive_corpus_is_refused() {
        let outside = temp("outside");
        let cases: Vec<(&str, Vec<u8>, &str)> = vec![
            (
                "dotdot",
                tar_of(&[("../evil", tar::EntryType::Regular, b"x", "")]),
                "`..`",
            ),
            (
                "absolute",
                tar_of(&[("/tmp/evil", tar::EntryType::Regular, b"x", "")]),
                "absolute",
            ),
            (
                "hardlink",
                tar_of(&[("a", tar::EntryType::Link, b"", "/etc/passwd")]),
                "hard link",
            ),
            (
                "link-out",
                tar_of(&[("a", tar::EntryType::Symlink, b"", "../../etc")]),
                "leaves the folder",
            ),
            (
                "link-abs",
                tar_of(&[("a", tar::EntryType::Symlink, b"", "/etc")]),
                "leaves the folder",
            ),
            (
                "through-link",
                tar_of(&[
                    ("sub/", tar::EntryType::Directory, b"", ""),
                    ("link", tar::EntryType::Symlink, b"", "sub"),
                    ("link/file", tar::EntryType::Regular, b"x", ""),
                ]),
                "a link where a folder must be",
            ),
            (
                "over-a-link",
                tar_of(&[
                    ("f", tar::EntryType::Symlink, b"", "g"),
                    ("f", tar::EntryType::Regular, b"x", ""),
                ]),
                "exists",
            ),
            (
                // Each link inside when read alone; together, above the folder.
                "link-chain",
                tar_of(&[
                    ("d/", tar::EntryType::Directory, b"", ""),
                    ("d/e", tar::EntryType::Symlink, b"", ".."),
                    ("f", tar::EntryType::Symlink, b"", "d/e/../x"),
                ]),
                "through another link",
            ),
            (
                "link-loop",
                tar_of(&[
                    ("a", tar::EntryType::Symlink, b"", "b"),
                    ("b", tar::EntryType::Symlink, b"", "a"),
                ]),
                "through another link",
            ),
            (
                "device",
                tar_of(&[("dev", tar::EntryType::Char, b"", "")]),
                "Char",
            ),
            (
                "fifo",
                tar_of(&[("p", tar::EntryType::Fifo, b"", "")]),
                "Fifo",
            ),
        ];
        for (label, bytes, why) in cases {
            let err = unpack_bytes(&bytes, label).unwrap_err();
            assert!(err.contains(why), "{label}: {err}");
        }
        // Nothing landed outside.
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
        // The limits.
        let many: Vec<(String, tar::EntryType, &[u8], &str)> = (0..101)
            .map(|i| (format!("f{i}"), tar::EntryType::Regular, &b"x"[..], ""))
            .collect();
        let refs: Vec<(&str, tar::EntryType, &[u8], &str)> = many
            .iter()
            .map(|(n, k, b, l)| (n.as_str(), *k, *b, *l))
            .collect();
        assert!(unpack_bytes(&tar_of(&refs), "many")
            .unwrap_err()
            .contains("entries"));
        let big = vec![0u8; (1 << 20) + 1];
        assert!(unpack_bytes(
            &tar_of(&[("big", tar::EntryType::Regular, &big, "")]),
            "big"
        )
        .unwrap_err()
        .contains("unpacked"));
    }

    /// A zip of `(name, body, unix mode)`; a mode with `S_IFLNK` makes a
    /// link whose target is the body. Names are written as given (the
    /// writer keeps only permission bits, so no device or FIFO here).
    fn zip_of(entries: &[(&str, &[u8], u32)]) -> Vec<u8> {
        use zip::write::SimpleFileOptions;
        let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, body, mode) in entries {
            let options = SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored)
                .unix_permissions(*mode & 0o7777);
            if mode & 0o170000 == 0o120000 {
                out.add_symlink(*name, String::from_utf8_lossy(body), options)
                    .unwrap();
            } else {
                out.start_file(*name, options).unwrap();
                out.write_all(body).unwrap();
            }
        }
        out.finish().unwrap().into_inner()
    }

    fn unpack_zip_bytes(bytes: &[u8], label: &str, max_entries: usize) -> Result<PathBuf, String> {
        let dir = temp(label);
        let archive = dir.join("a.zip");
        std::fs::write(&archive, bytes).unwrap();
        let dest = dir.join("out");
        unpack(&archive, "zip", &dest, "x", 1 << 20, max_entries).map(|_| dest)
    }

    #[cfg(unix)]
    #[test]
    fn the_hostile_zip_corpus_is_refused() {
        let good = zip_of(&[
            ("bin/tool", b"#!/bin/sh\n", 0o100755),
            ("bin/alias", b"tool", 0o120777),
        ]);
        let out = unpack_zip_bytes(&good, "zip-good", 100).unwrap();
        assert!(out.join("bin/tool").is_file());
        assert!(out.join("bin/alias").is_symlink());
        let big = vec![0u8; (1 << 20) + 1];
        let cases: Vec<(&str, Vec<u8>, &str)> = vec![
            ("zip-dotdot", zip_of(&[("../evil", b"x", 0o100644)]), "`..`"),
            (
                "zip-absolute",
                zip_of(&[("/tmp/evil", b"x", 0o100644)]),
                "absolute",
            ),
            (
                "zip-link-out",
                zip_of(&[("a", b"../../etc", 0o120777)]),
                "leaves the folder",
            ),
            (
                "zip-link-abs",
                zip_of(&[("a", b"/etc", 0o120777)]),
                "leaves the folder",
            ),
            ("zip-big", zip_of(&[("big", &big, 0o100644)]), "unpacked"),
        ];
        for (label, bytes, why) in cases {
            let err = unpack_zip_bytes(&bytes, label, 100).unwrap_err();
            assert!(err.contains(why), "{label}: {err}");
        }
        // Too many, refused by the count before the first is written.
        let names: Vec<String> = (0..11).map(|i| format!("f{i}")).collect();
        let many: Vec<(&str, &[u8], u32)> = names
            .iter()
            .map(|n| (n.as_str(), &b"x"[..], 0o100644))
            .collect();
        let dir = temp("zip-many");
        let archive = dir.join("a.zip");
        std::fs::write(&archive, zip_of(&many)).unwrap();
        let dest = dir.join("out");
        let err = unpack(&archive, "zip", &dest, "x", 1 << 20, 10).unwrap_err();
        assert!(err.contains("entries"), "{err}");
        assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 0);
    }

    #[test]
    fn a_second_entry_of_the_same_name_is_refused() {
        // Never over a file already unpacked (`O_EXCL`), whatever the case
        // of its name on a case-insensitive filesystem.
        let twice = tar_of(&[
            ("bin/x", tar::EntryType::Regular, b"one", ""),
            ("bin/x", tar::EntryType::Regular, b"two", ""),
        ]);
        let err = unpack_bytes(&twice, "dup").unwrap_err();
        assert!(err.contains("exists"), "{err}");
        let dir = temp("case-probe");
        std::fs::write(dir.join("Probe"), b"").unwrap();
        if dir.join("probe").exists() {
            let cased = tar_of(&[
                ("Bin/x", tar::EntryType::Regular, b"one", ""),
                ("bin/x", tar::EntryType::Regular, b"two", ""),
            ]);
            let err = unpack_bytes(&cased, "case").unwrap_err();
            assert!(err.contains("exists"), "{err}");
            // An agent's package replaces a file by its exact name only.
            let err = unpack_package_bytes(&cased, "case-package", None).unwrap_err();
            assert!(err.contains("exists"), "{err}");
        }
    }

    /// `bytes` through [`unpack_package`], as an agent install unpacks.
    fn unpack_package_bytes(
        bytes: &[u8],
        label: &str,
        only: Option<&str>,
    ) -> Result<PathBuf, String> {
        let dir = temp(label);
        let archive = dir.join("a.tar");
        std::fs::write(&archive, bytes).unwrap();
        let dest = dir.join("out");
        unpack_package(
            &archive,
            "tar",
            &dest,
            1 << 20,
            100,
            only.map(Path::new),
            Arc::new(|| false),
        )
        .map(|_| dest)
    }

    /// Every name under `dir`, `/`-separated, sorted.
    fn names_in(dir: &Path) -> Vec<String> {
        let mut names = Vec::new();
        let mut pending = vec![dir.to_path_buf()];
        while let Some(at) = pending.pop() {
            for entry in std::fs::read_dir(&at).unwrap().flatten() {
                let path = entry.path();
                let rel = path.strip_prefix(dir).unwrap();
                names.push(rel.to_string_lossy().replace('\\', "/"));
                if entry.file_type().unwrap().is_dir() {
                    pending.push(path);
                }
            }
        }
        names.sort();
        names
    }

    #[test]
    fn an_archives_own_root_entry_is_nothing_to_unpack() {
        // `tar -C dir .` writes the folder itself first, as `./`.
        for (label, root) in [("root-slash", "./"), ("root-dot", ".")] {
            let bytes = tar_of(&[
                (root, tar::EntryType::Directory, b"", ""),
                ("./bin/", tar::EntryType::Directory, b"", ""),
                ("./bin/run", tar::EntryType::Regular, b"hi", ""),
            ]);
            let (dest, n) = unpack_bytes(&bytes, label).unwrap();
            assert_eq!(n, 2);
            assert_eq!(names_in(&dest), ["bin", "bin/run"]);
            let dest = unpack_package_bytes(&bytes, &format!("{label}-package"), None).unwrap();
            assert_eq!(std::fs::read(dest.join("bin/run")).unwrap(), b"hi");
        }
        // A file with no name is still refused, by every caller.
        let nameless = tar_of(&[("./", tar::EntryType::Regular, b"x", "")]);
        for err in [
            unpack_bytes(&nameless, "nameless").unwrap_err(),
            unpack_package_bytes(&nameless, "nameless-package", None).unwrap_err(),
        ] {
            assert!(err.contains("no name"), "{err}");
        }
        let zipped = zip_of(&[("./", b"", 0o755), ("./a", b"x", 0o644)]);
        let dest = unpack_zip_bytes(&zipped, "root-zip", 10).unwrap();
        assert_eq!(names_in(&dest), ["a"]);
    }

    #[test]
    fn a_package_takes_a_hard_link_to_its_own_file_as_a_copy() {
        // What a tree with `zsh` and `zsh-5.9` as one inode looks like.
        let far = format!("{}bin/zsh", "./".repeat(50));
        assert!(far.len() > 100);
        let linked = tar_of(&[
            ("./", tar::EntryType::Directory, b"", ""),
            ("bin/zsh", tar::EntryType::Regular, b"shell", ""),
            ("bin/zsh-5.9", tar::EntryType::Link, b"", "bin/zsh"),
            ("other/again", tar::EntryType::Link, b"", "./bin/zsh-5.9"),
            // A link name past the header's 100 bytes (a GNU long link).
            ("other/far", tar::EntryType::Link, b"", far.as_str()),
        ]);
        let dest = unpack_package_bytes(&linked, "hardlink", None).unwrap();
        for copy in ["bin/zsh", "bin/zsh-5.9", "other/again", "other/far"] {
            assert_eq!(std::fs::read(dest.join(copy)).unwrap(), b"shell", "{copy}");
            #[cfg(unix)]
            {
                use std::os::unix::fs::{MetadataExt, PermissionsExt};
                let meta = std::fs::metadata(dest.join(copy)).unwrap();
                assert_ne!(meta.permissions().mode() & 0o111, 0, "{copy}");
                assert_eq!(meta.nlink(), 1, "{copy}: a copy, not a shared inode");
            }
        }
        // A plugin's tool archive is refused for the very same entry.
        let err = unpack_bytes(&linked, "hardlink-tool").unwrap_err();
        assert!(err.contains("hard link"), "{err}");

        // A copy counts against the budget like the file it copies.
        let big = vec![7u8; 600 << 10];
        let bomb = tar_of(&[
            ("big", tar::EntryType::Regular, &big, ""),
            ("big-2", tar::EntryType::Link, b"", "big"),
        ]);
        let err = unpack_package_bytes(&bomb, "hardlink-budget", None).unwrap_err();
        assert!(err.contains("unpacked"), "{err}");

        // Anything but a file this unpack already wrote is refused.
        let outside = temp("hardlink-outside");
        std::fs::write(outside.join("secret"), b"s").unwrap();
        let absolute = outside.join("secret").to_string_lossy().replace('\\', "/");
        let long_dotdot = format!("{}secret", "../".repeat(40));
        assert!(long_dotdot.len() > 100);
        let cases: Vec<(&str, Vec<u8>)> = vec![
            (
                "absolute",
                tar_of(&[("a", tar::EntryType::Link, b"", "/etc/passwd")]),
            ),
            (
                "absolute-here",
                tar_of(&[("a", tar::EntryType::Link, b"", absolute.as_str())]),
            ),
            (
                "dotdot",
                tar_of(&[("a", tar::EntryType::Link, b"", "../secret")]),
            ),
            (
                "not-yet",
                tar_of(&[
                    ("a", tar::EntryType::Link, b"", "later"),
                    ("later", tar::EntryType::Regular, b"x", ""),
                ]),
            ),
            (
                "a-folder",
                tar_of(&[
                    ("d/", tar::EntryType::Directory, b"", ""),
                    ("a", tar::EntryType::Link, b"", "d"),
                ]),
            ),
            (
                "a-link",
                tar_of(&[
                    ("f", tar::EntryType::Regular, b"x", ""),
                    ("s", tar::EntryType::Symlink, b"", "f"),
                    ("a", tar::EntryType::Link, b"", "s"),
                ]),
            ),
            (
                "itself",
                tar_of(&[
                    ("f", tar::EntryType::Regular, b"x", ""),
                    ("f", tar::EntryType::Link, b"", "f"),
                ]),
            ),
            ("nothing", tar_of(&[("a", tar::EntryType::Link, b"", "")])),
            // Past the old header's 100 bytes: a GNU long-link entry.
            (
                "long-dotdot",
                tar_of(&[("a", tar::EntryType::Link, b"", long_dotdot.as_str())]),
            ),
        ];
        for (label, bytes) in cases {
            let err = unpack_package_bytes(&bytes, &format!("hardlink-{label}"), None).unwrap_err();
            assert!(err.contains("hard link"), "{label}: {err}");
        }
        assert_eq!(names_in(&outside), ["secret"]);
    }

    #[test]
    fn a_package_lets_a_later_entry_replace_only_a_file_it_wrote() {
        // `tar` keeps the later of two entries of one name.
        let twice = tar_of(&[
            ("bin/x", tar::EntryType::Regular, b"one", ""),
            ("bin/y", tar::EntryType::Link, b"", "bin/x"),
            ("bin/x", tar::EntryType::Regular, b"second", ""),
        ]);
        let dest = unpack_package_bytes(&twice, "replace", None).unwrap();
        assert_eq!(std::fs::read(dest.join("bin/x")).unwrap(), b"second");
        // The copy made of the first keeps what it copied.
        assert_eq!(std::fs::read(dest.join("bin/y")).unwrap(), b"one");
        assert_eq!(names_in(&dest), ["bin", "bin/x", "bin/y"]);

        // Never over a folder, and never over or through a link.
        let over_folder = tar_of(&[
            ("d/", tar::EntryType::Directory, b"", ""),
            ("d", tar::EntryType::Regular, b"x", ""),
        ]);
        assert!(unpack_package_bytes(&over_folder, "replace-folder", None).is_err());
        #[cfg(unix)]
        {
            let outside = temp("replace-outside");
            std::fs::write(outside.join("victim"), b"kept").unwrap();
            let over_link = tar_of(&[
                ("g", tar::EntryType::Regular, b"x", ""),
                ("f", tar::EntryType::Symlink, b"", "g"),
                ("f", tar::EntryType::Regular, b"y", ""),
            ]);
            let err = unpack_package_bytes(&over_link, "replace-link", None).unwrap_err();
            assert!(err.contains("exists"), "{err}");
            assert_eq!(std::fs::read(outside.join("victim")).unwrap(), b"kept");
        }
    }

    #[test]
    fn a_package_still_refuses_what_leaves_the_folder_or_is_no_file() {
        let cases: Vec<(&str, Vec<u8>)> = vec![
            (
                "dotdot",
                tar_of(&[("../evil", tar::EntryType::Regular, b"x", "")]),
            ),
            (
                "absolute",
                tar_of(&[("/tmp/evil", tar::EntryType::Regular, b"x", "")]),
            ),
            (
                "link-out",
                tar_of(&[("a", tar::EntryType::Symlink, b"", "../../etc")]),
            ),
            (
                "link-abs",
                tar_of(&[("a", tar::EntryType::Symlink, b"", "/etc")]),
            ),
            ("device", tar_of(&[("dev", tar::EntryType::Char, b"", "")])),
            ("fifo", tar_of(&[("p", tar::EntryType::Fifo, b"", "")])),
            (
                "sparse",
                tar_of(&[("s", tar::EntryType::GNUSparse, b"", "")]),
            ),
        ];
        for (label, bytes) in cases {
            assert!(
                unpack_package_bytes(&bytes, &format!("package-{label}"), None).is_err(),
                "{label}"
            );
        }
    }

    #[test]
    fn one_member_is_unpacked_when_only_it_is_asked_for() {
        // Antigravity's script ran `tar -x … antigravity`: the rest of the
        // tarball was never made, so it is never judged either.
        let bytes = tar_of(&[
            ("./", tar::EntryType::Directory, b"", ""),
            ("README", tar::EntryType::Regular, b"read me", ""),
            ("alias", tar::EntryType::Link, b"", "/etc/passwd"),
            ("dev", tar::EntryType::Char, b"", ""),
            ("./antigravity", tar::EntryType::Regular, b"the binary", ""),
            ("away", tar::EntryType::Symlink, b"", "../../elsewhere"),
            (
                "sub/antigravity",
                tar::EntryType::Regular,
                b"not this one",
                "",
            ),
        ]);
        let dest = unpack_package_bytes(&bytes, "only", Some("antigravity")).unwrap();
        assert_eq!(names_in(&dest), ["antigravity"]);
        assert_eq!(
            std::fs::read(dest.join("antigravity")).unwrap(),
            b"the binary"
        );
        // The whole archive, asked for, is refused for what it holds.
        assert!(unpack_package_bytes(&bytes, "only-all", None).is_err());
        // A member that is not there leaves an empty folder for the caller.
        let dest = unpack_package_bytes(&bytes, "only-missing", Some("agy")).unwrap();
        assert!(names_in(&dest).is_empty());
    }

    fn unpack_data_bytes(bytes: &[u8], kind: &str, label: &str) -> Result<PathBuf, String> {
        let dir = temp(label);
        let archive = dir.join("a");
        std::fs::write(&archive, bytes).unwrap();
        let dest = dir.join("out");
        let result = unpack_data(&archive, kind, &dest, 1 << 20, 10, 1 << 10).map(|_| dest.clone());
        if result.is_err() {
            assert!(!dest.exists(), "{label}: a refusal leaves nothing");
        }
        result
    }

    // Windows files have no execute bits.
    #[cfg(unix)]
    #[test]
    fn a_data_pack_unpacks_plain_files_without_execute_bits() {
        use std::os::unix::fs::PermissionsExt;
        let ok = tar_of(&[
            ("d/", tar::EntryType::Directory, b"", ""),
            ("d/run", tar::EntryType::Regular, b"#!/bin/sh\n", ""),
        ]);
        let out = unpack_data_bytes(&ok, "tar", "data-ok").unwrap();
        let mode = std::fs::metadata(out.join("d/run"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o111, 0, "{mode:o}");
        let zipped = zip_of(&[("bin/tool", b"#!/bin/sh\n", 0o100755)]);
        let out = unpack_data_bytes(&zipped, "zip", "data-zip").unwrap();
        let mode = std::fs::metadata(out.join("bin/tool"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o111, 0, "{mode:o}");

        let big = vec![0u8; (1 << 10) + 1];
        let names: Vec<String> = (0..11).map(|i| format!("f{i}")).collect();
        let many: Vec<(&str, tar::EntryType, &[u8], &str)> = names
            .iter()
            .map(|n| (n.as_str(), tar::EntryType::Regular, &b"x"[..], ""))
            .collect();
        for (label, bytes, kind, why) in [
            // A link that stays inside is still a link.
            (
                "data-link",
                tar_of(&[
                    ("a", tar::EntryType::Regular, b"x", ""),
                    ("b", tar::EntryType::Symlink, b"", "a"),
                ]),
                "tar",
                "a link",
            ),
            (
                "data-zip-link",
                zip_of(&[("a", b"x", 0o100644), ("b", b"a", 0o120777)]),
                "zip",
                "a link",
            ),
            (
                "data-hard",
                tar_of(&[
                    ("a", tar::EntryType::Regular, b"x", ""),
                    ("b", tar::EntryType::Link, b"", "a"),
                ]),
                "tar",
                "hard link",
            ),
            (
                "data-char",
                tar_of(&[("c", tar::EntryType::Char, b"", "")]),
                "tar",
                "Char",
            ),
            (
                "data-fifo",
                tar_of(&[("p", tar::EntryType::Fifo, b"", "")]),
                "tar",
                "Fifo",
            ),
            (
                "data-file",
                tar_of(&[("big", tar::EntryType::Regular, &big, "")]),
                "tar",
                "a file over",
            ),
            ("data-many", tar_of(&many), "tar", "entries"),
            ("data-none", b"x".to_vec(), "none", "an archive"),
        ] {
            let err = unpack_data_bytes(&bytes, kind, label).unwrap_err();
            assert!(err.contains(why), "{label}: {err}");
        }
    }

    #[test]
    fn a_data_pack_path_is_at_most_32_names() {
        let path = |names: usize| format!("{}f", "d/".repeat(names - 1));
        let (fits, deep) = (path(PACK_DEPTH_MAX), path(PACK_DEPTH_MAX + 1));
        let folder = format!("{}/", "d/".repeat(PACK_DEPTH_MAX).trim_end_matches('/'));
        let deep_folder = format!("{folder}d/");
        // A file and a folder at the limit unpack; one name more is refused,
        // in a tar and in a zip, and leaves nothing.
        let tar = tar_of(&[
            (fits.as_str(), tar::EntryType::Regular, b"x", ""),
            (folder.as_str(), tar::EntryType::Directory, b"", ""),
        ]);
        let out = unpack_data_bytes(&tar, "tar", "depth-tar").unwrap();
        assert_eq!(std::fs::read(out.join(&fits)).unwrap(), b"x");
        let zip = zip_of(&[(fits.as_str(), b"x", 0o644)]);
        let out = unpack_data_bytes(&zip, "zip", "depth-zip").unwrap();
        assert_eq!(std::fs::read(out.join(&fits)).unwrap(), b"x");
        for (label, kind, bytes) in [
            (
                "deep-tar",
                "tar",
                tar_of(&[(deep.as_str(), tar::EntryType::Regular, b"x", "")]),
            ),
            (
                "deep-tar-folder",
                "tar",
                tar_of(&[(deep_folder.as_str(), tar::EntryType::Directory, b"", "")]),
            ),
            ("deep-zip", "zip", zip_of(&[(deep.as_str(), b"x", 0o644)])),
        ] {
            let err = unpack_data_bytes(&bytes, kind, label).unwrap_err();
            assert!(
                err.contains("a path of more than 32 names"),
                "{label}: {err}"
            );
        }
        // A program tool's archive is not limited.
        let tar = tar_of(&[(deep.as_str(), tar::EntryType::Regular, b"x", "")]);
        let (out, _) = unpack_bytes(&tar, "deep-program").unwrap();
        assert!(out.join(&deep).exists());
    }

    #[test]
    fn an_unpack_never_takes_the_last_free_gigabyte() {
        assert_eq!(unpack_limit(None), UNPACKED_MAX);
        assert_eq!(unpack_limit(Some(100 << 30)), UNPACKED_MAX);
        assert_eq!(unpack_limit(Some(FREE_AFTER_MIN + (300 << 20))), 300 << 20);
        assert_eq!(unpack_limit(Some(FREE_AFTER_MIN / 2)), 0);
    }

    /// Windows: the hostile cases that need no link on disk are refused as
    /// on Unix; a link entry is checked (an outward one refuses the
    /// archive) but never made; and a junction where a folder must be is
    /// never walked through.
    #[cfg(windows)]
    #[test]
    fn windows_unpacks_confined_and_never_makes_links() {
        let bytes = tar_of(&[
            ("tool/", tar::EntryType::Directory, b"", ""),
            ("tool/bin/", tar::EntryType::Directory, b"", ""),
            (
                "tool/bin/run.cmd",
                tar::EntryType::Regular,
                b"@echo hi\r\n",
                "",
            ),
            ("tool/run-link", tar::EntryType::Symlink, b"", "bin/run.cmd"),
        ]);
        let (dest, _) = unpack_bytes(&bytes, "win-good").unwrap();
        assert!(dest.join("tool/bin/run.cmd").is_file());
        assert!(std::fs::symlink_metadata(dest.join("tool/run-link")).is_err());
        for (label, bytes, why) in [
            (
                "dotdot",
                tar_of(&[("../evil", tar::EntryType::Regular, b"x", "")]),
                "`..`",
            ),
            (
                "absolute",
                tar_of(&[("/tmp/evil", tar::EntryType::Regular, b"x", "")]),
                "absolute",
            ),
            (
                "drive",
                tar_of(&[("C:/evil", tar::EntryType::Regular, b"x", "")]),
                "not a relative path",
            ),
            (
                "backslash-dotdot",
                tar_of(&[("a\\..\\..\\evil", tar::EntryType::Regular, b"x", "")]),
                "`..`",
            ),
            (
                "hardlink",
                tar_of(&[("a", tar::EntryType::Link, b"", "C:/Windows")]),
                "hard link",
            ),
            (
                "link-out",
                tar_of(&[("a", tar::EntryType::Symlink, b"", "../../etc")]),
                "leaves the folder",
            ),
            (
                "link-abs",
                tar_of(&[("a", tar::EntryType::Symlink, b"", "/etc")]),
                "leaves the folder",
            ),
            (
                "fifo",
                tar_of(&[("p", tar::EntryType::Fifo, b"", "")]),
                "Fifo",
            ),
            (
                "stream",
                tar_of(&[("bin:x", tar::EntryType::Regular, b"x", "")]),
                "can't hold",
            ),
            (
                "trailing-dot",
                tar_of(&[("bin./x", tar::EntryType::Regular, b"x", "")]),
                "can't hold",
            ),
            // Each link is inside read alone; the chain leaves, as Unix
            // finds by following the links it made.
            (
                "link-chain",
                tar_of(&[
                    ("d/", tar::EntryType::Directory, b"", ""),
                    ("d/e", tar::EntryType::Symlink, b"", ".."),
                    ("f", tar::EntryType::Symlink, b"", "d/e/../.."),
                ]),
                "through another link",
            ),
            (
                "link-twice",
                tar_of(&[
                    ("a", tar::EntryType::Symlink, b"", "b"),
                    ("a", tar::EntryType::Symlink, b"", "c"),
                ]),
                "already in the archive",
            ),
        ] {
            let err = unpack_bytes(&bytes, label).unwrap_err();
            assert!(err.contains(why), "{label}: {err}");
        }
        // A web bundle refuses a link anywhere, as on Unix.
        let bundle = tar_of(&[
            ("index.html", tar::EntryType::Regular, b"<p>", ""),
            ("alias.html", tar::EntryType::Symlink, b"", "index.html"),
        ]);
        let web = temp("win-web").join("bundle");
        let err = unpack_tar_bytes(&bundle, &web, 1 << 20, 10).unwrap_err();
        assert!(err.contains("a web bundle holds files"), "{err}");
        assert!(!web.exists());
        let zip = zip_of(&[
            ("bin/tool.cmd", b"@echo hi", 0o100755),
            ("bin/alias", b"tool.cmd", 0o120777),
        ]);
        let out = unpack_zip_bytes(&zip, "win-zip", 100).unwrap();
        assert!(out.join("bin/tool.cmd").is_file());
        assert!(std::fs::symlink_metadata(out.join("bin/alias")).is_err());

        // A junction planted where a folder must be.
        let root = temp("win-junction");
        let outside = temp("win-junction-outside");
        junction::create(&outside, root.join("j")).unwrap();
        let root_fd = crate::download::open_dir_path(&root).unwrap();
        let err = dir_beneath(&root_fd, Path::new("j/sub")).unwrap_err();
        assert!(err.contains("a link where a folder must be"), "{err}");
        let mut body: &[u8] = b"x";
        let mut budget = Budget::new(1 << 20, 10);
        assert!(write_entry(&root_fd, Path::new("j/f"), 0o644, &mut body, &mut budget).is_err());
        assert!(write_entry(&root_fd, Path::new("j"), 0o644, &mut body, &mut budget).is_err());
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
    }

    #[cfg(windows)]
    #[test]
    fn windows_current_is_a_file_naming_the_version() {
        let dir = temp("win-current");
        for v in ["1.0.0", "2.0.0"] {
            std::fs::create_dir_all(dir.join(v)).unwrap();
            let record = Record {
                version: v.into(),
                platform: "windows-x86_64".into(),
                sha256: String::new(),
                bytes: 1,
                bin: Some("bin".into()),
                installed_ms: 0,
            };
            std::fs::write(
                dir.join(v).join(RECORD),
                serde_json::to_vec(&record).unwrap(),
            )
            .unwrap();
            activate(&dir, v).unwrap();
            let (version_dir, rec) = current(&dir).unwrap();
            assert_eq!(version_dir, dir.join(v));
            assert_eq!(rec.version, v);
        }
        assert!(std::fs::metadata(dir.join("current")).unwrap().is_file());
        // A path, even to a real version folder with its record, is no name.
        let absolute = dir.join("2.0.0").display().to_string();
        let drive_relative = absolute.replacen(":\\", ":", 1);
        for escape in [
            "..\\elsewhere",
            "C:elsewhere",
            &drive_relative,
            &absolute,
            "\\\\host\\share",
            "current",
        ] {
            std::fs::write(dir.join("current"), escape).unwrap();
            assert!(current(&dir).is_none(), "{escape}");
        }
        assert!(free_bytes(&dir).is_some_and(|b| b > 0));
        // `HOME` (Git Bash often sets it, as `/c/Users/me`) is not the home.
        let var = |name: &str| (name == "HOME").then(|| "/c/Users/me".to_string());
        assert_eq!(
            expand_dir("~/tools", Some(Path::new(r"C:\Users\me")), var).unwrap(),
            PathBuf::from(r"C:\Users\me/tools")
        );
        assert_eq!(
            expand_dir(r"~\tools", Some(Path::new(r"C:\Users\me")), var).unwrap(),
            PathBuf::from(r"C:\Users\me\tools")
        );
    }

    #[test]
    fn links_are_read_lexically() {
        assert!(link_stays_inside(Path::new("a/b/link"), "../c"));
        assert!(link_stays_inside(Path::new("a/link"), "../c"));
        assert!(!link_stays_inside(Path::new("link"), "../c"));
        assert!(!link_stays_inside(Path::new("a/link"), "../../c"));
        assert!(!link_stays_inside(Path::new("a/link"), "/c"));
    }
}
