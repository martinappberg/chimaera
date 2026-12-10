//! Files a person has open elsewhere ("held"), and the plugins waiting for
//! one to be let go. `package-write` refuses to write over a held file
//! unless told to (contract decision 8); `held` and `watch-hold` ask here.
//!
//! A file is held when:
//! - **App:** the native app registered it (`POST /api/v1/fs/hold`): a
//!   remote deck it has open in PowerPoint on the person's own computer. The
//!   owner file then lives on that computer, so only the app can say so. The
//!   registry is in memory, at most [`APP_MAX`] paths, each kept
//!   [`APP_TTL`] past its last refresh (the app refreshes every 30 s). A
//!   restart forgets it; the app's next refresh registers it again.
//! - **Office:** an office owner file `~$<name>` sits beside it. Measured
//!   with PowerPoint 16 on macOS (2026-11-28, 14 decks):
//!   - the owner file is always `~$` + the FULL file name (no truncation at
//!     any length, unlike Word), for ASCII, spaces, CJK and emoji alike;
//!   - PowerPoint writes that name decomposed (NFD) even when the deck's name
//!     is composed (NFC). A `stat` by path finds it on a
//!     normalization-insensitive filesystem (APFS); Linux filesystems compare
//!     bytes, so a non-ASCII name that misses by path is looked for again
//!     in a listing compared after NFC-normalizing both sides;
//!   - when `~$` + name would pass 255 bytes (a name of 254 bytes or more)
//!     PowerPoint opens the deck with NO owner file: such a hold cannot be
//!     seen from the host at all.
//!
//!   PowerPoint on Windows is assumed to name its owner file the same way;
//!   that has not been measured, and neither has whether Windows PowerPoint's
//!   sharing mode lets a write rename over a deck it has open.
//!
//!   The owner file holds the person's name: it is only ever stat'ed, never
//!   read, and nothing about it reaches a plugin but "office".
//!
//! A plugin's path is walked beneath the workspace root one component at a
//! time, never following a link (`held_blocking`), and the owner file is
//! stat'ed and listed through that folder's descriptor: a symlink anywhere
//! in the path is "not held".
//!
//! `watch` asks for `hold-ended` once a held path is let go. One worker,
//! started by the first watch, checks the watched paths every
//! [`CHECK_EVERY`] off the reactor, and sleeps on a `Notify` while nothing is
//! watched (an idle daemon does no work here). A release through the route
//! wakes it at once.
//!
//! What this does not see, and what it costs:
//! - A deck open in LibreOffice (its lock file is `.~lock.<name>#`) or in
//!   Keynote is not seen as held; neither is a Word or Excel document, which
//!   is why `capabilities::WRITE_EXTENSIONS` names only PowerPoint's kinds.
//! - A stale owner file, left by a PowerPoint that crashed or a disk that
//!   was unplugged, keeps its deck held (a write needs `over-hold`) and its
//!   watches alive until the person deletes it or opens and closes the deck.
//!   Each live watch costs a pass every [`CHECK_EVERY`]: at most
//!   [`WATCH_MAX`] watches daemon-wide, each a folder walk plus one or two
//!   `stat`s (a listing of up to `LIST_MAX` entries for a non-ASCII name),
//!   all on one blocking thread under one `fs::FILESYSTEM_WORK` permit.
//! - The hold is a courtesy, not the guard: what keeps a person's saved
//!   work from being overwritten is `package-write`'s hash check against the
//!   version the plugin read (`expect`), which holds whether or not a hold
//!   was seen.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::json;
use unicode_normalization::UnicodeNormalization;

use crate::AppState;

/// Paths the app may hold at once (it keeps at most 32 round trips).
pub(crate) const APP_MAX: usize = 64;
/// How long an app hold lasts past its last refresh.
pub(crate) const APP_TTL: Duration = Duration::from_secs(120);
/// Watches per (plugin, workspace).
pub(crate) const WATCH_PER_PLUGIN: usize = 16;
/// Watches daemon-wide.
pub(crate) const WATCH_MAX: usize = 256;
/// Directory entries read looking for a differently-normalized owner file.
const LIST_MAX: usize = 4096;
/// A name this long has no owner file: `~$` + it passes `NAME_MAX` (255).
const OWNER_NAME_MAX: usize = 254;
/// What the app opens in an office app from another host
/// (`chimaera-app` `office.rs` `REMOTE_EXTENSIONS`).
const APP_EXTENSIONS: &[&str] = &["pptx", "ppsx", "potx"];
const PATH_MAX: usize = 4096;
#[cfg(not(test))]
const CHECK_EVERY: Duration = Duration::from_secs(2);
#[cfg(test)]
const CHECK_EVERY: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HoldBy {
    Office,
    App,
}

