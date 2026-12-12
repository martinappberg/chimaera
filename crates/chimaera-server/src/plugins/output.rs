//! Output folders: where a plugin keeps what it makes (a built PDF, a log,
//! a snapshot to diff against), one per (plugin, workspace), outside the
//! repository. Design: docs/design/plugin-platform-plan.md §7.
//!
//! - `<cache dir>/plugins/<id>/<workspace>/` (`chimaera_core::cache_dir`:
//!   `$XDG_CACHE_HOME/chimaera`, survives restarts, never night-scrubbed).
//! - The plugin addresses it as `output:<path>`: every path is relative,
//!   walked from the folder's own descriptor with `O_NOFOLLOW` on each
//!   component (a program the plugin runs could leave a link there; on
//!   Windows a cap-std walk that refuses junctions and symlinks alike), so
//!   nothing it names leaves the folder.
//! - Reads start at an offset and stop at 8 MiB a call (a large log
//!   streams); the plugin's own writes are ≤ 8 MiB a file, written to a
//!   temporary name and renamed into place.
//! - A quota per plugin across its workspaces (1 GiB): past it, the least
//!   recently changed top-level entries go. Usage is measured by a bounded
//!   walk, at most once a minute per plugin unless a Clear reset it; in
//!   between, every write the plugin makes itself (a file, a large
//!   surface) is charged against that figure before it lands (`charge`),
//!   and one that would pass the quota measures again, evicts to make room,
//!   or is refused.
//! - The UI reads output files through the ordinary file routes by their
//!   absolute path (`GET …/plugins/{pid}/output` answers the folder), so the
//!   PDF viewer, the log view and `/raw` tickets work unchanged.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use axum::extract::{Path as AxPath, State};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

use crate::confined::{self, Beneath, Create, Dir, Kind};
use crate::AppState;

/// A read's ceiling, whatever `cap` the plugin asks for.
pub(crate) const READ_MAX: usize = 8 << 20;
/// A file the plugin writes itself.
pub(crate) const WRITE_MAX: usize = 8 << 20;
const LIST_MAX: usize = 4096;
/// A plugin's output folders together.
pub(crate) const QUOTA: u64 = 1 << 30;
/// The walk that measures usage stops here (entries).
const WALK_MAX: usize = 200_000;
const USAGE_TTL: Duration = Duration::from_secs(60);

/// Measured usage per plugin: bytes, and when.
#[derive(Default)]
pub(crate) struct Usage {
    by_plugin: HashMap<String, (u64, Instant)>,
}

/// The root every plugin's output folders live under.
pub(crate) fn root_for(data_dir: &Path) -> PathBuf {
    #[cfg(test)]
    return data_dir.join("cache").join("plugins");
    #[cfg(not(test))]
    {
        let _ = data_dir;
        chimaera_core::cache_dir().join("plugins")
    }
}

/// `(plugin, workspace)`'s folder (not created).
pub(crate) fn folder(root: &Path, plugin: &str, ws: &str) -> PathBuf {
    root.join(plugin).join(crate::timeline::sanitize(ws))
}

/// `output:<path>` or a bare path, as a relative path of plain components.
pub(crate) fn relative(path: &str) -> Result<PathBuf, String> {
    let path = path.strip_prefix("output:").unwrap_or(path);
    let mut out = PathBuf::new();
    for part in Path::new(path).components() {
        match part {
            Component::Normal(name) => out.push(name),
            Component::CurDir => {}
            _ => {
                return Err(format!(
                    "output:{path}: paths stay inside the output folder (no `..`, not absolute)"
                ))
            }
        }
    }
    Ok(out)
}

fn io(rel: &Path, err: impl std::fmt::Display) -> String {
    format!("output:{}: {err}", rel.display())
}

/// The folder itself, created (0700) if missing.
fn open_root(dir: &Path) -> Result<Dir, String> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
        .create(dir)
        .map_err(|e| format!("the output folder: {e}"))?;
    confined::open_dir_path(dir)
        .map(Dir::from_file)
        .map_err(|e| format!("the output folder: {e}"))
}

/// Bytes of `rel` from `offset`, at most `cap` (blocking).
pub(crate) fn read(dir: &Path, rel: &Path, offset: u64, cap: usize) -> Result<Vec<u8>, String> {
    let root = open_root(dir)?;
    let mut file = root
        .open_beneath(rel, Beneath::Any)
        .map_err(|e| io(rel, e))?;
    let meta = file.metadata().map_err(|e| io(rel, e))?;
    if !meta.is_file() {
        return Err(io(rel, "not a regular file"));
    }
    let cap = cap.min(READ_MAX);
    file.seek(SeekFrom::Start(offset)).map_err(|e| io(rel, e))?;
    let mut bytes = Vec::with_capacity(cap.min(meta.len().saturating_sub(offset) as usize));
    file.take(cap as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| io(rel, e))?;
    Ok(bytes)
}

