//! The `host` interface of `chimaera:plugin`: everything a plugin may ask
//! the daemon, each call bounded HERE so no plugin can forget a limit.
//! Design: docs/design/plugin-system-plan.md ("The host", the limits table).
//!
//! Every function serves the workspace the instance belongs to and the
//! context the runtime made for the call in flight (`CallScope`). The `cx`
//! a guest passes back is ignored: a plugin can't speak for another
//! workspace or session by rewriting it.
//!
//! - Files: workspace-relative paths only (`..` and absolute paths
//!   refused), walked from the workspace root with `O_NOFOLLOW` on every
//!   component, so no symlink anywhere in the path is followed; reads stop
//!   at `cap` (≤ 8 MiB), listings at `cap` entries (≤ 4,096). Off the
//!   reactor, behind `fs::FILESYSTEM_WORK`.
//! - State: 64 KiB per (plugin, workspace), in memory (`PluginStates`).
//! - Timeline: `note` entries only, from a session's call, ≤ `TEXT_MAX`,
//!   addressed within the workspace, under the per-session posts-per-minute
//!   window agent messages share (`comms::take_post_slot`). A plugin's note
//!   carries no `delivery`: it is shown on the Timeline, never delivered
//!   into an agent (only agent communication does that).
//! - `emit`: one JSON object ≤ 16 KiB per frame, a bounded ring, sent only
//!   to windows showing the plugin's workspace.
//! - `[access]` (`capabilities::Access`): files, the Timeline and sessions
//!   are refused to a build whose manifest doesn't allow them.
//! - `log`: ≤ 64 lines per call, each ≤ 2 KiB.
//! - Packages (0.5, `package.rs`): `package-read` (files read; ≤ 8 MiB a
//!   call, ≤ 4,096 parts listed, ≤ 64 named, 600 a minute, two at a time
//!   daemon-wide) and `package-write` (an `[access] writes` pattern;
//!   hash-checked against `expect`, confined to the workspace through
//!   directory descriptors, macro-free packages only, one at a time
//!   daemon-wide, 30 a minute and 1 GiB per 10 minutes, an activity entry
//!   each), both inside `HostState::host_work` so a large deck's hashing and
//!   splicing spends no guest budget (a read inside a view's `render` gets
//!   no grant and runs on the render's own budget; a write is refused
//!   there). `held` and `watch-hold` (files read or a covering `writes`
//!   pattern, no symlink in the path; `watch-hold` needs `hold-ended`
//!   declared and the file held now) answer through `holds.rs`.
//! - Data packs (0.6, `packs.rs`): `tool-read` reads a file of an installed
//!   pack of the manifest's own data tool (≤ 8 MiB a call, 600 a minute,
//!   confined to the pack's folder by `packs::read`), inside
//!   `HostState::host_work` like `package-read` (no grant inside `render`).
//! - Guest JSON is measured before it is parsed (`bounded_json`): a parsed
//!   `Value` costs many times its text, and a guest's string can be most of
//!   its 64 MiB memory.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde_json::{json, Value};

use super::capabilities::{FilesAccess, SessionsAccess, TimelineAccess};
use super::runtime::v6::chimaera::plugin::{host, platform};
use super::runtime::{v1, v2, v3, v4, v5, wit, CallKind, CallScope, HostState, EVENT_MAX};
use crate::timeline;

/// A read's ceiling, whatever `cap` the plugin asks for.
const READ_CEILING: usize = 8 << 20;
/// A listing's ceiling.
const LIST_CEILING: usize = 4096;
/// State per (plugin, workspace): keys plus values, in bytes.
const STATE_CAP: usize = 64 << 10;
pub(super) const LOGS_PER_CALL: usize = 64;
const LOG_LINE_MAX: usize = 2 * 1024;
/// Sessions answered per call (a workspace has far fewer).
const SESSIONS_MAX: usize = 256;
/// Kinds one `timeline-recent` may name.
const KINDS_MAX: usize = 16;
/// A Timeline entry's JSON: a note's text at its cap, every byte of it
/// `\u`-escaped at the worst, plus its `kind` and `to`.
const ENTRY_MAX: usize = 6 * timeline::TEXT_MAX + 1024;

/// `text` parsed as JSON only when it is at most `max` bytes: the length
/// decides before any allocation does (`{"a":[0,0,…]}` near a guest's
/// 64 MiB would parse to over a GiB of `Value`s).
pub(super) fn bounded_json(text: &str, max: usize) -> Result<Value, String> {
    if text.len() > max {
        return Err(format!(
            "over the {} KiB cap ({} bytes)",
            max.div_ceil(1024),
            text.len()
        ));
    }
    serde_json::from_str(text).map_err(|e| format!("not JSON ({e})"))
}

/// Small per-(plugin, workspace) state plugins keep in the daemon (read
/// cursors, caches). In memory; the keys a plugin kept with `state-keep`
/// are also written to disk (`pdata`) and read back on first use after a
/// restart.
#[derive(Default)]
pub(crate) struct PluginStates {
    by_key: HashMap<(String, String), BTreeMap<String, Stored>>,
    /// Pairs whose durable keys were read back (`load`).
    loaded: HashSet<(String, String)>,
}

#[derive(Clone)]
struct Stored {
    value: String,
    /// Written with `state-keep`: durable.
    kept: bool,
}

impl PluginStates {
    /// Whether `plugin` keeps anything in `ws`.
    pub(crate) fn holds(&self, plugin: &str, ws: &str) -> bool {
        self.by_key
            .get(&(plugin.to_string(), ws.to_string()))
            .is_some_and(|m| !m.is_empty())
    }

    pub(crate) fn get(&self, plugin: &str, ws: &str, key: &str) -> Option<String> {
        self.by_key
            .get(&(plugin.to_string(), ws.to_string()))?
            .get(key)
            .map(|s| s.value.clone())
    }

    /// Store `value` (JSON text) under `key`, durably when `kept`; None
    /// removes it. Refused past `STATE_CAP` for the pair (durable keys
    /// count), leaving the old value in place. Whether the durable keys
    /// changed (the caller then writes them).
    fn put(
        &mut self,
        plugin: &str,
        ws: &str,
        key: &str,
        value: Option<String>,
        kept: bool,
    ) -> Result<bool, String> {
        let pair = (plugin.to_string(), ws.to_string());
        let map = self.by_key.entry(pair.clone()).or_default();
        let was_kept = map.get(key).is_some_and(|s| s.kept);
        let Some(value) = value else {
            map.remove(key);
            if map.is_empty() {
                self.by_key.remove(&pair);
            }
            return Ok(was_kept);
        };
        let others: usize = map
            .iter()
            .filter(|(k, _)| k.as_str() != key)
            .map(|(k, v)| k.len() + v.value.len())
            .sum();
        let total = others + key.len() + value.len();
        if total > STATE_CAP {
            return Err(format!(
                "state is capped at {} KiB per plugin per workspace ({total} bytes asked)",
                STATE_CAP >> 10
            ));
        }
        map.insert(key.to_string(), Stored { value, kept });
        Ok(kept || was_kept)
    }