impl HoldBy {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            HoldBy::Office => "office",
            HoldBy::App => "app",
        }
    }
}

/// (plugin, workspace, workspace-relative path).
type WatchKey = (String, String, String);

#[derive(Default)]
pub(crate) struct Holds {
    inner: Mutex<Inner>,
    wake: Arc<tokio::sync::Notify>,
    worker: AtomicBool,
    /// Tests only: treat every watched plugin as active (a real activation
    /// needs an installed plugin build).
    #[cfg(test)]
    pub(crate) assume_active: AtomicBool,
    /// Tests only: every `deliver`, in order.
    #[cfg(test)]
    pub(crate) delivered: Mutex<Vec<WatchKey>>,
}

#[derive(Default)]
struct Inner {
    /// App holds: canonical host path → when the hold lapses.
    app: HashMap<PathBuf, Instant>,
    watches: HashSet<WatchKey>,
}

impl Inner {
    fn prune(&mut self, now: Instant) {
        self.app.retain(|_, until| *until > now);
    }

    /// Register or refresh `path`; a new path past the cap is refused.
    fn hold(&mut self, path: PathBuf, now: Instant) -> Result<(), String> {
        self.prune(now);
        if !self.app.contains_key(&path) && self.app.len() >= APP_MAX {
            return Err(format!(
                "{APP_MAX} files are already held open on this host: close one first"
            ));
        }
        self.app.insert(path, now + APP_TTL);
        Ok(())
    }

    fn release(&mut self, path: &Path) -> bool {
        self.app.remove(path).is_some()
    }

    fn app_held(&mut self, path: &Path, now: Instant) -> bool {
        self.prune(now);
        self.app.contains_key(path)
    }

    fn add_watch(&mut self, key: WatchKey) -> Result<(), String> {
        if self.watches.contains(&key) {
            return Ok(());
        }
        let mine = self
            .watches
            .iter()
            .filter(|(p, w, _)| *p == key.0 && *w == key.1)
            .count();
        if mine >= WATCH_PER_PLUGIN {
            return Err(format!(
                "a plugin waits for at most {WATCH_PER_PLUGIN} files per workspace"
            ));
        }
        if self.watches.len() >= WATCH_MAX {
            return Err(format!(
                "this host already waits for {WATCH_MAX} files to be closed: try again later"
            ));
        }
        self.watches.insert(key);
        Ok(())
    }
}

// --- owner files -----------------------------------------------------------------

/// Whether an office app's owner file (`~$<name>`, a regular file) sits in
/// `dir` beside `name`. Blocking fs, all of it relative to `dir`'s
/// descriptor and never following a link. Never reads the owner file.
pub(crate) fn owner_file(dir: &std::fs::File, name: &OsStr) -> bool {
    if at::name_len(name) >= OWNER_NAME_MAX {
        // PowerPoint cannot create one: this hold is undetectable.
        return false;
    }
    let regular = |owner: &OsStr| at::kind(dir, owner) == Some(at::Kind::File);
    let mut owner = OsString::from("~$");
    owner.push(name);
    if regular(owner.as_os_str()) {
        return true;
    }
    if name.is_ascii() {
        return false;
    }
    // A byte-comparing filesystem: the owner file's name may be the other
    // normalization form of the deck's.
    let Some(name) = name.to_str() else {
        return false;
    };
    let want: String = format!("~${name}").nfc().collect();
    at::names(dir, LIST_MAX).iter().any(|found| {
        let Some(found) = found.to_str() else {
            return false;
        };
        found.starts_with("~$") && found.nfc().eq(want.chars()) && regular(OsStr::new(found))
    })
}

/// What the owner-file and hold checks ask of a folder's handle, never
/// following a link: POSIX `*at` calls on Unix, cap-std on Windows (where
/// PowerPoint writes the same `~$<name>` owner file).
pub(crate) mod at {
    use std::ffi::{OsStr, OsString};
    use std::fs::File;

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub(crate) enum Kind {
        File,
        Link,
        Other,
    }