/// A folder's entries, at most `cap`, sorted (blocking).
pub(crate) fn list(
    dir: &Path,
    rel: &Path,
    cap: usize,
) -> Result<Vec<super::runtime::wit::Entry>, String> {
    let root = open_root(dir)?;
    let folder = root.open_dir_beneath(rel).map_err(|e| io(rel, e))?;
    let mut out = Vec::new();
    for name in folder.entries().map_err(|e| io(rel, e))? {
        if out.len() >= cap.min(LIST_MAX) {
            break;
        }
        let name = name.map_err(|e| io(rel, e))?;
        // The link's own kind, never its target's.
        let kind = folder.stat(&name).ok().map(|st| st.kind);
        out.push(super::runtime::wit::Entry {
            name: name.to_string_lossy().into_owned(),
            is_dir: kind == Some(Kind::Dir),
            is_symlink: kind == Some(Kind::Link),
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// Keep the `keep` newest entries of folder `rel` (by modification time)
/// and remove the rest, never following a link (blocking). A folder that
/// isn't there yet is fine.
pub(crate) fn prune_oldest(dir: &Path, rel: &Path, keep: usize) -> Result<(), String> {
    let root = open_root(dir)?;
    let folder = match root.open_dir_beneath(rel) {
        Ok(folder) => folder,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(io(rel, e)),
    };
    let mut entries = Vec::new();
    for name in folder.entries().map_err(|e| io(rel, e))? {
        if entries.len() >= LIST_MAX {
            break;
        }
        let name = name.map_err(|e| io(rel, e))?;
        // A link's own time, never its target's.
        if let Some(mtime) = folder.stat(&name).ok().and_then(|st| st.modified) {
            entries.push((mtime, name));
        }
    }
    if entries.len() <= keep {
        return Ok(());
    }
    entries.sort_by_key(|(mtime, _)| std::cmp::Reverse(*mtime));
    let mut left = WALK_MAX;
    // One that can't go (a log a `keep` job's leftover still holds open: on
    // NFS as `.nfs*`, on Windows by its handle) doesn't stop the rest; the
    // next prune tries again.
    let mut first = None;
    for (_, name) in entries.into_iter().skip(keep) {
        if let Err(e) = remove_entry(&folder, &name, &mut left) {
            first.get_or_insert_with(|| io(rel, e));
        }
    }
    first.map_or(Ok(()), Err)
}

/// The parent folder of `rel` beneath `root`, made on the way (never
/// through a link, private: the output folder's), and `rel`'s last
/// component.
fn parent_of(root: &Dir, rel: &Path) -> Result<(Dir, OsString), String> {
    parent_made(root, rel, 0o700)
}

/// `parent_of`, making missing folders with `mode` (Unix; the umask
/// applies).
fn parent_made(root: &Dir, rel: &Path, mode: u32) -> Result<(Dir, OsString), String> {
    let mut parts: Vec<&OsStr> = rel
        .components()
        .map(|c| match c {
            Component::Normal(n) => Ok(n),
            _ => Err(io(rel, "not a plain relative path")),
        })
        .collect::<Result<_, _>>()?;
    let name = parts
        .pop()
        .ok_or_else(|| io(rel, "names the folder itself"))?
        .to_os_string();
    let mut dir = root.try_clone().map_err(|e| io(rel, e))?;
    for part in parts {
        made(dir.create_dir(part, mode)).map_err(|e| io(rel, e))?;
        dir = dir.open_dir(part).map_err(|e| io(rel, e))?;
    }
    Ok((dir, name))
}

/// A folder made, or one already there.
fn made(result: std::io::Result<()>) -> std::io::Result<()> {
    match result {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        other => other,
    }
}

/// Make folder `rel` (and those on its path) beneath the output folder,
/// never through a link (blocking).
pub(crate) fn make_dir(dir: &Path, rel: &Path) -> Result<(), String> {
    let root = open_root(dir)?;
    if rel.as_os_str().is_empty() {
        return Ok(());
    }
    let (parent, name) = parent_of(&root, rel)?;
    made(parent.create_dir(&name, 0o700)).map_err(|e| io(rel, e))?;
    // It must be a folder, not a link someone left there.
    parent.open_dir(&name).map(drop).map_err(|e| io(rel, e))
}

/// Create (or truncate) file `rel` for writing, never through a link
/// (blocking): a job's log.
pub(crate) fn create_file(dir: &Path, rel: &Path) -> Result<File, String> {
    let root = open_root(dir)?;
    let (parent, name) = parent_of(&root, rel)?;
    parent
        .create_file(&name, Create::Truncate, 0o600)
        .map_err(|e| io(rel, e))
}

/// A file of `len` bytes is one the plugin may write itself.
pub(crate) fn fits(rel: &Path, len: usize) -> Result<(), String> {
    if len > WRITE_MAX {
        return Err(io(
            rel,
            format!(
                "a file the plugin writes is at most {} MiB",
                WRITE_MAX >> 20
            ),
        ));
    }
    Ok(())
}

/// Write `bytes` to `rel` (a temporary name, then a rename: a reader never
/// sees half a file) (blocking).
pub(crate) fn write(dir: &Path, rel: &Path, bytes: &[u8]) -> Result<(), String> {
    fits(rel, bytes.len())?;
    let root = open_root(dir)?;
    let (parent, name) = parent_of(&root, rel)?;
    write_renamed(
        &parent,
        &name,
        0o600,
        &mut &bytes[..],
        &|e: &dyn std::fmt::Display| io(rel, e),
    )
    .map(drop)
}

/// Write `from` beside `name` under a new temporary name (`mode` on Unix)
/// and rename it into place, removing the temporary on any failure;
/// `shown` names the target in errors. Its bytes.
fn write_renamed(
    parent: &Dir,
    name: &OsStr,
    mode: u32,
    from: &mut dyn Read,
    shown: &dyn Fn(&dyn std::fmt::Display) -> String,
) -> Result<u64, String> {
    let tmp = format!(
        ".{}.{}.tmp",
        name.to_string_lossy(),
        &chimaera_core::generate_token()[..8]
    );
    let mut file = parent
        .create_file(&tmp, Create::New, mode)
        .map_err(|e| shown(&e))?;
    let written = std::io::copy(from, &mut file).and_then(|n| {
        file.flush()?;
        Ok(n)
    });
    drop(file);
    let n = match written {
        Ok(n) => n,
        Err(err) => {
            let _ = parent.remove_file(&tmp);
            return Err(shown(&err));
        }
    };
    // A folder where the file goes is refused by the rename (EISDIR); a
    // link there is replaced (or on Windows refused), never written through.
    parent.rename(&tmp, parent, name).map_err(|e| {
        let _ = parent.remove_file(&tmp);
        shown(&e)
    })?;
    Ok(n)
}

/// Copy output file `rel` to `dst_rel` beneath the workspace root `dst`
/// (**Save to workspace**, the user's click): never through a link on
/// either side, never over an existing file unless `replace`; its bytes.
pub(crate) fn copy_out(
    dir: &Path,
    rel: &Path,
    dst: &Path,
    dst_rel: &Path,
    replace: bool,
) -> Result<u64, String> {
    let root = open_root(dir)?;
    let mut src = root
        .open_beneath(rel, Beneath::Any)
        .map_err(|e| io(rel, e))?;
    if !src.metadata().map_err(|e| io(rel, e))?.is_file() {
        return Err(io(rel, "not a regular file"));
    }
    let dst_root = confined::open_dir_path(dst)
        .map(Dir::from_file)
        .map_err(|e| format!("the workspace root: {e}"))?;
    // Folders made in the workspace are ordinary ones (collaborators on a
    // shared project read them), not the output folder's private ones.
    let (parent, name) = parent_made(&dst_root, dst_rel, 0o755)?;
    let shown = |e: &dyn std::fmt::Display| format!("{}: {e}", dst_rel.display());
    match parent.stat(&name) {
        Ok(st) if st.kind != Kind::File => {
            return Err(shown(&"something other than a file is there"))
        }
        Ok(_) if !replace => return Err(format!("{} already exists", dst_rel.display())),
        _ => {}
    }
    write_renamed(&parent, &name, 0o644, &mut (&mut src).take(QUOTA), &shown)
}

/// Whether any component of `rel` is hidden (starts with a dot).
fn hidden(rel: &Path) -> bool {
    rel.components()
        .any(|c| c.as_os_str().as_encoded_bytes().first() == Some(&b'.'))
}

/// Remove `rel`, a file or a whole folder, never following a link
/// (blocking). The folder itself: `rel` empty.
pub(crate) fn remove(dir: &Path, rel: &Path) -> Result<(), String> {
    if !dir.exists() {
        return Ok(());
    }
    let root = open_root(dir)?;
    if rel.as_os_str().is_empty() {
        let mut left = WALK_MAX;
        return empty_folder(&root, &mut left).map_err(|e| io(rel, e));
    }
    let (parent, name) = parent_of(&root, rel)?;
    remove_entry(&parent, &name, &mut WALK_MAX.clone()).map_err(|e| io(rel, e))
}

/// Remove `name` from `parent`: a folder emptied by its own handle first,
/// a link (on Windows a junction too) itself, never what it points at.
/// Each name taken counts against `left`.
fn remove_entry(parent: &Dir, name: &OsStr, left: &mut usize) -> std::io::Result<()> {
    let st = match parent.stat(name) {
        Ok(st) => st,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    match st.kind {
        Kind::Link => parent.remove_link(name),
        Kind::Dir => {
            let dir = parent.open_dir(name)?;
            empty_folder(&dir, left)?;
            // Windows won't remove a folder a handle still holds.
            drop(dir);
            parent.remove_dir(name)
        }
        Kind::File | Kind::Other => parent.remove_file(name),
    }
}

fn empty_folder(dir: &Dir, left: &mut usize) -> std::io::Result<()> {
    let names: Vec<OsString> = dir.entries()?.filter_map(Result::ok).collect();
    for name in names {
        if *left == 0 {
            return Err(std::io::Error::other("too many entries to remove"));
        }
        *left -= 1;
        remove_entry(dir, &name, left)?;
    }
    Ok(())
}

/// Bytes under `dir`, walking at most `WALK_MAX` entries, never through a
/// link (blocking); also each top-level entry of each workspace folder, for
/// eviction: (path, bytes, newest mtime).
fn measure(dir: &Path) -> (u64, Vec<(PathBuf, u64, SystemTime)>) {
    let mut total = 0;
    let mut tops = Vec::new();
    let mut left = WALK_MAX;
    let Ok(workspaces) = std::fs::read_dir(dir) else {
        return (0, tops);
    };
    for ws in workspaces.flatten() {
        let Ok(entries) = std::fs::read_dir(ws.path()) else {
            continue;
        };
        for entry in entries.flatten() {
            let (bytes, newest) = walk(&entry.path(), &mut left);
            total += bytes;
            tops.push((entry.path(), bytes, newest));
        }
    }
    (total, tops)
}

fn walk(path: &Path, left: &mut usize) -> (u64, SystemTime) {
    if *left == 0 {
        return (0, SystemTime::UNIX_EPOCH);
    }
    *left -= 1;
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return (0, SystemTime::UNIX_EPOCH);
    };
    let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    if !meta.is_dir() {
        return (meta.len(), mtime);
    }
    let mut bytes = 0;
    let mut newest = mtime;
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            let (b, m) = walk(&entry.path(), left);
            bytes += b;
            newest = newest.max(m);
        }
    }
    (bytes, newest)
}

impl Usage {
    /// `plugin`'s usage, measured again when older than `USAGE_TTL`; past
    /// `quota`, its oldest top-level entries are removed until it fits
    /// (blocking).
    pub(crate) fn enforce(root: &Path, plugin: &str, quota: u64) -> u64 {
        let dir = root.join(plugin);
        let (mut total, mut tops) = measure(&dir);
        if total > quota {
            tops.sort_by_key(|(_, _, newest)| *newest);
            for (path, bytes, _) in tops {
                if total <= quota {
                    break;
                }
                // Beneath the plugin's folder, never through a link, and a
                // link (a Windows junction too) removed as itself.
                let removed = path
                    .strip_prefix(&dir)
                    .map_err(|e| e.to_string())
                    .and_then(|rel| remove(&dir, rel));
                match removed {
                    Ok(()) => {
                        total = total.saturating_sub(bytes);
                        tracing::info!(%plugin, path = %path.display(), "plugin output evicted (over its quota)");
                    }
                    Err(err) => tracing::warn!(%plugin, %err, "plugin output eviction failed"),
                }
            }
        }
        total
    }

    /// The last measured usage if fresh.
    fn fresh(&self, plugin: &str) -> Option<u64> {
        self.by_plugin
            .get(plugin)
            .filter(|(_, at)| at.elapsed() < USAGE_TTL)
            .map(|(b, _)| *b)
    }

    /// Count `n` bytes about to be written against the fresh figure: true
    /// when they fit under `quota` (and are now counted). A missing or stale
    /// figure, or one they would push past `quota`, is false: the caller
    /// measures again.
    fn charge(&mut self, plugin: &str, n: u64, quota: u64) -> bool {
        match self.by_plugin.get_mut(plugin) {
            Some((bytes, at)) if at.elapsed() < USAGE_TTL && bytes.saturating_add(n) <= quota => {
                *bytes += n;
                true
            }
            _ => false,
        }
    }

    fn record(&mut self, plugin: &str, bytes: u64) {
        self.by_plugin
            .insert(plugin.to_string(), (bytes, Instant::now()));
    }

    fn forget(&mut self, plugin: &str) {
        self.by_plugin.remove(plugin);
    }
}

/// Measure (and enforce the quota on) `plugin`'s output unless measured
/// within the last minute; its bytes.
pub(crate) async fn usage(state: &AppState, plugin: &str, force: bool) -> u64 {
    if !force {
        if let Some(bytes) = crate::lock(&state.plugin_platform.usage).fresh(plugin) {
            return bytes;
        }
    }
    let root = state.plugin_platform.output_root.clone();
    let id = plugin.to_string();
    let bytes = tokio::task::spawn_blocking(move || Usage::enforce(&root, &id, QUOTA))
        .await
        .unwrap_or(0);
    crate::lock(&state.plugin_platform.usage).record(plugin, bytes);
    bytes
}

/// Charge `n` bytes `plugin` is about to write against its quota: within
/// the fresh figure they just count; otherwise it is measured again, its
/// oldest entries evicted to leave room for them, and refused when even
/// that leaves no room. Without this a plugin could write 8 MiB a call for
/// a whole minute between measures.
pub(crate) async fn charge(state: &AppState, plugin: &str, n: u64) -> Result<(), String> {
    charge_within(state, plugin, n, QUOTA).await
}

pub(crate) async fn charge_within(
    state: &AppState,
    plugin: &str,
    n: u64,
    quota: u64,
) -> Result<(), String> {
    if crate::lock(&state.plugin_platform.usage).charge(plugin, n, quota) {
        return Ok(());
    }
    // Never evict everything for a write that could not fit anyway.
    if n > quota {
        return Err(format!(
            "{n} bytes is more than this plugin's output quota ({} MiB)",
            quota >> 20
        ));
    }
    let root = state.plugin_platform.output_root.clone();
    let id = plugin.to_string();
    let room = quota.saturating_sub(n);
    let measured = tokio::task::spawn_blocking(move || Usage::enforce(&root, &id, room))
        .await
        .map_err(|e| format!("measuring the output folder failed: {e}"))?;
    let mut usage = crate::lock(&state.plugin_platform.usage);
    usage.record(plugin, measured);
    if usage.charge(plugin, n, quota) {
        Ok(())
    } else {
        Err(format!(
            "this plugin's output folders are full ({} of {} MiB)",
            measured >> 20,
            quota >> 20
        ))
    }
}

/// A removed plugin: every output folder it had (blocking).
pub(crate) fn forget_plugin(state: &AppState, plugin: &str) {
    crate::lock(&state.plugin_platform.usage).forget(plugin);
    let dir = state.plugin_platform.output_root.join(plugin);
    if dir.exists() && !dir.is_symlink() {
        if let Err(err) = std::fs::remove_dir_all(&dir) {
            tracing::warn!(%plugin, %err, "plugin output not removed");
        }
    }
}

/// A deleted workspace: every plugin's output folder for it (blocking).
pub(crate) fn forget_workspace(root: &Path, ws: &str) {
    let Ok(plugins) = std::fs::read_dir(root) else {
        return;
    };
    let name = crate::timeline::sanitize(ws);
    for plugin in plugins.flatten() {
        let dir = plugin.path().join(&name);
        if dir.exists() && !dir.is_symlink() {
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

/// `GET /plugins/{pid}/output`: the plugin's use of its output folders
/// (Settings → Plugins shows it beside **Clear**).
pub(crate) async fn usage_route(
    State(state): State<Arc<AppState>>,
    AxPath(pid): AxPath<String>,
) -> Response {
    if super::manifest(&state, &pid).is_none() {
        return super::not_found(&format!("plugin {pid}"));
    }
    let bytes = usage(&state, &pid, false).await;
    Json(json!({"bytes": bytes, "quota": QUOTA})).into_response()
}

/// `DELETE /plugins/{pid}/output`: Clear — every output folder it has.
pub(crate) async fn clear_route(
    State(state): State<Arc<AppState>>,
    AxPath(pid): AxPath<String>,
) -> Response {
    if !super::valid_id(&pid) {
        return super::not_found(&format!("plugin {pid}"));
    }
    let root = state.plugin_platform.output_root.join(&pid);
    let cleared = tokio::task::spawn_blocking(move || remove(&root, Path::new(""))).await;
    crate::lock(&state.plugin_platform.usage).forget(&pid);
    match cleared {
        Ok(Ok(())) => Json(json!({"bytes": 0, "quota": QUOTA})).into_response(),
        Ok(Err(err)) => super::bad_request(err),
        Err(err) => super::bad_request(format!("clearing failed: {err}")),
    }
}

/// `GET /workspaces/{id}/plugins/{pid}/output`: the folder's absolute
/// path, so the UI resolves `output:<path>` for its file views.
pub(crate) async fn folder_route(
    State(state): State<Arc<AppState>>,
    AxPath((ws, pid)): AxPath<(String, String)>,
) -> Response {
    if crate::lock(&state.workspaces).get(&ws).is_none() {
        return super::not_found(&format!("workspace {ws}"));
    }
    if super::manifest(&state, &pid).is_none() {
        return super::not_found(&format!("plugin {pid}"));
    }
    let dir = folder(&state.plugin_platform.output_root, &pid, &ws);
    let made = {
        let dir = dir.clone();
        tokio::task::spawn_blocking(move || open_root(&dir).map(drop)).await
    };
    if let Ok(Err(err)) = made {
        return super::bad_request(err);
    }
    Json(json!({"root": chimaera_core::paths::wire_path(&dir)})).into_response()
}

#[derive(serde::Deserialize)]
pub(crate) struct SaveBody {
    /// `output:<path>`.
    from: String,
    /// Workspace-relative.
    to: String,
    #[serde(default)]
    replace: bool,
}

/// `POST /workspaces/{id}/plugins/{pid}/output/save {from, to, replace?}`:
/// **Save to workspace** — the user's click copies an output file into the
/// workspace (a plugin can't write there itself).
pub(crate) async fn save_route(
    State(state): State<Arc<AppState>>,
    AxPath((ws, pid)): AxPath<(String, String)>,
    Json(body): Json<SaveBody>,
) -> Response {
    let Some(root) = crate::lock(&state.workspaces).get(&ws).map(|w| w.root) else {
        return super::not_found(&format!("workspace {ws}"));
    };
    if super::manifest(&state, &pid).is_none() {
        return super::not_found(&format!("plugin {pid}"));
    }
    let (rel, dst_rel) = match (relative(&body.from), super::hostfns_relative(&body.to)) {
        (Ok(a), Ok(b)) if !b.as_os_str().is_empty() => (a, b),
        (Err(e), _) | (_, Err(e)) => return super::bad_request(e),
        _ => return super::bad_request("name the file to save to"),
    };
    // The plugin names where its button saves: never a hidden path, where a
    // file does more than sit there (`.envrc`, `.git/hooks`, `.github/`).
    if hidden(&dst_rel) {
        return super::bad_request(format!(
            "{}: a plugin saves only to visible paths in the workspace",
            body.to
        ));
    }
    let dir = folder(&state.plugin_platform.output_root, &pid, &ws);
    let target = root.join(&dst_rel);
    let copied = {
        let root = root.clone();
        let dst_rel = dst_rel.clone();
        tokio::task::spawn_blocking(move || copy_out(&dir, &rel, &root, &dst_rel, body.replace))
            .await
    };
    match copied {
        Ok(Ok(bytes)) => {
            let target = chimaera_core::paths::wire_path(&target);
            crate::git::mark_path_dirty(&state, &target).await;
            Json(json!({"path": target, "bytes": bytes})).into_response()
        }
        Ok(Err(err)) => super::bad_request(err),
        Err(err) => super::bad_request(format!("saving failed: {err}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(label: &str) -> PathBuf {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-output-test-{}-{label}-{}",
            std::process::id(),
            &chimaera_core::generate_token()[..8]
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    #[test]
    fn pruning_keeps_the_newest_and_never_follows_a_link() {
        let dir = temp("prune");
        let outside = temp("prune-outside");
        std::fs::write(outside.join("keep.txt"), b"x").unwrap();
        let jobs = dir.join(".jobs");
        std::fs::create_dir_all(&jobs).unwrap();
        // The oldest of all: a link out, which goes as a link.
        std::os::unix::fs::symlink(&outside, jobs.join("j-link")).unwrap();
        let now = SystemTime::now();
        for (i, name) in ["j-a", "j-b", "j-c"].iter().enumerate() {
            let f = jobs.join(name);
            std::fs::create_dir(&f).unwrap();
            std::fs::write(f.join("stdout.log"), b"log").unwrap();
            File::open(&f)
                .unwrap()
                .set_modified(now + Duration::from_secs(10 + i as u64 * 10))
                .unwrap();
        }
        prune_oldest(&dir, Path::new(".jobs"), 2).unwrap();
        let mut left: Vec<String> = std::fs::read_dir(&jobs)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, ["j-b", "j-c"]);
        assert!(outside.join("keep.txt").exists());
        // Nothing there yet is fine.
        prune_oldest(&dir, Path::new("none"), 2).unwrap();
    }

    /// Windows: a log held open without delete sharing (what a `keep`
    /// job's leftover holds) refuses its removal; the rest still goes.
    #[cfg(windows)]
    #[test]
    fn one_entry_that_cant_go_doesnt_stop_the_rest_on_windows() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = temp("prune-stuck-win");
        let jobs = dir.join(".jobs");
        std::fs::create_dir_all(&jobs).unwrap();
        let now = SystemTime::now();
        for (i, name) in ["j-old", "j-stuck", "j-new"].iter().enumerate() {
            let f = jobs.join(name);
            std::fs::create_dir(&f).unwrap();
            std::fs::write(f.join("stdout.log"), b"log").unwrap();
            // FILE_WRITE_ATTRIBUTES, on the folder itself.
            std::fs::OpenOptions::new()
                .access_mode(0x100)
                .custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS)
                .open(&f)
                .unwrap()
                .set_modified(now + Duration::from_secs(10 + i as u64 * 10))
                .unwrap();
        }
        // Read and write sharing only: no delete.
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0x1 | 0x2)
            .open(jobs.join("j-stuck").join("stdout.log"))
            .unwrap();
        let refused = prune_oldest(&dir, Path::new(".jobs"), 1);
        drop(held);
        assert!(!jobs.join("j-old").exists(), "the rest still goes");
        assert!(jobs.join("j-new").exists());
        assert!(jobs.join("j-stuck").exists());
        assert!(refused.is_err());
    }

    // A folder made unremovable by its mode bits.
    #[cfg(unix)]
    #[test]
    fn one_entry_that_cant_go_doesnt_stop_the_rest() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp("prune-stuck");
        let jobs = dir.join(".jobs");
        std::fs::create_dir_all(&jobs).unwrap();
        let now = SystemTime::now();
        // Newest first: kept, then one whose log can't be removed (a held
        // `.nfs*` stands in as a folder that refuses), then an old one.
        for (i, name) in ["j-old", "j-stuck", "j-new"].iter().enumerate() {
            let f = jobs.join(name);
            std::fs::create_dir(&f).unwrap();
            std::fs::write(f.join("stdout.log"), b"log").unwrap();
            File::open(&f)
                .unwrap()
                .set_modified(now + Duration::from_secs(10 + i as u64 * 10))
                .unwrap();
        }
        let stuck = jobs.join("j-stuck");
        std::fs::set_permissions(&stuck, std::fs::Permissions::from_mode(0o500)).unwrap();
        let refused = prune_oldest(&dir, Path::new(".jobs"), 1);
        std::fs::set_permissions(&stuck, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(!jobs.join("j-old").exists(), "the rest still goes");
        assert!(jobs.join("j-new").exists());
        // As root nothing refuses; elsewhere the stuck one says so.
        if stuck.exists() {
            assert!(refused.is_err());
        }
    }

    #[test]
    fn a_save_goes_only_to_visible_paths() {
        assert!(hidden(Path::new(".envrc")));
        assert!(hidden(Path::new(".github/workflows/x.yml")));
        assert!(hidden(Path::new("docs/.git/hooks/pre-commit")));
        assert!(!hidden(Path::new("thesis/main.pdf")));
    }

    #[cfg(unix)]
    #[test]
    fn a_plugin_stays_in_its_folder() {
        let dir = temp("output");
        write(&dir, Path::new("a/b.txt"), b"hello").unwrap();
        assert_eq!(read(&dir, Path::new("a/b.txt"), 1, 3).unwrap(), b"ell");
        assert!(relative("../x").is_err());
        assert!(relative("/etc/passwd").is_err());
        assert_eq!(relative("output:a/b").unwrap(), PathBuf::from("a/b"));
        // A link someone left there is never followed.
        std::os::unix::fs::symlink("/etc", dir.join("out")).unwrap();
        assert!(read(&dir, Path::new("out/hostname"), 0, 10).is_err());
        assert!(write(&dir, Path::new("out/x"), b"x").is_err());
        // Writing over the link replaces the link, not what it points to.
        write(&dir, Path::new("out"), b"file now").unwrap();
        assert!(!dir.join("out").is_symlink());
        let listed = list(&dir, Path::new(""), 10).unwrap();
        assert_eq!(listed.len(), 2);
        remove(&dir, Path::new("a")).unwrap();
        assert!(!dir.join("a").exists());
        assert!(write(&dir, Path::new("big"), &vec![0; WRITE_MAX + 1]).is_err());
    }

    #[test]
    fn the_quota_evicts_the_oldest_first() {
        let root = temp("quota");
        let ws = folder(&root, "p", "w-1");
        write(&ws, Path::new("old/a"), &[0; 600]).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        write(&ws, Path::new("new"), &[0; 600]).unwrap();
        let old = std::fs::File::options()
            .write(true)
            .open(ws.join("old/a"))
            .unwrap();
        old.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1))
            .unwrap();
        drop(old);
        // A folder's own handle: Windows opens one only with backup
        // semantics, and needs write-attributes access to set its time.
        #[cfg(unix)]
        let folder_handle = std::fs::File::open(ws.join("old")).unwrap();
        #[cfg(windows)]
        let folder_handle = {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_BACKUP_SEMANTICS, FILE_WRITE_ATTRIBUTES,
            };
            std::fs::OpenOptions::new()
                .access_mode(FILE_WRITE_ATTRIBUTES)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(ws.join("old"))
                .unwrap()
        };
        folder_handle
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1))
            .unwrap();
        drop(folder_handle);
        assert_eq!(Usage::enforce(&root, "p", 1000), 600);
        assert!(!ws.join("old").exists());
        assert!(ws.join("new").exists());
    }

    /// Windows: a junction among the oldest entries is evicted as itself;
    /// what it points at stays.
    #[cfg(windows)]
    #[test]
    fn eviction_removes_a_junction_itself() {
        let root = temp("quota-junction");
        let outside = temp("quota-junction-outside");
        std::fs::write(outside.join("keep.txt"), b"keep").unwrap();
        let ws = folder(&root, "p", "w-1");
        write(&ws, Path::new("big"), &[0; 600]).unwrap();
        junction::create(&outside, ws.join("link")).unwrap();
        // The junction's own time, older than everything else.
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_WRITE_ATTRIBUTES,
            };
            std::fs::OpenOptions::new()
                .access_mode(FILE_WRITE_ATTRIBUTES)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(ws.join("link"))
                .unwrap()
                .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1))
                .unwrap();
        }
        // Over a quota of 100 bytes: the junction goes first, then `big`.
        assert_eq!(Usage::enforce(&root, "p", 100), 0);
        assert!(std::fs::symlink_metadata(ws.join("link")).is_err());
        assert!(!ws.join("big").exists());
        assert_eq!(std::fs::read(outside.join("keep.txt")).unwrap(), b"keep");
    }

    /// Windows: a junction someone left in the folder is never read,
    /// listed into, written or removed through, and pruning removes the
    /// junction itself, never what it points at.
    #[cfg(windows)]
    #[test]
    fn a_plugin_stays_in_its_folder_past_a_junction() {
        let dir = temp("output-win");
        let outside = temp("output-win-outside");
        std::fs::write(outside.join("secret.txt"), b"secret").unwrap();
        write(&dir, Path::new("a/b.txt"), b"hello").unwrap();
        assert_eq!(read(&dir, Path::new("a/b.txt"), 1, 3).unwrap(), b"ell");
        write(&dir, Path::new("a/b.txt"), b"again").unwrap();
        assert_eq!(read(&dir, Path::new("a/b.txt"), 0, 10).unwrap(), b"again");
        junction::create(&outside, dir.join("out")).unwrap();
        assert!(read(&dir, Path::new("out/secret.txt"), 0, 10).is_err());
        assert!(read(&dir, Path::new("out"), 0, 10).is_err());
        assert!(list(&dir, Path::new("out"), 10).is_err());
        assert!(write(&dir, Path::new("out/x"), b"x").is_err());
        assert!(create_file(&dir, Path::new("out/log")).is_err());
        assert!(create_file(&dir, Path::new("out")).is_err());
        assert!(make_dir(&dir, Path::new("out/sub")).is_err());
        assert!(make_dir(&dir, Path::new("out")).is_err());
        let listed = list(&dir, Path::new(""), 10).unwrap();
        let out = listed.iter().find(|e| e.name == "out").unwrap();
        assert!(out.is_symlink && !out.is_dir);
        // Save to workspace: never through a junction on the far side.
        let ws = temp("output-win-ws");
        junction::create(&outside, ws.join("docs")).unwrap();
        assert!(copy_out(
            &dir,
            Path::new("a/b.txt"),
            &ws,
            Path::new("docs/b.txt"),
            true
        )
        .is_err());
        assert_eq!(
            copy_out(
                &dir,
                Path::new("a/b.txt"),
                &ws,
                Path::new("saved/b.txt"),
                false
            )
            .unwrap(),
            5
        );
        assert!(copy_out(
            &dir,
            Path::new("a/b.txt"),
            &ws,
            Path::new("saved/b.txt"),
            false
        )
        .is_err());
        remove(&dir, Path::new("out")).unwrap();
        assert!(!dir.join("out").exists());
        junction::create(&outside, dir.join("jobs-link")).unwrap();
        prune_oldest(&dir, Path::new(""), 0).unwrap();
        remove(&dir, Path::new("")).unwrap();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        assert!(outside.join("secret.txt").exists());
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);
    }

    #[test]
    fn a_write_is_charged_against_the_fresh_figure_until_it_would_pass_the_quota() {
        let mut usage = Usage::default();
        // Nothing measured yet: the caller measures first.
        assert!(!usage.charge("p", 10, 1000));
        usage.record("p", 600);
        assert!(usage.charge("p", 300, 1000));
        assert_eq!(usage.fresh("p"), Some(900));
        // Past the quota: not counted, measured again.
        assert!(!usage.charge("p", 200, 1000));
        assert_eq!(usage.fresh("p"), Some(900));
        assert!(usage.charge("p", 100, 1000));
        // A stale figure is never trusted.
        usage
            .by_plugin
            .insert("q".into(), (0, Instant::now() - USAGE_TTL));
        assert!(!usage.charge("q", 1, 1000));
    }
}