    /// The durable keys of `(plugin, ws)`.
    fn kept(&self, plugin: &str, ws: &str) -> BTreeMap<String, String> {
        self.by_key
            .get(&(plugin.to_string(), ws.to_string()))
            .map(|m| {
                m.iter()
                    .filter(|(_, s)| s.kept)
                    .map(|(k, s)| (k.clone(), s.value.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn is_loaded(&self, plugin: &str, ws: &str) -> bool {
        self.loaded.contains(&(plugin.to_string(), ws.to_string()))
    }

    /// Take back the durable keys read from disk (what memory already
    /// holds wins; the cap still applies).
    fn load(&mut self, plugin: &str, ws: &str, kept: BTreeMap<String, String>) {
        if !self.loaded.insert((plugin.to_string(), ws.to_string())) {
            return;
        }
        for (key, value) in kept {
            if self.get(plugin, ws, &key).is_none() {
                let _ = self.put(plugin, ws, &key, Some(value), true);
            }
        }
    }

    /// A removed plugin: its state in every workspace.
    pub(crate) fn forget_plugin(&mut self, plugin: &str) {
        self.by_key.retain(|(p, _), _| p != plugin);
        self.loaded.retain(|(p, _)| p != plugin);
    }

    /// A deleted workspace: every plugin's state there.
    pub(crate) fn forget_workspace(&mut self, ws: &str) {
        self.by_key.retain(|(_, w), _| w != ws);
        self.loaded.retain(|(_, w)| w != ws);
    }
}

impl HostState {
    fn scope(&self) -> Result<&CallScope, String> {
        self.call
            .as_ref()
            .ok_or_else(|| "no call is in flight".to_string())
    }

    /// The workspace root and a checked relative path under it (for a
    /// build whose `[access] files` is `read`).
    fn target(&self, path: &str) -> Result<(PathBuf, PathBuf), String> {
        if self.access.files != FilesAccess::Read {
            return Err(
                "this plugin's manifest doesn't allow reading files ([access] files)".into(),
            );
        }
        let scope = self.scope()?;
        let root = crate::lock(&scope.app.workspaces)
            .get(&self.workspace)
            .map(|w| w.root)
            .ok_or_else(|| "this workspace is gone".to_string())?;
        Ok((root, relative(path)?))
    }
}

/// Whether a guest call's build may still act: `manifest` still the build
/// that runs as its id, not held or faulted, and with `ws` still switched
/// on there. A call that began before an update, a removal or a block keeps
/// its instance for a few seconds; its side effects stop here. `None` (a
/// unit test's instance) has nothing to check.
pub(crate) fn build_current(
    app: &crate::AppState,
    manifest: Option<&Arc<super::Manifest>>,
    ws: Option<&str>,
) -> Result<(), String> {
    match manifest {
        Some(m) => super::still_current(app, m, ws),
        None => Ok(()),
    }
}

impl HostState {
    /// `build_current` for this instance; `in_workspace` adds the switch
    /// check. Writes a plugin makes while it hears `switched-off` (the
    /// switch is already off) pass `false`.
    fn current(&self, app: &crate::AppState, in_workspace: bool) -> Result<(), String> {
        build_current(
            app,
            self.manifest.as_ref(),
            in_workspace.then_some(self.workspace.as_str()),
        )
    }
}

/// Read back what `plugin` kept durably in `ws`, once per daemon.
async fn load_kept(app: &Arc<crate::AppState>, plugin: &str, ws: &str) {
    if crate::lock(&app.plugin_state).is_loaded(plugin, ws) {
        return;
    }
    let kept = super::pdata::kept(app, plugin, ws).await;
    crate::lock(&app.plugin_state).load(plugin, ws, kept);
}

impl HostState {
    /// `state-put` (`kept` false) and `state-keep` (true).
    async fn put_state(&mut self, key: String, value: String, kept: bool) -> Result<(), String> {
        let app = self.scope()?.app.clone();
        load_kept(&app, &self.plugin, &self.workspace).await;
        if key.is_empty() || key.len() > 256 {
            return Err("a state key is 1–256 bytes".into());
        }
        if key.len() + value.len() > STATE_CAP {
            return Err(format!(
                "state is capped at {} KiB per plugin per workspace ({} bytes asked)",
                STATE_CAP >> 10,
                key.len() + value.len()
            ));
        }
        let parsed = bounded_json(&value, STATE_CAP).map_err(|e| format!("state {key}: {e}"))?;
        let value = (!parsed.is_null()).then_some(value);
        if kept {
            // Durable: a replaced or removed build must not leave state a
            // later install of the id would read back.
            self.current(&app, false)?;
        }
        let durable_changed =
            crate::lock(&app.plugin_state).put(&self.plugin, &self.workspace, &key, value, kept)?;
        if durable_changed {
            let now = crate::lock(&app.plugin_state).kept(&self.plugin, &self.workspace);
            super::pdata::save_kept(&app, &self.plugin, &self.workspace, now).await?;
        }
        Ok(())
    }
}

/// `path` as a relative path of plain components: `..` and absolute paths
/// are refused, `.` dropped.
pub(super) fn relative(path: &str) -> Result<PathBuf, String> {
    let mut out = PathBuf::new();
    for part in Path::new(path).components() {
        match part {
            Component::Normal(name) => out.push(name),
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(format!(
                    "{path}: `..` is refused — paths stay inside the workspace"
                ))
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "{path}: absolute paths are refused — paths are workspace-relative"
                ))
            }
        }
    }
    Ok(out)
}

fn shown(rel: &Path) -> String {
    if rel.as_os_str().is_empty() {
        ".".to_string()
    } else {
        chimaera_core::paths::wire_path(rel)
    }
}

/// An open that failed: name the symlink when one is in the way (the
/// `O_NOFOLLOW` walk refuses it with a bare ELOOP/ENOTDIR). Plugins tell a
/// refusal from a missing file by these words (" is a symlink — refused"):
/// the mycelium reader warns about and stamps a refused path, pinned by
/// `tests/knowledge.rs`.
pub(super) fn refused(root: &Path, rel: &Path, err: std::io::Error) -> String {
    let mut at = root.to_path_buf();
    let mut walked = PathBuf::new();
    for part in rel.components() {
        at.push(part);
        walked.push(part);
        match std::fs::symlink_metadata(&at) {
            Ok(md) if md.is_symlink() => {
                return format!(
                    "{}: {} is a symlink — refused (no component of a path may be one)",
                    shown(rel),
                    chimaera_core::paths::wire_path(&walked)
                );
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    format!("{}: {err}", shown(rel))
}

/// Open `rel` beneath `root` with every component no-follow (a symlink, or
/// on Windows a junction, anywhere in the path is refused).
fn open_under(root: &Path, rel: &Path, dir: bool) -> Result<std::fs::File, String> {
    use crate::download::Beneath;
    let root_dir =
        crate::download::open_dir_path(root).map_err(|e| format!("the workspace root: {e}"))?;
    let kind = if dir { Beneath::Dir } else { Beneath::Any };
    crate::download::open_beneath(&root_dir, rel, kind).map_err(|e| refused(root, rel, e))
}

/// A hold is asked of the path as written: no component may be a symlink,
/// refused in the words every other plugin path gets. A path whose folder
/// is missing passes (nothing there is held). Blocking.
fn hold_path_plain(root: &Path, rel: &Path) -> Result<(), String> {
    use super::holds::at;
    let Some(name) = rel.file_name() else {
        return Err("a hold is asked of a file".into());
    };
    let parent = rel.parent().unwrap_or(Path::new(""));
    let root_dir =
        crate::download::open_dir_path(root).map_err(|e| format!("the workspace root: {e}"))?;
    let dir = match crate::download::open_beneath(&root_dir, parent, crate::download::Beneath::Dir)
    {
        Ok(dir) => dir,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(refused(root, rel, e)),
    };
    match at::kind(&dir, name) {
        Some(at::Kind::Link) => Err(format!(
            "{}: {} is a symlink — refused (no component of a path may be one)",
            shown(rel),
            shown(rel)
        )),
        _ => Ok(()),
    }
}

fn read_capped(root: &Path, rel: &Path, offset: u64, cap: usize) -> Result<Vec<u8>, String> {
    use std::io::{Seek, SeekFrom};
    let mut file = open_under(root, rel, false)?;
    let meta = file
        .metadata()
        .map_err(|e| format!("{}: {e}", shown(rel)))?;
    if !meta.is_file() {
        return Err(format!("{}: not a regular file", shown(rel)));
    }
    let left = meta.len().saturating_sub(offset);
    let mut bytes = Vec::with_capacity((left as usize).min(cap));
    if left == 0 {
        return Ok(bytes);
    }
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| format!("{}: {e}", shown(rel)))?;
    file.take(cap as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{}: {e}", shown(rel)))?;
    Ok(bytes)
}

fn stat_under(root: &Path, rel: &Path) -> Result<wit::Stat, String> {
    let meta = open_under(root, rel, false)?
        .metadata()
        .map_err(|e| format!("{}: {e}", shown(rel)))?;
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    Ok(wit::Stat {
        size: meta.len(),
        mtime_ms,
        is_dir: meta.is_dir(),
    })
}

#[cfg(unix)]
fn list_under(root: &Path, rel: &Path, cap: usize) -> Result<Vec<wit::Entry>, String> {
    use rustix::fs::{AtFlags, FileType};
    let dir = open_under(root, rel, true)?;
    let entries = rustix::fs::Dir::read_from(&dir).map_err(|e| format!("{}: {e}", shown(rel)))?;
    let mut out = Vec::new();
    for entry in entries {
        if out.len() >= cap {
            break;
        }
        let entry = entry.map_err(|e| format!("{}: {e}", shown(rel)))?;
        let name = entry.file_name();
        if name.to_bytes() == b"." || name.to_bytes() == b".." {
            continue;
        }
        // Some filesystems (NFS, Lustre) don't fill in the type: ask,
        // without following a link.
        let kind = match entry.file_type() {
            FileType::Unknown => rustix::fs::statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW)
                .map(|st| FileType::from_raw_mode(st.st_mode))
                .unwrap_or(FileType::Unknown),
            known => known,
        };
        out.push(wit::Entry {
            name: name.to_string_lossy().into_owned(),
            is_dir: kind == FileType::Directory,
            is_symlink: kind == FileType::Symlink,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

#[cfg(windows)]
fn list_under(root: &Path, rel: &Path, cap: usize) -> Result<Vec<wit::Entry>, String> {
    let dir = open_under(root, rel, true)?;
    let entries = crate::download::cap_dir(&dir)
        .and_then(|d| d.entries())
        .map_err(|e| format!("{}: {e}", shown(rel)))?;
    let mut out = Vec::new();
    for entry in entries {
        if out.len() >= cap {
            break;
        }
        let entry = entry.map_err(|e| format!("{}: {e}", shown(rel)))?;
        // From the listing itself: a junction reads as a link, never as the
        // folder it points at.
        let kind = entry.file_type().ok();
        out.push(wit::Entry {
            name: entry.file_name().to_string_lossy().into_owned(),
            is_dir: kind.is_some_and(|t| t.is_dir()),
            is_symlink: kind.is_some_and(|t| t.is_symlink()),
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// Blocking filesystem work, off the reactor and behind the daemon's
/// filesystem limiter.
pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let permit = crate::fs::FILESYSTEM_WORK
        .acquire()
        .await
        .map_err(|_| "the filesystem limiter is closed".to_string())?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        work()
    })
    .await
    .map_err(|e| format!("filesystem work failed: {e}"))?
}

fn kind_name(kind: timeline::Kind) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

impl wit::Host for HostState {}

impl host::Host for HostState {
    async fn read(&mut self, _cx: wit::Context, path: String, cap: u32) -> Result<Vec<u8>, String> {
        let (root, rel) = self.target(&path)?;
        let cap = (cap as usize).min(READ_CEILING);
        blocking(move || read_capped(&root, &rel, 0, cap)).await
    }

    async fn read_at(
        &mut self,
        _cx: wit::Context,
        path: String,
        offset: u64,
        cap: u32,
    ) -> Result<Vec<u8>, String> {
        let (root, rel) = self.target(&path)?;
        let cap = (cap as usize).min(READ_CEILING);
        blocking(move || read_capped(&root, &rel, offset, cap)).await
    }

    async fn stat(&mut self, _cx: wit::Context, path: String) -> Result<wit::Stat, String> {
        let (root, rel) = self.target(&path)?;
        blocking(move || stat_under(&root, &rel)).await
    }

    async fn list(
        &mut self,
        _cx: wit::Context,
        path: String,
        cap: u32,
    ) -> Result<Vec<wit::Entry>, String> {
        let (root, rel) = self.target(&path)?;
        let cap = (cap as usize).min(LIST_CEILING);
        blocking(move || list_under(&root, &rel, cap)).await
    }

    async fn state_get(&mut self, _cx: wit::Context, key: String) -> Option<String> {
        let app = self.scope().ok()?.app.clone();
        load_kept(&app, &self.plugin, &self.workspace).await;
        let value = crate::lock(&app.plugin_state).get(&self.plugin, &self.workspace, &key);
        value
    }

    async fn state_put(
        &mut self,
        _cx: wit::Context,
        key: String,
        value: String,
    ) -> Result<(), String> {
        self.put_state(key, value, false).await
    }

    async fn sessions(&mut self, _cx: wit::Context) -> Vec<wit::Session> {
        if self.access.sessions != SessionsAccess::Read {
            return Vec::new();
        }
        let Ok(scope) = self.scope() else {
            return Vec::new();
        };
        let app = &scope.app;
        let mastermind = crate::lock(&app.workspaces)
            .get(&self.workspace)
            .and_then(|w| w.mastermind)
            .map(|m| m.session_id);
        let mut ids: Vec<String> = crate::lock(&app.session_workspaces)
            .iter()
            .filter(|(_, ws)| **ws == self.workspace)
            .map(|(id, _)| id.clone())
            .collect();
        ids.sort();
        ids.truncate(SESSIONS_MAX);
        ids.into_iter()
            .map(|id| {
                let kind = crate::lock(&app.agents)
                    .get(&id)
                    .map(|r| r.kind.as_str())
                    .unwrap_or("shell");
                let chat = app.chat.get(&id);
                let alive = chat.as_ref().is_some_and(|c| c.alive)
                    || app.sessions.get(&id).is_some_and(|s| s.alive);
                wit::Session {
                    name: crate::session_view::display_name_now(app, &id)
                        .unwrap_or_else(|| id.clone()),
                    kind: kind.to_string(),
                    chat: chat.is_some(),
                    alive,
                    mastermind: mastermind.as_deref() == Some(id.as_str()),
                    id,
                }
            })
            .collect()
    }

    async fn timeline_append(&mut self, _cx: wit::Context, entry: String) -> Result<u64, String> {
        if self.access.timeline < TimelineAccess::Notes {
            return Err(
                "this plugin's manifest doesn't allow posting notes ([access] timeline)".into(),
            );
        }
        let scope = self.scope()?;
        let app = scope.app.clone();
        let Some(sid) = scope.cx.session.clone() else {
            return Err("only a session's call may write the Timeline".into());
        };
        let entry = bounded_json(&entry, ENTRY_MAX).map_err(|e| format!("the entry is {e}"))?;
        let Some(fields) = entry.as_object() else {
            return Err("an entry is a JSON object".into());
        };
        if fields.get("kind").and_then(Value::as_str) != Some("note") {
            return Err("a plugin may append `note` entries only".into());
        }
        if let Some(other) = fields
            .keys()
            .find(|k| !matches!(k.as_str(), "kind" | "to" | "text"))
        {
            return Err(format!("a note has kind, to and text — not {other}"));
        }
        let text = fields
            .get("text")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if text.is_empty() {
            return Err("missing required argument: text".into());
        }
        if text.len() > timeline::TEXT_MAX {
            return Err(format!(
                "a note is short — keep it under {} bytes",
                timeline::TEXT_MAX
            ));
        }
        let to = match fields.get("to") {
            None | Some(Value::Null) => None,
            Some(Value::String(to)) => match to.trim() {
                "" => None,
                "mastermind" => Some("mastermind".to_string()),
                target => {
                    // Notes never cross workspaces (the user's deliver
                    // click sends to `to`).
                    let here = crate::lock(&app.session_workspaces)
                        .get(target)
                        .is_some_and(|w| *w == self.workspace);
                    if !here {
                        return Err(format!(
                            "no session {target} in this workspace — use a session id from \
                             the workspace, \"mastermind\", or omit `to` for everyone"
                        ));
                    }
                    Some(target.to_string())
                }
            },
            Some(_) => return Err("`to` is a session id, \"mastermind\", or null".into()),
        };
        self.current(&app, true)?;
        crate::comms::take_post_slot(&app, &sid)?;
        let posted = crate::comms::append_plugin_note(&app, &self.workspace, &sid, to, text).await;
        Ok(posted.seq)
    }

    async fn timeline_recent(
        &mut self,
        _cx: wit::Context,
        kinds: Vec<String>,
        limit: u32,
    ) -> Vec<String> {
        if self.access.timeline < TimelineAccess::Read {
            return Vec::new();
        }
        let Ok(scope) = self.scope() else {
            return Vec::new();
        };
        let app = scope.app.clone();
        let kinds: Vec<String> = kinds.into_iter().take(KINDS_MAX).collect();
        let limit = (limit as usize).min(timeline::PAGE_MAX);
        app.timeline
            .latest(&self.workspace, timeline::PAGE_MAX)
            .await
            .iter()
            .filter(|e| kinds.contains(&kind_name(e.kind)))
            .take(limit)
            .filter_map(|e| serde_json::to_string(&**e).ok())
            .collect()
    }

    async fn emit(&mut self, _cx: wit::Context, event: String) {
        let Ok(scope) = self.scope() else {
            return;
        };
        let app = scope.app.clone();
        let fields = match bounded_json(&event, EVENT_MAX) {
            Ok(Value::Object(fields)) => fields,
            _ => {
                tracing::warn!(
                    plugin = %self.plugin,
                    "plugin event refused: one JSON object of at most 16 KiB"
                );
                return;
            }
        };
        let frame = crate::ws::frames::plugin_emit(fields, &self.plugin, &self.workspace);
        app.plugin_runtime
            .push_event(&self.workspace, frame.to_string());
        app.changes.notify_waiters();
    }

    async fn now_ms(&mut self) -> u64 {
        timeline::now_ms()
    }

    async fn log(&mut self, level: wit::Level, message: String) {
        let plugin = self.plugin.clone();
        let Some(scope) = self.call.as_mut() else {
            return;
        };
        scope.logs += 1;
        if scope.logs > LOGS_PER_CALL {
            return;
        }
        let message = timeline::cap(&message, LOG_LINE_MAX);
        match level {
            wit::Level::Debug => tracing::debug!(%plugin, "{message}"),
            wit::Level::Info => tracing::info!(%plugin, "{message}"),
            wit::Level::Warn => tracing::warn!(%plugin, "{message}"),
            wit::Level::Error => tracing::error!(%plugin, "{message}"),
        }
    }
}

/// 0.1's `host`: the same functions (the `cx` a guest passes is ignored
/// either way), its own types.
mod v1_host {
    use super::*;
    use v1::chimaera::plugin::{host as old_host, types as old};

    fn cx(c: old::Context) -> wit::Context {
        wit::Context {
            workspace: c.workspace,
            session: c.session,
            mastermind: c.mastermind,
        }
    }

    impl old::Host for HostState {}

    impl old_host::Host for HostState {
        async fn read(
            &mut self,
            c: old::Context,
            path: String,
            cap: u32,
        ) -> Result<Vec<u8>, String> {
            host::Host::read(self, cx(c), path, cap).await
        }

        async fn stat(&mut self, c: old::Context, path: String) -> Result<old::Stat, String> {
            host::Host::stat(self, cx(c), path)
                .await
                .map(|s| old::Stat {
                    size: s.size,
                    mtime_ms: s.mtime_ms,
                    is_dir: s.is_dir,
                })
        }

        async fn list(
            &mut self,
            c: old::Context,
            path: String,
            cap: u32,
        ) -> Result<Vec<old::Entry>, String> {
            host::Host::list(self, cx(c), path, cap)
                .await
                .map(|entries| {
                    entries
                        .into_iter()
                        .map(|e| old::Entry {
                            name: e.name,
                            is_dir: e.is_dir,
                            is_symlink: e.is_symlink,
                        })
                        .collect()
                })
        }

        async fn state_get(&mut self, c: old::Context, key: String) -> Option<String> {
            host::Host::state_get(self, cx(c), key).await
        }

        async fn state_put(
            &mut self,
            c: old::Context,
            key: String,
            value: String,
        ) -> Result<(), String> {
            host::Host::state_put(self, cx(c), key, value).await
        }

        async fn sessions(&mut self, c: old::Context) -> Vec<old::Session> {
            host::Host::sessions(self, cx(c))
                .await
                .into_iter()
                .map(|s| old::Session {
                    id: s.id,
                    kind: s.kind,
                    name: s.name,
                    chat: s.chat,
                    alive: s.alive,
                    mastermind: s.mastermind,
                })
                .collect()
        }

        async fn timeline_append(&mut self, c: old::Context, entry: String) -> Result<u64, String> {
            host::Host::timeline_append(self, cx(c), entry).await
        }

        async fn timeline_recent(
            &mut self,
            c: old::Context,
            kinds: Vec<String>,
            limit: u32,
        ) -> Vec<String> {
            host::Host::timeline_recent(self, cx(c), kinds, limit).await
        }

        async fn emit(&mut self, c: old::Context, event: String) {
            host::Host::emit(self, cx(c), event).await
        }

        async fn now_ms(&mut self) -> u64 {
            host::Host::now_ms(self).await
        }

        async fn log(&mut self, level: old::Level, message: String) {
            let level = match level {
                old::Level::Debug => wit::Level::Debug,
                old::Level::Info => wit::Level::Info,
                old::Level::Warn => wit::Level::Warn,
                old::Level::Error => wit::Level::Error,
            };
            host::Host::log(self, level, message).await
        }
    }
}

/// 0.2's `host` and `platform`: 0.3's but `read-at` (the `cx` a guest
/// passes is ignored either way), under 0.2's package version and types.
mod v2_host {
    use super::*;
    use v2::chimaera::plugin::{host as old_host, platform as old_platform, types as old};

    fn cx(c: old::Context) -> wit::Context {
        wit::Context {
            workspace: c.workspace,
            session: c.session,
            mastermind: c.mastermind,
        }
    }

    impl old::Host for HostState {}

    impl old_host::Host for HostState {
        async fn read(
            &mut self,
            c: old::Context,
            path: String,
            cap: u32,
        ) -> Result<Vec<u8>, String> {
            host::Host::read(self, cx(c), path, cap).await
        }

        async fn stat(&mut self, c: old::Context, path: String) -> Result<old::Stat, String> {
            host::Host::stat(self, cx(c), path)
                .await
                .map(|s| old::Stat {
                    size: s.size,
                    mtime_ms: s.mtime_ms,
                    is_dir: s.is_dir,
                })
        }

        async fn list(
            &mut self,
            c: old::Context,
            path: String,
            cap: u32,
        ) -> Result<Vec<old::Entry>, String> {
            host::Host::list(self, cx(c), path, cap)
                .await
                .map(|entries| {
                    entries
                        .into_iter()
                        .map(|e| old::Entry {
                            name: e.name,
                            is_dir: e.is_dir,
                            is_symlink: e.is_symlink,
                        })
                        .collect()
                })
        }

        async fn state_get(&mut self, c: old::Context, key: String) -> Option<String> {
            host::Host::state_get(self, cx(c), key).await
        }

        async fn state_put(
            &mut self,
            c: old::Context,
            key: String,
            value: String,
        ) -> Result<(), String> {
            host::Host::state_put(self, cx(c), key, value).await
        }

        async fn sessions(&mut self, c: old::Context) -> Vec<old::Session> {
            host::Host::sessions(self, cx(c))
                .await
                .into_iter()
                .map(|s| old::Session {
                    id: s.id,
                    kind: s.kind,
                    name: s.name,
                    chat: s.chat,
                    alive: s.alive,
                    mastermind: s.mastermind,
                })
                .collect()
        }

        async fn timeline_append(&mut self, c: old::Context, entry: String) -> Result<u64, String> {
            host::Host::timeline_append(self, cx(c), entry).await
        }

        async fn timeline_recent(
            &mut self,
            c: old::Context,
            kinds: Vec<String>,
            limit: u32,
        ) -> Vec<String> {
            host::Host::timeline_recent(self, cx(c), kinds, limit).await
        }

        async fn emit(&mut self, c: old::Context, event: String) {
            host::Host::emit(self, cx(c), event).await
        }

        async fn now_ms(&mut self) -> u64 {
            host::Host::now_ms(self).await
        }

        async fn log(&mut self, level: old::Level, message: String) {
            let level = match level {
                old::Level::Debug => wit::Level::Debug,
                old::Level::Info => wit::Level::Info,
                old::Level::Warn => wit::Level::Warn,
                old::Level::Error => wit::Level::Error,
            };
            host::Host::log(self, level, message).await
        }
    }

    impl old_platform::Host for HostState {
        async fn output_read(
            &mut self,
            c: old::Context,
            path: String,
            offset: u64,
            cap: u32,
        ) -> Result<Vec<u8>, String> {
            platform::Host::output_read(self, cx(c), path, offset, cap).await
        }

        async fn output_list(
            &mut self,
            c: old::Context,
            path: String,
            cap: u32,
        ) -> Result<Vec<old::Entry>, String> {
            platform::Host::output_list(self, cx(c), path, cap)
                .await
                .map(|entries| {
                    entries
                        .into_iter()
                        .map(|e| old::Entry {
                            name: e.name,
                            is_dir: e.is_dir,
                            is_symlink: e.is_symlink,
                        })
                        .collect()
                })
        }

        async fn output_write(
            &mut self,
            c: old::Context,
            path: String,
            bytes: Vec<u8>,
        ) -> Result<(), String> {
            platform::Host::output_write(self, cx(c), path, bytes).await
        }

        async fn output_remove(&mut self, c: old::Context, path: String) -> Result<(), String> {
            platform::Host::output_remove(self, cx(c), path).await
        }

        async fn publish(
            &mut self,
            c: old::Context,
            surface: String,
            key: String,
            data: String,
        ) -> Result<(), String> {
            platform::Host::publish(self, cx(c), surface, key, data).await
        }

        async fn invalidate(&mut self, c: old::Context, view: String) {
            platform::Host::invalidate(self, cx(c), view).await
        }

        async fn watch(&mut self, c: old::Context, paths: Vec<String>) -> Result<(), String> {
            platform::Host::watch(self, cx(c), paths).await
        }

        async fn setting_get(&mut self, c: old::Context, key: String) -> Option<String> {
            platform::Host::setting_get(self, cx(c), key).await
        }

        async fn state_keep(
            &mut self,
            c: old::Context,
            key: String,
            value: String,
        ) -> Result<(), String> {
            platform::Host::state_keep(self, cx(c), key, value).await
        }

        async fn roots(&mut self, c: old::Context) -> String {
            platform::Host::roots(self, cx(c)).await
        }

        async fn job_start(&mut self, c: old::Context, spec: String) -> Result<String, String> {
            platform::Host::job_start(self, cx(c), spec).await
        }

        async fn job_status(&mut self, c: old::Context, id: String) -> String {
            platform::Host::job_status(self, cx(c), id).await
        }

        async fn job_cancel(&mut self, c: old::Context, id: String) {
            platform::Host::job_cancel(self, cx(c), id).await
        }

        async fn tool_state(&mut self, c: old::Context, tool: String) -> String {
            platform::Host::tool_state(self, cx(c), tool).await
        }
    }
}

/// 0.3's `host` and `platform`: 0.4's but `web-call`, `web-call-result`
/// and `reveal` (the `cx` a guest passes is ignored either way), under
/// 0.3's package version and types.
mod v3_host {
    use super::*;
    use v3::chimaera::plugin::{host as old_host, platform as old_platform, types as old};

    fn cx(c: old::Context) -> wit::Context {
        wit::Context {
            workspace: c.workspace,
            session: c.session,
            mastermind: c.mastermind,
        }
    }

    impl old::Host for HostState {}

    impl old_host::Host for HostState {
        async fn read(
            &mut self,
            c: old::Context,
            path: String,
            cap: u32,
        ) -> Result<Vec<u8>, String> {
            host::Host::read(self, cx(c), path, cap).await
        }

        async fn read_at(
            &mut self,
            c: old::Context,
            path: String,
            offset: u64,
            cap: u32,
        ) -> Result<Vec<u8>, String> {
            host::Host::read_at(self, cx(c), path, offset, cap).await
        }

        async fn stat(&mut self, c: old::Context, path: String) -> Result<old::Stat, String> {
            host::Host::stat(self, cx(c), path)
                .await
                .map(|s| old::Stat {
                    size: s.size,
                    mtime_ms: s.mtime_ms,
                    is_dir: s.is_dir,
                })
        }

        async fn list(
            &mut self,
            c: old::Context,
            path: String,
            cap: u32,
        ) -> Result<Vec<old::Entry>, String> {
            host::Host::list(self, cx(c), path, cap)
                .await
                .map(|entries| {
                    entries
                        .into_iter()
                        .map(|e| old::Entry {
                            name: e.name,
                            is_dir: e.is_dir,
                            is_symlink: e.is_symlink,
                        })
                        .collect()
                })
        }

        async fn state_get(&mut self, c: old::Context, key: String) -> Option<String> {
            host::Host::state_get(self, cx(c), key).await
        }

        async fn state_put(
            &mut self,
            c: old::Context,
            key: String,
            value: String,
        ) -> Result<(), String> {
            host::Host::state_put(self, cx(c), key, value).await
        }

        async fn sessions(&mut self, c: old::Context) -> Vec<old::Session> {
            host::Host::sessions(self, cx(c))
                .await
                .into_iter()
                .map(|s| old::Session {
                    id: s.id,
                    kind: s.kind,
                    name: s.name,
                    chat: s.chat,
                    alive: s.alive,
                    mastermind: s.mastermind,
                })
                .collect()
        }

        async fn timeline_append(&mut self, c: old::Context, entry: String) -> Result<u64, String> {
            host::Host::timeline_append(self, cx(c), entry).await
        }

        async fn timeline_recent(
            &mut self,
            c: old::Context,
            kinds: Vec<String>,
            limit: u32,
        ) -> Vec<String> {
            host::Host::timeline_recent(self, cx(c), kinds, limit).await
        }

        async fn emit(&mut self, c: old::Context, event: String) {
            host::Host::emit(self, cx(c), event).await
        }

        async fn now_ms(&mut self) -> u64 {
            host::Host::now_ms(self).await
        }

        async fn log(&mut self, level: old::Level, message: String) {
            let level = match level {
                old::Level::Debug => wit::Level::Debug,
                old::Level::Info => wit::Level::Info,
                old::Level::Warn => wit::Level::Warn,
                old::Level::Error => wit::Level::Error,
            };
            host::Host::log(self, level, message).await
        }
    }

    impl old_platform::Host for HostState {
        async fn output_read(
            &mut self,
            c: old::Context,
            path: String,
            offset: u64,
            cap: u32,
        ) -> Result<Vec<u8>, String> {
            platform::Host::output_read(self, cx(c), path, offset, cap).await
        }

        async fn output_list(
            &mut self,
            c: old::Context,
            path: String,
            cap: u32,
        ) -> Result<Vec<old::Entry>, String> {
            platform::Host::output_list(self, cx(c), path, cap)
                .await
                .map(|entries| {
                    entries
                        .into_iter()
                        .map(|e| old::Entry {
                            name: e.name,
                            is_dir: e.is_dir,
                            is_symlink: e.is_symlink,
                        })
                        .collect()
                })
        }

        async fn output_write(
            &mut self,
            c: old::Context,
            path: String,
            bytes: Vec<u8>,
        ) -> Result<(), String> {
            platform::Host::output_write(self, cx(c), path, bytes).await
        }

        async fn output_remove(&mut self, c: old::Context, path: String) -> Result<(), String> {
            platform::Host::output_remove(self, cx(c), path).await
        }

        async fn publish(
            &mut self,
            c: old::Context,
            surface: String,
            key: String,
            data: String,
        ) -> Result<(), String> {
            platform::Host::publish(self, cx(c), surface, key, data).await
        }

        async fn invalidate(&mut self, c: old::Context, view: String) {
            platform::Host::invalidate(self, cx(c), view).await
        }

        async fn watch(&mut self, c: old::Context, paths: Vec<String>) -> Result<(), String> {
            platform::Host::watch(self, cx(c), paths).await
        }

        async fn setting_get(&mut self, c: old::Context, key: String) -> Option<String> {
            platform::Host::setting_get(self, cx(c), key).await
        }

        async fn state_keep(
            &mut self,
            c: old::Context,
            key: String,
            value: String,
        ) -> Result<(), String> {
            platform::Host::state_keep(self, cx(c), key, value).await
        }

        async fn roots(&mut self, c: old::Context) -> String {
            platform::Host::roots(self, cx(c)).await
        }

        async fn job_start(&mut self, c: old::Context, spec: String) -> Result<String, String> {
            platform::Host::job_start(self, cx(c), spec).await
        }

        async fn job_status(&mut self, c: old::Context, id: String) -> String {
            platform::Host::job_status(self, cx(c), id).await
        }

        async fn job_cancel(&mut self, c: old::Context, id: String) {
            platform::Host::job_cancel(self, cx(c), id).await
        }

        async fn tool_state(&mut self, c: old::Context, tool: String) -> String {
            platform::Host::tool_state(self, cx(c), tool).await
        }
    }
}

/// 0.4's `host` and `platform`: 0.5's but `package-read`, `package-write`,
/// `held` and `watch-hold` (the `cx` a guest passes is ignored either way),
/// under 0.4's package version and types.
/// The frozen 0.5 world's imports. Its `types` are 0.6's own Rust types
/// (`runtime::v5`'s bindgen `with`), so each call is forwarded unchanged;
/// 0.5 has every import 0.6 has but `tool-read`.
mod v5_host {
    use super::*;
    use v5::chimaera::plugin::{host as old_host, platform as old_platform};

    impl old_host::Host for HostState {
        async fn read(
            &mut self,
            cx: wit::Context,
            path: String,
            cap: u32,
        ) -> Result<Vec<u8>, String> {
            host::Host::read(self, cx, path, cap).await
        }

        async fn read_at(
            &mut self,
            cx: wit::Context,
            path: String,
            offset: u64,
            cap: u32,
        ) -> Result<Vec<u8>, String> {
            host::Host::read_at(self, cx, path, offset, cap).await
        }

        async fn stat(&mut self, cx: wit::Context, path: String) -> Result<wit::Stat, String> {
            host::Host::stat(self, cx, path).await
        }

        async fn list(
            &mut self,
            cx: wit::Context,
            path: String,
            cap: u32,
        ) -> Result<Vec<wit::Entry>, String> {
            host::Host::list(self, cx, path, cap).await
        }

        async fn state_get(&mut self, cx: wit::Context, key: String) -> Option<String> {
            host::Host::state_get(self, cx, key).await
        }

        async fn state_put(
            &mut self,
            cx: wit::Context,
            key: String,
            value: String,
        ) -> Result<(), String> {
            host::Host::state_put(self, cx, key, value).await
        }

        async fn sessions(&mut self, cx: wit::Context) -> Vec<wit::Session> {
            host::Host::sessions(self, cx).await
        }

        async fn timeline_append(
            &mut self,
            cx: wit::Context,
            entry: String,
        ) -> Result<u64, String> {
            host::Host::timeline_append(self, cx, entry).await
        }

        async fn timeline_recent(
            &mut self,
            cx: wit::Context,
            kinds: Vec<String>,
            limit: u32,
        ) -> Vec<String> {
            host::Host::timeline_recent(self, cx, kinds, limit).await
        }

        async fn emit(&mut self, cx: wit::Context, event: String) {
            host::Host::emit(self, cx, event).await
        }

        async fn now_ms(&mut self) -> u64 {
            host::Host::now_ms(self).await
        }

        async fn log(&mut self, level: wit::Level, message: String) {
            host::Host::log(self, level, message).await
        }
    }

    impl old_platform::Host for HostState {
        async fn output_read(
            &mut self,
            cx: wit::Context,
            path: String,
            offset: u64,
            cap: u32,
        ) -> Result<Vec<u8>, String> {
            platform::Host::output_read(self, cx, path, offset, cap).await
        }

        async fn output_list(
            &mut self,
            cx: wit::Context,
            path: String,
            cap: u32,
        ) -> Result<Vec<wit::Entry>, String> {
            platform::Host::output_list(self, cx, path, cap).await
        }

        async fn output_write(
            &mut self,
            cx: wit::Context,
            path: String,
            bytes: Vec<u8>,
        ) -> Result<(), String> {
            platform::Host::output_write(self, cx, path, bytes).await
        }

        async fn output_remove(&mut self, cx: wit::Context, path: String) -> Result<(), String> {
            platform::Host::output_remove(self, cx, path).await
        }

        async fn publish(
            &mut self,
            cx: wit::Context,
            surface: String,
            key: String,
            data: String,
        ) -> Result<(), String> {
            platform::Host::publish(self, cx, surface, key, data).await
        }

        async fn invalidate(&mut self, cx: wit::Context, view: String) {
            platform::Host::invalidate(self, cx, view).await
        }

        async fn watch(&mut self, cx: wit::Context, paths: Vec<String>) -> Result<(), String> {
            platform::Host::watch(self, cx, paths).await
        }

        async fn setting_get(&mut self, cx: wit::Context, key: String) -> Option<String> {
            platform::Host::setting_get(self, cx, key).await
        }

        async fn state_keep(
            &mut self,
            cx: wit::Context,
            key: String,
            value: String,
        ) -> Result<(), String> {
            platform::Host::state_keep(self, cx, key, value).await
        }

        async fn roots(&mut self, cx: wit::Context) -> String {
            platform::Host::roots(self, cx).await
        }

        async fn job_start(&mut self, cx: wit::Context, spec: String) -> Result<String, String> {
            platform::Host::job_start(self, cx, spec).await
        }

        async fn job_status(&mut self, cx: wit::Context, id: String) -> String {
            platform::Host::job_status(self, cx, id).await
        }

        async fn job_cancel(&mut self, cx: wit::Context, id: String) {
            platform::Host::job_cancel(self, cx, id).await
        }

        async fn tool_state(&mut self, cx: wit::Context, tool: String) -> String {
            platform::Host::tool_state(self, cx, tool).await
        }

        async fn web_call(&mut self, cx: wit::Context, spec: String) -> Result<String, String> {
            platform::Host::web_call(self, cx, spec).await
        }

        async fn web_call_result(
            &mut self,
            cx: wit::Context,
            call: String,
        ) -> Result<Option<String>, String> {
            platform::Host::web_call_result(self, cx, call).await
        }

        async fn reveal(&mut self, cx: wit::Context, spec: String) -> Result<String, String> {
            platform::Host::reveal(self, cx, spec).await
        }

        async fn package_read(
            &mut self,
            cx: wit::Context,
            path: String,
            parts: Vec<String>,
            offset: u64,
            cap: u32,
        ) -> Result<wit::PackageView, String> {
            platform::Host::package_read(self, cx, path, parts, offset, cap).await
        }

        async fn package_write(
            &mut self,
            cx: wit::Context,
            target: String,
            source: Option<String>,
            expect: Option<String>,
            edit: wit::PackageEdit,
        ) -> Result<wit::WriteOutcome, String> {
            platform::Host::package_write(self, cx, target, source, expect, edit).await
        }

        async fn held(
            &mut self,
            cx: wit::Context,
            path: String,
        ) -> Result<Option<wit::HoldBy>, String> {
            platform::Host::held(self, cx, path).await
        }

        async fn watch_hold(&mut self, cx: wit::Context, path: String) -> Result<(), String> {
            platform::Host::watch_hold(self, cx, path).await
        }
    }
}

mod v4_host {
    use super::*;
    use v4::chimaera::plugin::{host as old_host, platform as old_platform, types as old};

    fn cx(c: old::Context) -> wit::Context {
        wit::Context {
            workspace: c.workspace,
            session: c.session,
            mastermind: c.mastermind,
        }
    }

    impl old::Host for HostState {}

    impl old_host::Host for HostState {
        async fn read(
            &mut self,
            c: old::Context,
            path: String,
            cap: u32,
        ) -> Result<Vec<u8>, String> {
            host::Host::read(self, cx(c), path, cap).await
        }

        async fn read_at(
            &mut self,
            c: old::Context,
            path: String,
            offset: u64,
            cap: u32,
        ) -> Result<Vec<u8>, String> {
            host::Host::read_at(self, cx(c), path, offset, cap).await
        }

        async fn stat(&mut self, c: old::Context, path: String) -> Result<old::Stat, String> {
            host::Host::stat(self, cx(c), path)
                .await
                .map(|s| old::Stat {
                    size: s.size,
                    mtime_ms: s.mtime_ms,
                    is_dir: s.is_dir,
                })
        }

        async fn list(
            &mut self,
            c: old::Context,
            path: String,
            cap: u32,
        ) -> Result<Vec<old::Entry>, String> {
            host::Host::list(self, cx(c), path, cap)
                .await
                .map(|entries| {
                    entries
                        .into_iter()
                        .map(|e| old::Entry {
                            name: e.name,
                            is_dir: e.is_dir,
                            is_symlink: e.is_symlink,
                        })
                        .collect()
                })
        }

        async fn state_get(&mut self, c: old::Context, key: String) -> Option<String> {
            host::Host::state_get(self, cx(c), key).await
        }

        async fn state_put(
            &mut self,
            c: old::Context,
            key: String,
            value: String,
        ) -> Result<(), String> {
            host::Host::state_put(self, cx(c), key, value).await
        }

        async fn sessions(&mut self, c: old::Context) -> Vec<old::Session> {
            host::Host::sessions(self, cx(c))
                .await
                .into_iter()
                .map(|s| old::Session {
                    id: s.id,
                    kind: s.kind,
                    name: s.name,
                    chat: s.chat,
                    alive: s.alive,
                    mastermind: s.mastermind,
                })
                .collect()
        }

        async fn timeline_append(&mut self, c: old::Context, entry: String) -> Result<u64, String> {
            host::Host::timeline_append(self, cx(c), entry).await
        }

        async fn timeline_recent(
            &mut self,
            c: old::Context,
            kinds: Vec<String>,
            limit: u32,
        ) -> Vec<String> {
            host::Host::timeline_recent(self, cx(c), kinds, limit).await
        }

        async fn emit(&mut self, c: old::Context, event: String) {
            host::Host::emit(self, cx(c), event).await
        }

        async fn now_ms(&mut self) -> u64 {
            host::Host::now_ms(self).await
        }

        async fn log(&mut self, level: old::Level, message: String) {
            let level = match level {
                old::Level::Debug => wit::Level::Debug,
                old::Level::Info => wit::Level::Info,
                old::Level::Warn => wit::Level::Warn,
                old::Level::Error => wit::Level::Error,
            };
            host::Host::log(self, level, message).await
        }
    }

    impl old_platform::Host for HostState {
        async fn output_read(
            &mut self,
            c: old::Context,
            path: String,
            offset: u64,
            cap: u32,
        ) -> Result<Vec<u8>, String> {
            platform::Host::output_read(self, cx(c), path, offset, cap).await
        }

        async fn output_list(
            &mut self,
            c: old::Context,
            path: String,
            cap: u32,
        ) -> Result<Vec<old::Entry>, String> {
            platform::Host::output_list(self, cx(c), path, cap)
                .await
                .map(|entries| {
                    entries
                        .into_iter()
                        .map(|e| old::Entry {
                            name: e.name,
                            is_dir: e.is_dir,
                            is_symlink: e.is_symlink,
                        })
                        .collect()
                })
        }

        async fn output_write(
            &mut self,
            c: old::Context,
            path: String,
            bytes: Vec<u8>,
        ) -> Result<(), String> {
            platform::Host::output_write(self, cx(c), path, bytes).await
        }

        async fn output_remove(&mut self, c: old::Context, path: String) -> Result<(), String> {
            platform::Host::output_remove(self, cx(c), path).await
        }

        async fn publish(
            &mut self,
            c: old::Context,
            surface: String,
            key: String,
            data: String,
        ) -> Result<(), String> {
            platform::Host::publish(self, cx(c), surface, key, data).await
        }

        async fn invalidate(&mut self, c: old::Context, view: String) {
            platform::Host::invalidate(self, cx(c), view).await
        }

        async fn watch(&mut self, c: old::Context, paths: Vec<String>) -> Result<(), String> {
            platform::Host::watch(self, cx(c), paths).await
        }

        async fn setting_get(&mut self, c: old::Context, key: String) -> Option<String> {
            platform::Host::setting_get(self, cx(c), key).await
        }

        async fn state_keep(
            &mut self,
            c: old::Context,
            key: String,
            value: String,
        ) -> Result<(), String> {
            platform::Host::state_keep(self, cx(c), key, value).await
        }

        async fn roots(&mut self, c: old::Context) -> String {
            platform::Host::roots(self, cx(c)).await
        }

        async fn job_start(&mut self, c: old::Context, spec: String) -> Result<String, String> {
            platform::Host::job_start(self, cx(c), spec).await
        }

        async fn job_status(&mut self, c: old::Context, id: String) -> String {
            platform::Host::job_status(self, cx(c), id).await
        }

        async fn job_cancel(&mut self, c: old::Context, id: String) {
            platform::Host::job_cancel(self, cx(c), id).await
        }

        async fn tool_state(&mut self, c: old::Context, tool: String) -> String {
            platform::Host::tool_state(self, cx(c), tool).await
        }

        async fn web_call(&mut self, c: old::Context, spec: String) -> Result<String, String> {
            platform::Host::web_call(self, cx(c), spec).await
        }

        async fn web_call_result(
            &mut self,
            c: old::Context,
            call: String,
        ) -> Result<Option<String>, String> {
            platform::Host::web_call_result(self, cx(c), call).await
        }

        async fn reveal(&mut self, c: old::Context, spec: String) -> Result<String, String> {
            platform::Host::reveal(self, cx(c), spec).await
        }
    }
}

impl HostState {
    /// This instance's output folder, and a checked path in it.
    fn output(&self, path: &str) -> Result<(PathBuf, PathBuf), String> {
        let app = &self.scope()?.app;
        Ok((
            super::output::folder(
                &app.plugin_platform.output_root,
                &self.plugin,
                &self.workspace,
            ),
            super::output::relative(path)?,
        ))
    }
}

/// The platform: what 0.2 adds for a plugin to ask. Bounded here like
/// `host`: output files by `output`'s caps, surfaces by `surfaces`', the
/// watch set by `files::WATCH_MAX`.
impl platform::Host for HostState {
    async fn output_read(
        &mut self,
        _cx: wit::Context,
        path: String,
        offset: u64,
        cap: u32,
    ) -> Result<Vec<u8>, String> {
        let (dir, rel) = self.output(&path)?;
        blocking(move || super::output::read(&dir, &rel, offset, cap as usize)).await
    }

    async fn output_list(
        &mut self,
        _cx: wit::Context,
        path: String,
        cap: u32,
    ) -> Result<Vec<wit::Entry>, String> {
        let (dir, rel) = self.output(&path)?;
        blocking(move || super::output::list(&dir, &rel, cap as usize)).await
    }

    async fn output_write(
        &mut self,
        _cx: wit::Context,
        path: String,
        bytes: Vec<u8>,
    ) -> Result<(), String> {
        let (dir, rel) = self.output(&path)?;
        let app = self.scope()?.app.clone();
        super::output::fits(&rel, bytes.len())?;
        self.current(&app, false)?;
        // Charged before it lands: the measure runs at most once a minute.
        super::output::charge(&app, &self.plugin, bytes.len() as u64).await?;
        blocking(move || super::output::write(&dir, &rel, &bytes)).await
    }

    async fn output_remove(&mut self, _cx: wit::Context, path: String) -> Result<(), String> {
        let (dir, rel) = self.output(&path)?;
        blocking(move || super::output::remove(&dir, &rel)).await
    }

    async fn publish(
        &mut self,
        _cx: wit::Context,
        surface: String,
        key: String,
        data: String,
    ) -> Result<(), String> {
        let app = self.scope()?.app.clone();
        self.current(&app, true)?;
        super::surfaces::publish(&app, &self.plugin, &self.workspace, &surface, &key, &data).await
    }

    async fn invalidate(&mut self, _cx: wit::Context, view: String) {
        let Ok(scope) = self.scope() else {
            return;
        };
        let app = scope.app.clone();
        if let Some(m) = self.manifest.clone() {
            super::screens::invalidate(&app, &m, &self.workspace, &view);
        }
    }

    async fn watch(&mut self, _cx: wit::Context, paths: Vec<String>) -> Result<(), String> {
        // Whether and when a path changes is what reading it would tell.
        // Clearing the set asks nothing.
        if !paths.is_empty() && self.access.files != FilesAccess::Read {
            return Err(
                "this plugin's manifest doesn't allow watching files ([access] files)".into(),
            );
        }
        let app = self.scope()?.app.clone();
        super::files::set_watch(&app, &self.plugin, &self.workspace, paths)
    }

    async fn setting_get(&mut self, _cx: wit::Context, key: String) -> Option<String> {
        let app = self.scope().ok()?.app.clone();
        let m = self.manifest.clone()?;
        super::pdata::setting(&app, &m, &self.workspace, &key)
            .await
            .map(|v| v.to_string())
    }

    async fn state_keep(
        &mut self,
        _cx: wit::Context,
        key: String,
        value: String,
    ) -> Result<(), String> {
        self.put_state(key, value, true).await
    }

    async fn roots(&mut self, _cx: wit::Context) -> String {
        let Ok(scope) = self.scope() else {
            return "{}".into();
        };
        let app = &scope.app;
        let root = crate::lock(&app.workspaces)
            .get(&self.workspace)
            .map(|w| w.root);
        let output = super::output::folder(
            &app.plugin_platform.output_root,
            &self.plugin,
            &self.workspace,
        );
        json!({
            "workspace": root.as_deref().map(chimaera_core::paths::wire_path),
            "output": chimaera_core::paths::wire_path(&output),
        })
        .to_string()
    }

    async fn job_start(&mut self, _cx: wit::Context, spec: String) -> Result<String, String> {
        let app = self.scope()?.app.clone();
        let m = self
            .manifest
            .clone()
            .ok_or_else(|| "no manifest is loaded for this instance".to_string())?;
        if m.programs.is_empty() {
            return Err(format!("{} declares no programs ([[programs]])", m.name));
        }
        super::jobs::start(&app, &m, &self.workspace, &spec).await
    }

    async fn job_status(&mut self, _cx: wit::Context, id: String) -> String {
        let Ok(scope) = self.scope() else {
            return "null".into();
        };
        match scope.app.plugin_platform.jobs.get(&id) {
            Some(job) if job.plugin == self.plugin && job.workspace == self.workspace => {
                job.json().to_string()
            }
            _ => json!({"id": id, "state": "unknown"}).to_string(),
        }
    }

    async fn job_cancel(&mut self, _cx: wit::Context, id: String) {
        let Ok(scope) = self.scope() else {
            return;
        };
        let jobs = &scope.app.plugin_platform.jobs;
        if let Some(job) = jobs.get(&id) {
            if job.plugin == self.plugin && job.workspace == self.workspace && !job.is_done() {
                super::jobs::cancel(&scope.app, &id);
            }
        }
    }

    async fn tool_state(&mut self, _cx: wit::Context, tool: String) -> String {
        let (Ok(scope), Some(m)) = (self.scope(), self.manifest.clone()) else {
            return "null".into();
        };
        let app = scope.app.clone();
        match m.tools.iter().find(|t| t.id == tool) {
            Some(decl) => super::toolchain::tool_json(&app, &m, decl)
                .await
                .to_string(),
            None => json!({"tool": tool, "declared": false, "installed": null}).to_string(),
        }
    }

    async fn web_call(&mut self, _cx: wit::Context, spec: String) -> Result<String, String> {
        let scope = self.scope()?;
        // The headless host renders the view to find its node: a render
        // that asked a page would ask a render again.
        if scope.kind == CallKind::Render {
            return Err(
                "a view's render can't call a page; call it from a tool or an action".into(),
            );
        }
        let app = scope.app.clone();
        let m = self
            .manifest
            .clone()
            .ok_or_else(|| "no manifest is loaded for this instance".to_string())?;
        self.current(&app, true)?;
        super::web_calls::start(&app, &m, &self.workspace, &spec)
    }

    async fn web_call_result(
        &mut self,
        _cx: wit::Context,
        call: String,
    ) -> Result<Option<String>, String> {
        let app = self.scope()?.app.clone();
        app.plugin_platform
            .web_calls
            .result(&self.plugin, &self.workspace, &call)
    }

    async fn reveal(&mut self, _cx: wit::Context, spec: String) -> Result<String, String> {
        let scope = self.scope()?;
        // Only an agent's own call (its tool, or that tool's resume) opens
        // a view beside it: never a hook, an event or a render.
        let session = match scope.kind {
            CallKind::Tool => scope.cx.session.clone(),
            _ => None,
        };
        let app = scope.app.clone();
        let m = self
            .manifest
            .clone()
            .ok_or_else(|| "no manifest is loaded for this instance".to_string())?;
        self.current(&app, true)?;
        super::reveal::reveal(&app, &m, &self.workspace, session.as_deref(), &spec).await
    }

    /// `tool-read`: like `package-read`, up to `packs::READ_GRANT` of host
    /// time beyond the guest's budget, except inside a view's `render`,
    /// which gets none. The manifest and workspace are the instance's own,
    /// never the guest's `cx`.
    async fn tool_read(
        &mut self,
        _cx: wit::Context,
        tool: String,
        pack: String,
        path: String,
        offset: u64,
        cap: u32,
    ) -> Result<Vec<u8>, String> {
        let scope = self.scope()?;
        let (app, render) = (scope.app.clone(), scope.kind == CallKind::Render);
        let m = self
            .manifest
            .clone()
            .ok_or_else(|| "no manifest is loaded for this instance".to_string())?;
        let ws = self.workspace.clone();
        super::still_current(&app, &m, Some(&ws))?;
        let read = super::packs::read(&app, &m, &ws, &tool, &pack, &path, offset, cap);
        // A render gets no host-time grant: a view must draw within its own
        // budget, so a read there runs on it (and is abandoned with it).
        if render {
            return read.await;
        }
        self.host_work(super::packs::READ_GRANT, read).await
    }

    /// `package-read`: up to `package::READ_GRANT` of host time beyond the
    /// guest's budget, except inside a view's `render`, which gets none.
    async fn package_read(
        &mut self,
        _cx: wit::Context,
        path: String,
        parts: Vec<String>,
        offset: u64,
        cap: u32,
    ) -> Result<wit::PackageView, String> {
        let (root, rel) = self.target(&path)?;
        let scope = self.scope()?;
        let (app, render) = (scope.app.clone(), scope.kind == CallKind::Render);
        app.plugin_platform.package.take(
            &self.plugin,
            &self.workspace,
            super::package::Kind::Read,
        )?;
        let read = super::package::read(app, root, rel, parts, offset, cap);
        // A render gets no host-time grant: a view must draw within its own
        // budget, so a read there runs on it (and is abandoned with it).
        if render {
            return read.await;
        }
        self.host_work(super::package::READ_GRANT, read).await
    }

    async fn package_write(
        &mut self,
        _cx: wit::Context,
        target: String,
        source: Option<String>,
        expect: Option<String>,
        edit: wit::PackageEdit,
    ) -> Result<wit::WriteOutcome, String> {
        let scope = self.scope()?;
        if scope.kind == CallKind::Render {
            return Err(
                "a view's render can't change files; change them from a tool or an action".into(),
            );
        }
        let app = scope.app.clone();
        let session = scope.cx.session.clone();
        let m = self
            .manifest
            .clone()
            .ok_or_else(|| "no manifest is loaded for this instance".to_string())?;
        let root = crate::lock(&app.workspaces)
            .get(&self.workspace)
            .map(|w| w.root)
            .ok_or_else(|| "this workspace is gone".to_string())?;
        let output_dir = super::output::folder(
            &app.plugin_platform.output_root,
            &self.plugin,
            &self.workspace,
        );
        let job = super::package::prepare(
            &m,
            self.access.files == FilesAccess::Read,
            root,
            output_dir,
            &self.workspace,
            session,
            &target,
            source,
            expect,
            edit,
        )?;
        self.current(&app, true)?;
        app.plugin_platform.package.take(
            &self.plugin,
            &self.workspace,
            super::package::Kind::Write,
        )?;
        let write = super::package::write(app, m, job);
        self.host_work(super::package::WRITE_GRANT, write).await
    }

    async fn held(
        &mut self,
        _cx: wit::Context,
        path: String,
    ) -> Result<Option<wit::HoldBy>, String> {
        let (root, rel) = self.hold_target(&path)?;
        let app = self.scope()?.app.clone();
        let held = blocking(move || {
            hold_path_plain(&root, &rel)?;
            Ok(super::holds::held_blocking(&app, &root, &rel))
        })
        .await?;
        Ok(held.map(super::package::hold_to_wit))
    }

    async fn watch_hold(&mut self, _cx: wit::Context, path: String) -> Result<(), String> {
        let (root, rel) = self.hold_target(&path)?;
        let app = self.scope()?.app.clone();
        let m = self
            .manifest
            .clone()
            .ok_or_else(|| "no manifest is loaded for this instance".to_string())?;
        if !m.provides.hears(super::EventKind::HoldEnded) {
            return Err(
                "watching a hold needs `hold-ended` in [provides] events (it is how the end \
                 arrives)"
                    .into(),
            );
        }
        self.current(&app, true)?;
        // As the plugin names it: `/`-separated on every platform.
        let written = rel
            .to_str()
            .map(|_| chimaera_core::paths::wire_path(&rel))
            .ok_or_else(|| format!("{}: not UTF-8", rel.display()))?;
        let held = {
            let (app, root, rel) = (app.clone(), root.clone(), rel.clone());
            blocking(move || {
                hold_path_plain(&root, &rel)?;
                Ok(super::holds::held_blocking(&app, &root, &rel))
            })
            .await?
        };
        if held.is_none() {
            return Err(format!(
                "{written} is not held now: there is nothing to wait for (ask `held` first)"
            ));
        }
        super::holds::watch(&app, &self.plugin, &self.workspace, &written)
    }
}

impl HostState {
    /// The workspace root and a checked relative path for `held` and
    /// `watch-hold`: whether a person has a file open says as much as
    /// reading it, so it needs `[access] files = "read"` or a `writes`
    /// pattern that covers the path.
    fn hold_target(&self, path: &str) -> Result<(PathBuf, PathBuf), String> {
        let scope = self.scope()?;
        let rel = relative(path)?;
        if rel.as_os_str().is_empty() {
            return Err("a hold is asked of a file".into());
        }
        let covered = self.access.files == FilesAccess::Read
            || (self.manifest.as_ref()).is_some_and(|m| {
                rel.to_str()
                    .is_some_and(|r| super::capabilities::may_write(m, r))
            });
        if !covered {
            return Err(format!(
                "{path}: asking whether a file is open needs [access] files = \"read\" or a \
                 writes pattern that covers it"
            ));
        }
        let root = crate::lock(&scope.app.workspaces)
            .get(&self.workspace)
            .map(|w| w.root)
            .ok_or_else(|| "this workspace is gone".to_string())?;
        Ok((root, rel))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `held` / `watch-hold` refuse a symlinked component in words, as a
    /// read does; a missing folder is simply not held.
    // Symlinks need privileges on Windows.
    #[cfg(unix)]
    #[test]
    fn a_hold_is_asked_of_the_path_as_written() {
        use std::os::unix::fs::symlink;
        let root = chimaera_core::test_support::temp_path(format!(
            "chimaera-holdpath-{}-{}",
            std::process::id(),
            &chimaera_core::generate_token()[..8]
        ));
        let elsewhere = root.with_extension("elsewhere");
        std::fs::create_dir_all(root.join("d")).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("a.pptx"), b"x").unwrap();
        std::fs::write(root.join("d/a.pptx"), b"x").unwrap();
        symlink(&elsewhere, root.join("link")).unwrap();
        symlink(elsewhere.join("a.pptx"), root.join("l.pptx")).unwrap();
        assert!(hold_path_plain(&root, Path::new("d/a.pptx")).is_ok());
        assert!(hold_path_plain(&root, Path::new("missing/a.pptx")).is_ok());
        for path in ["link/a.pptx", "l.pptx"] {
            let err = hold_path_plain(&root, Path::new(path)).unwrap_err();
            assert!(err.contains("is a symlink — refused"), "{path}: {err}");
        }
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&elsewhere);
    }

    #[test]
    fn paths_stay_relative() {
        assert_eq!(relative("a/./b").unwrap(), PathBuf::from("a/b"));
        assert_eq!(relative("").unwrap(), PathBuf::new());
        assert!(relative("../x").unwrap_err().contains("`..` is refused"));
        assert!(relative("a/../../x").is_err());
        assert!(relative("/etc/passwd").unwrap_err().contains("absolute"));
    }

    #[test]
    fn guest_json_is_measured_before_it_is_parsed() {
        // Over the cap and not JSON at all: the cap answers, so no parse ran.
        let flood = format!("{{\"a\":[{}", "0,".repeat(20_000));
        let err = bounded_json(&flood, EVENT_MAX).unwrap_err();
        assert!(err.starts_with("over the 16 KiB cap"), "{err}");
        assert!(bounded_json("{\"a\":1", EVENT_MAX)
            .unwrap_err()
            .starts_with("not JSON"));
        assert_eq!(bounded_json("{\"a\":1}", 7).unwrap(), json!({"a": 1}));
        assert!(bounded_json("{\"a\":1}", 6).is_err());
        // A note at its cap, fully escaped, still fits.
        let escaped = "\\u0041".repeat(timeline::TEXT_MAX);
        let note = format!("{{\"kind\":\"note\",\"to\":null,\"text\":\"{escaped}\"}}");
        assert!(bounded_json(&note, ENTRY_MAX).is_ok());
    }

    #[test]
    fn state_is_capped_per_plugin_and_workspace() {
        let mut st = PluginStates::default();
        let half = "x".repeat(STATE_CAP / 2);
        st.put("p", "w", "a", Some(half.clone()), false).unwrap();
        assert!(st.put("p", "w", "b", Some(half.clone()), false).is_err());
        st.put("p", "other", "b", Some(half.clone()), false)
            .unwrap();
        st.put("p", "w", "a", Some("1".into()), false).unwrap();
        // A durable key counts against the same cap, and changes the
        // durable set (the caller then writes it).
        assert!(st.put("p", "w", "b", Some(half), true).unwrap());
        assert_eq!(st.kept("p", "w").len(), 1);
        assert!(st.holds("p", "w"));
        assert!(!st.put("p", "w", "a", None, false).unwrap());
        assert!(st.put("p", "w", "b", None, false).unwrap());
        assert!(!st.holds("p", "w"));
        // Read back after a restart: memory wins over what was on disk.
        st.put("p", "w", "a", Some("2".into()), false).unwrap();
        st.load(
            "p",
            "w",
            [
                ("a".to_string(), "9".to_string()),
                ("c".to_string(), "3".to_string()),
            ]
            .into(),
        );
        assert_eq!(st.get("p", "w", "a").as_deref(), Some("2"));
        assert_eq!(st.get("p", "w", "c").as_deref(), Some("3"));
        st.forget_workspace("other");
        assert!(!st.holds("p", "other"));
    }
}