    /// A name's length as the filesystem limits it: bytes on Unix, UTF-16
    /// units on Windows.
    pub(crate) fn name_len(name: &OsStr) -> usize {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            name.as_bytes().len()
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            name.encode_wide().count()
        }
    }

    /// What `name` in `dir` is, the link itself rather than its target;
    /// None when it isn't there.
    #[cfg(unix)]
    pub(crate) fn kind(dir: &File, name: &OsStr) -> Option<Kind> {
        use rustix::fs::{AtFlags, FileType};
        let st = rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW).ok()?;
        Some(match FileType::from_raw_mode(st.st_mode) {
            FileType::RegularFile => Kind::File,
            FileType::Symlink => Kind::Link,
            _ => Kind::Other,
        })
    }

    #[cfg(windows)]
    pub(crate) fn kind(dir: &File, name: &OsStr) -> Option<Kind> {
        let meta = crate::download::cap_dir(dir)
            .ok()?
            .symlink_metadata(name)
            .ok()?;
        let ty = meta.file_type();
        Some(if ty.is_symlink() {
            Kind::Link
        } else if ty.is_file() {
            Kind::File
        } else {
            Kind::Other
        })
    }

    /// Up to `max` of the names in `dir` (empty when it can't be listed).
    #[cfg(unix)]
    pub(crate) fn names(dir: &File, max: usize) -> Vec<OsString> {
        use std::os::unix::ffi::OsStrExt;
        let Ok(entries) = rustix::fs::Dir::read_from(dir) else {
            return Vec::new();
        };
        entries
            .take(max)
            .filter_map(Result::ok)
            .map(|e| OsStr::from_bytes(e.file_name().to_bytes()).to_os_string())
            .collect()
    }

    #[cfg(windows)]
    pub(crate) fn names(dir: &File, max: usize) -> Vec<OsString> {
        let Ok(entries) = crate::download::cap_dir(dir).and_then(|d| d.entries()) else {
            return Vec::new();
        };
        entries
            .take(max)
            .filter_map(Result::ok)
            .map(|e| e.file_name())
            .collect()
    }
}

// --- the seams ---------------------------------------------------------------------

/// Who holds `root/rel` now, if anyone. Blocking fs: call inside
/// `spawn_blocking`. An app hold wins over an owner file.
///
/// `rel` is walked beneath `root` one component at a time with
/// `O_NOFOLLOW` (`download::open_beneath`), as every other plugin path is:
/// a symlink anywhere in it (the file's own name included) answers "not
/// held" for both halves, so a link out of the workspace cannot tell a
/// plugin whether `~$<name>` exists, or a deck is open, somewhere else.
/// `hostfns::hold_target` refuses such a path in words before it gets here;
/// this holds without it.
pub(crate) fn held_blocking(app: &AppState, root: &Path, rel: &Path) -> Option<HoldBy> {
    let name = rel.file_name()?;
    if !rel.components().all(|c| matches!(c, Component::Normal(_))) {
        return None;
    }
    let root_dir = crate::download::open_dir_path(root).ok()?;
    let parent = rel.parent().unwrap_or(Path::new(""));
    let dir =
        crate::download::open_beneath(&root_dir, parent, crate::download::Beneath::Dir).ok()?;
    // The file itself may be missing (nothing holds it then but a stale
    // registration), never a link.
    if at::kind(&dir, name) == Some(at::Kind::Link) {
        return None;
    }
    if app_held(&app.plugin_platform.holds, &root.join(rel)) {
        return Some(HoldBy::App);
    }
    owner_file(&dir, name).then_some(HoldBy::Office)
}

fn app_held(holds: &Holds, path: &Path) -> bool {
    {
        let mut inner = crate::lock(&holds.inner);
        inner.prune(Instant::now());
        if inner.app.is_empty() {
            return false;
        }
    }
    // The app names the path as its window does: compare canonical forms.
    let canonical = chimaera_core::paths::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut inner = crate::lock(&holds.inner);
    let now = Instant::now();
    inner.app_held(&canonical, now) || inner.app_held(path, now)
}

/// Wait for `rel` in `ws` to stop being held, then deliver `hold-ended` to
/// `plugin` once. The caller has checked access and that it is held now.
pub(crate) fn watch(app: &Arc<AppState>, plugin: &str, ws: &str, rel: &str) -> Result<(), String> {
    let holds = &app.plugin_platform.holds;
    crate::lock(&holds.inner).add_watch((plugin.to_string(), ws.to_string(), rel.to_string()))?;
    spawn_worker(app);
    holds.wake.notify_one();
    Ok(())
}

pub(crate) fn forget_plugin(app: &AppState, plugin: &str) {
    crate::lock(&app.plugin_platform.holds.inner)
        .watches
        .retain(|(p, _, _)| p != plugin);
}

pub(crate) fn forget_workspace(app: &AppState, ws: &str) {
    crate::lock(&app.plugin_platform.holds.inner)
        .watches
        .retain(|(_, w, _)| w != ws);
}

/// The watched path stopped being held: tell its plugin, when its manifest
/// declares `hold-ended` and it is still active in the workspace. Spawned:
/// the worker's pass never waits on a guest call.
fn deliver(state: &Arc<AppState>, plugin: &str, ws: &str, rel: &str) {
    #[cfg(test)]
    crate::lock(&state.plugin_platform.holds.delivered).push((
        plugin.to_string(),
        ws.to_string(),
        rel.to_string(),
    ));
    let Some(m) = super::manifest(state, plugin) else {
        return;
    };
    if !m.provides.hears(super::EventKind::HoldEnded) {
        return;
    }
    let (state, ws, rel) = (state.clone(), ws.to_string(), rel.to_string());
    tokio::spawn(async move {
        if super::active(&state, &ws)
            .await
            .iter()
            .any(|a| a.id == m.id)
        {
            state
                .plugin_runtime
                .on_event(
                    &state,
                    &m,
                    &ws,
                    None,
                    super::runtime::wit::Event::HoldEnded(rel),
                )
                .await;
        }
    });
}

// --- the worker -------------------------------------------------------------------

/// Started by the first watch, once per state; idle on a `Notify` while
/// nothing is watched, and gone with the state (it holds it only for a pass).
fn spawn_worker(state: &Arc<AppState>) {
    let holds = &state.plugin_platform.holds;
    if holds.worker.load(Ordering::SeqCst) {
        return;
    }
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    if holds.worker.swap(true, Ordering::SeqCst) {
        return;
    }
    let weak = Arc::downgrade(state);
    runtime.spawn(async move {
        loop {
            let Some(state) = weak.upgrade() else {
                return;
            };
            let wake = state.plugin_platform.holds.wake.clone();
            let more = check(&state).await;
            drop(state);
            if more {
                tokio::select! {
                    () = wake.notified() => {}
                    () = tokio::time::sleep(CHECK_EVERY) => {}
                }
            } else {
                wake.notified().await;
            }
        }
    });
}

/// One pass: drop watches whose workspace or plugin is gone, deliver those
/// no longer held. Whether any watch remains.
async fn check(state: &Arc<AppState>) -> bool {
    let watches: Vec<WatchKey> = {
        let mut inner = crate::lock(&state.plugin_platform.holds.inner);
        inner.prune(Instant::now());
        inner.watches.iter().cloned().collect()
    };
    if watches.is_empty() {
        return false;
    }
    let pairs: HashSet<(String, String)> = watches
        .iter()
        .map(|(p, w, _)| (p.clone(), w.clone()))
        .collect();
    let mut roots: HashMap<String, PathBuf> = HashMap::new();
    let mut live: HashSet<(String, String)> = HashSet::new();
    for (plugin, ws) in pairs {
        let root = match roots.get(&ws) {
            Some(root) => Some(root.clone()),
            None => crate::lock(&state.workspaces).get(&ws).map(|w| w.root),
        };
        let Some(root) = root else { continue };
        roots.insert(ws.clone(), root);
        if is_active(state, &plugin, &ws).await {
            live.insert((plugin, ws));
        }
    }
    let mut work = Vec::new();
    {
        let mut inner = crate::lock(&state.plugin_platform.holds.inner);
        for key in watches {
            if live.contains(&(key.0.clone(), key.1.clone())) {
                work.push((roots[&key.1].clone(), key));
            } else {
                inner.watches.remove(&key);
            }
        }
    }
    if !work.is_empty() {
        let Ok(permit) = crate::fs::FILESYSTEM_WORK.acquire().await else {
            return true;
        };
        let held_state = state.clone();
        let ended = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            work.into_iter()
                .filter(|(root, key)| held_blocking(&held_state, root, Path::new(&key.2)).is_none())
                .map(|(_, key)| key)
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default();
        for key in ended {
            let removed = crate::lock(&state.plugin_platform.holds.inner)
                .watches
                .remove(&key);
            if removed {
                deliver(state, &key.0, &key.1, &key.2);
            }
        }
    }
    !crate::lock(&state.plugin_platform.holds.inner)
        .watches
        .is_empty()
}

async fn is_active(state: &Arc<AppState>, plugin: &str, ws: &str) -> bool {
    #[cfg(test)]
    if state
        .plugin_platform
        .holds
        .assume_active
        .load(Ordering::SeqCst)
    {
        return true;
    }
    super::active(state, ws)
        .await
        .iter()
        .any(|m| m.id == plugin)
}

// --- the route ----------------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct HoldBody {
    path: String,
    held: bool,
}

fn refuse(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"error": message}))).into_response()
}

/// POST /api/v1/fs/hold `{path, held}` → 204: the native app has `path` (on
/// this host) open in an office app on the person's computer, or no longer.
/// A refresh is the same call; a hold lapses [`APP_TTL`] after the last one.
/// Never answers 404: the app reads a 404 as "an older daemon without this
/// route" and stops asking.
pub(crate) async fn hold_route(
    State(state): State<Arc<AppState>>,
    Json(body): Json<HoldBody>,
) -> Response {
    let path = body.path;
    if !Path::new(&path).is_absolute() || path.len() > PATH_MAX || path.contains('\0') {
        return refuse(StatusCode::BAD_REQUEST, "not an absolute path on this host");
    }
    let ext = Path::new(&path)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    if !ext.is_some_and(|e| APP_EXTENSIONS.contains(&e.as_str())) {
        return refuse(
            StatusCode::BAD_REQUEST,
            "only decks opened in PowerPoint are held",
        );
    }
    let held = body.held;
    let raw = PathBuf::from(&path);
    // File work like any other: on a stalled mount the app's refresh every
    // 30 s would otherwise pile up blocked threads.
    let Ok(permit) = crate::fs::FILESYSTEM_WORK.acquire().await else {
        return refuse(
            StatusCode::SERVICE_UNAVAILABLE,
            "the filesystem limiter is closed",
        );
    };
    let looked = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let file = std::fs::metadata(&raw).is_ok_and(|m| m.is_file());
        let canonical = chimaera_core::paths::canonicalize(&raw).ok();
        (raw, file, canonical)
    })
    .await;
    let Ok((raw, file, canonical)) = looked else {
        return refuse(StatusCode::INTERNAL_SERVER_ERROR, "couldn't look at it");
    };
    let holds = &state.plugin_platform.holds;
    if held {
        let (true, Some(canonical)) = (file, canonical) else {
            return refuse(StatusCode::BAD_REQUEST, "not a file on this host");
        };
        if let Err(message) = crate::lock(&holds.inner).hold(canonical, Instant::now()) {
            return refuse(StatusCode::TOO_MANY_REQUESTS, &message);
        }
    } else {
        let released = {
            let mut inner = crate::lock(&holds.inner);
            let by_name = canonical.is_some_and(|c| inner.release(&c));
            inner.release(&raw) || by_name
        };
        if released {
            holds.wake.notify_one();
        }
    }
    StatusCode::NO_CONTENT.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `owner_file` as `held_blocking` calls it: the deck's folder open,
    /// its name.
    fn owner(deck: &Path) -> bool {
        let dir = crate::download::open_dir_path(deck.parent().unwrap()).unwrap();
        owner_file(&dir, deck.file_name().unwrap())
    }

    fn dir(label: &str) -> PathBuf {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-holds-{label}-{}",
            &chimaera_core::generate_token()[..12]
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn an_owner_file_beside_the_deck_holds_it() {
        let d = dir("ascii");
        let deck = d.join("talk.pptx");
        std::fs::write(&deck, b"x").unwrap();
        assert!(!owner(&deck));
        std::fs::write(d.join("~$talk.pptx"), b"Person Name").unwrap();
        assert!(owner(&deck));
        // Another deck's owner file is not this one's.
        assert!(!owner(&d.join("other.pptx")));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_decomposed_owner_file_holds_a_composed_name() {
        let d = dir("nfd");
        // "Präsentation.pptx" composed (U+00E4), the owner file decomposed
        // (a + U+0308), written by bytes as PowerPoint does.
        let composed = "Pr\u{e4}sentation.pptx";
        let deck = d.join(composed);
        std::fs::write(&deck, b"x").unwrap();
        assert!(!owner(&deck));
        let owner_name = std::ffi::OsStr::new("~$Pra\u{308}sentation.pptx");
        std::fs::write(d.join(owner_name), b"Person Name").unwrap();
        assert!(owner(&deck), "found by path or by listing");
        // And the other way round: a decomposed deck, a composed owner.
        let d2 = dir("nfd2");
        let deck = d2.join("Pra\u{308}sentation.pptx");
        std::fs::write(d2.join("~$Pr\u{e4}sentation.pptx"), b"Person Name").unwrap();
        assert!(owner(&deck));
        let _ = std::fs::remove_dir_all(d);
        let _ = std::fs::remove_dir_all(d2);
    }

    #[test]
    fn only_a_regular_file_is_an_owner_file() {
        let d = dir("kinds");
        let deck = d.join("x.pptx");
        std::fs::create_dir(d.join("~$x.pptx")).unwrap();
        assert!(!owner(&deck), "a directory");
        // A symlink needs privileges on Windows.
        #[cfg(unix)]
        {
            let deck = d.join("y.pptx");
            std::fs::write(d.join("target"), b"x").unwrap();
            std::os::unix::fs::symlink(d.join("target"), d.join("~$y.pptx")).unwrap();
            assert!(!owner(&deck), "a symlink");
        }
        // Non-ASCII names go through the listing too: the same rules.
        let deck = d.join("\u{e9}.pptx");
        std::fs::create_dir(d.join("~$e\u{301}.pptx")).unwrap();
        assert!(!owner(&deck));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_name_too_long_for_an_owner_file_is_never_held() {
        let d = dir("long");
        let name = format!("{}.pptx", "a".repeat(OWNER_NAME_MAX - 5));
        assert_eq!(name.len(), OWNER_NAME_MAX);
        assert!(!owner(&d.join(name)));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn app_holds_are_capped_lapse_and_release() {
        let mut inner = Inner::default();
        let now = Instant::now();
        for n in 0..APP_MAX {
            inner
                .hold(PathBuf::from(format!("/d/{n}.pptx")), now)
                .unwrap();
        }
        let over = inner.hold(PathBuf::from("/d/over.pptx"), now).unwrap_err();
        assert!(over.contains("close one"), "{over}");
        // A refresh is not an addition.
        inner.hold(PathBuf::from("/d/3.pptx"), now).unwrap();
        assert!(inner.app_held(Path::new("/d/3.pptx"), now));
        // Released: gone, and room again.
        assert!(inner.release(Path::new("/d/3.pptx")));
        assert!(!inner.release(Path::new("/d/3.pptx")));
        assert!(!inner.app_held(Path::new("/d/3.pptx"), now));
        inner.hold(PathBuf::from("/d/over.pptx"), now).unwrap();
        // A refresh moves the lapse; an unrefreshed hold lapses.
        let later = now + APP_TTL - Duration::from_secs(1);
        inner.hold(PathBuf::from("/d/0.pptx"), later).unwrap();
        let after = now + APP_TTL + Duration::from_secs(1);
        assert!(inner.app_held(Path::new("/d/0.pptx"), after));
        assert!(!inner.app_held(Path::new("/d/1.pptx"), after));
        assert_eq!(inner.app.len(), 1, "lapsed holds are dropped on read");
    }

    #[test]
    fn watches_are_capped_per_plugin_and_in_all() {
        let mut inner = Inner::default();
        let key = |p: &str, w: &str, n: usize| (p.to_string(), w.to_string(), format!("{n}.pptx"));
        for n in 0..WATCH_PER_PLUGIN {
            inner.add_watch(key("p", "w", n)).unwrap();
        }
        // The same path again is not another watch.
        inner.add_watch(key("p", "w", 0)).unwrap();
        let mine = inner.add_watch(key("p", "w", 99)).unwrap_err();
        assert!(mine.contains("per workspace"), "{mine}");
        // Another workspace or plugin has its own share…
        inner.add_watch(key("p", "w2", 0)).unwrap();
        inner.add_watch(key("q", "w", 0)).unwrap();
        // …until the daemon-wide cap.
        let mut n = 0;
        while inner.watches.len() < WATCH_MAX {
            inner.add_watch(key(&format!("x{n}"), "w", 0)).unwrap();
            n += 1;
        }
        let all = inner.add_watch(key("late", "w", 0)).unwrap_err();
        assert!(all.contains("try again later"), "{all}");
    }
}
