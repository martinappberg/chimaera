//! Saved remote hosts: the ssh aliases this machine has connected to (or the
//! user has added), stored as JSON at `~/.chimaera/hosts.json`. This is
//! client-side state — aliases resolve through the user's ssh config
//! (`~/.ssh/config`; `%USERPROFILE%\.ssh\config` on Windows), never through
//! anything chimaera stores.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Context;
use serde::{Deserialize, Serialize};

/// Normalize user input into an ssh destination. People reasonably type
/// what they'd type in a terminal — `ssh cluster` — so a leading `ssh`
/// token is stripped (field report: the literal string went to ssh as one
/// hostname and OpenSSH answered "hostname contains invalid characters").
/// What remains must be a bare alias or `user@host`: whitespace means
/// flags/commands (those belong in ~/.ssh/config), and a leading `-` would
/// be an option injected into our own `ssh` argv.
pub fn normalize_alias(input: &str) -> anyhow::Result<String> {
    let mut alias = input.trim();
    while let Some(rest) = alias.strip_prefix("ssh ") {
        alias = rest.trim_start();
    }
    // A residual bare "ssh" means the input was only the command word.
    if alias.is_empty()
        || alias == "ssh"
        || alias.chars().any(char::is_whitespace)
        || alias.starts_with('-')
    {
        let config = ssh_config_hint();
        anyhow::bail!(
            "\"{input}\" isn't an ssh destination — use the alias from {config} \
             or user@host (e.g. \"cluster\" or \"jane@login.example.edu\"); \
             ssh options belong in {config}"
        );
    }
    Ok(alias.to_string())
}

/// Which ssh config file the user must edit — the one ssh actually reads.
fn ssh_config_hint() -> &'static str {
    if cfg!(windows) {
        "your .ssh\\config in your user profile"
    } else {
        "your ~/.ssh/config"
    }
}

/// A remembered remote host.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HostEntry {
    /// The ssh alias (as found in `~/.ssh/config`) or `user@host` spec.
    pub alias: String,
    /// Explicit binary to deploy on this host, overriding dist lookup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary: Option<PathBuf>,
    pub added_at: u64,
    #[serde(default)]
    pub last_connected_at: Option<u64>,
    /// The user allowed a chimaera daemon on this cluster's login node (the
    /// warned per-host override). Off unless set: an older build that
    /// rewrites this file drops the field, which turns the override off —
    /// the safe direction.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub login_serve: bool,
    /// The initial HPC setup has been reviewed. Older entries default to
    /// the safe cluster behavior until the user saves their choice.
    #[serde(default)]
    pub cluster_setup_complete: bool,
    /// Legacy direct-host choice, migrated to `login_serve` on load so
    /// scheduler detection remains available independently of placement.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub not_cluster: bool,
    /// The scheduler the last connect found on the host — a display hint for
    /// the home screen before the next connect re-probes. Never trusted for
    /// behavior: every connect probes afresh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduler: Option<chimaera_core::slurm::Scheduler>,
    /// How chimaera's ssh traffic to this host is carried, when the user
    /// chose (`relay`, `controlmaster`, `direct`); unset = the platform's
    /// default. A value this build does not know reads as unset: one entry
    /// written by a newer build must not make the whole list unreadable.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_transport"
    )]
    pub transport: Option<crate::TransportKind>,
}

fn lenient_transport<'de, D>(deserializer: D) -> Result<Option<crate::TransportKind>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    // Any JSON at all: a newer build may write an object or a list here.
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value
        .as_ref()
        .and_then(serde_json::Value::as_str)
        .and_then(crate::TransportKind::parse))
}

/// In-memory host list backed by a JSON file (save-on-change).
///
/// Every mutation is a locked read-modify-write: it takes an advisory lock on
/// `hosts.json.lock`, re-reads the file, applies the change, and saves — so a
/// store loaded earlier (the CLI's, or another app flight's) never writes its
/// stale copy back over a change made since (a stale save once brought back a
/// login-node override the user had turned off). The lock is shared by every
/// process that uses this type: the CLI and the native app.
pub struct HostsStore {
    path: PathBuf,
    items: Vec<HostEntry>,
    /// The file existed but could not be read or parsed. The store still
    /// serves (an empty list beats a dead home screen), but it refuses to
    /// save: one transient NFS read error on a connect must not rewrite the
    /// user's whole host list as the single alias that connect added.
    unreadable: bool,
}

/// How long a mutation waits for another writer's lock. A writer holds it
/// for one small read + write; past this the holder is wedged, and going on
/// unlocked (the old behavior) beats a hung connect.
const LOCK_WAIT: Duration = Duration::from_secs(5);

impl HostsStore {
    /// Load from the default location (`~/.chimaera/hosts.json`).
    pub fn load_default() -> Self {
        Self::load(chimaera_core::data_dir().join("hosts.json"))
    }

    /// Load the store from `path`. A missing or corrupt file yields an empty
    /// store (with a warning for the corrupt case). Aliases saved before
    /// normalization existed (e.g. a literal "ssh cluster") are healed on
    /// load; ones that stay invalid are kept as-is so the user still sees
    /// (and can delete) them — connect explains what's wrong.
    pub fn load(path: PathBuf) -> Self {
        let (items, unreadable) = read_items(&path);
        HostsStore {
            path,
            items,
            unreadable,
        }
    }

    /// All hosts, most recently connected first (never-connected last, by
    /// added order).
    pub fn list(&self) -> Vec<HostEntry> {
        let mut out = self.items.clone();
        out.sort_by_key(|h| std::cmp::Reverse(h.last_connected_at));
        out
    }

    pub fn get(&self, alias: &str) -> Option<HostEntry> {
        self.items.iter().find(|h| h.alias == alias).cloned()
    }

    /// Add `alias` (idempotent; an existing entry is returned unchanged,
    /// though a newly provided binary path replaces a missing one). Input is
    /// normalized — `ssh cluster` stores as `cluster` — and rejected with a
    /// human message when it can't be an ssh destination. Which home a
    /// connect targets is NOT stored here: dev-ness is the build's property
    /// (see `RemoteHome::current`), never a per-host choice.
    pub fn add(&mut self, alias: &str, binary: Option<PathBuf>) -> anyhow::Result<HostEntry> {
        let alias = normalize_alias(alias)?;
        self.mutate(|items| {
            if let Some(existing) = items.iter_mut().find(|h| h.alias == alias) {
                if existing.binary.is_none() && binary.is_some() {
                    existing.binary = binary;
                    return Ok((existing.clone(), true));
                }
                return Ok((existing.clone(), false));
            }
            let entry = new_entry(&alias, binary, None);
            items.push(entry.clone());
            Ok((entry, true))
        })
    }

    /// Forget `alias`. Returns whether it existed.
    pub fn remove(&mut self, alias: &str) -> anyhow::Result<bool> {
        self.mutate(|items| {
            let before = items.len();
            items.retain(|h| h.alias != alias);
            let removed = items.len() != before;
            Ok((removed, removed))
        })
    }

    /// Stamp a successful connection to `alias`, adding it if unknown, and
    /// return the stamped entry (so callers publish it without a reload).
    pub fn record_connected(&mut self, alias: &str) -> anyhow::Result<HostEntry> {
        // `connect` dials the normalized alias; stamping the raw input would
        // add a twin entry ("ssh cluster" next to "cluster").
        let alias = normalize_alias(alias)?;
        self.mutate(|items| {
            let entry = match items.iter_mut().find(|h| h.alias == alias) {
                Some(entry) => {
                    entry.last_connected_at = Some(unix_now());
                    entry.clone()
                }
                None => {
                    let entry = new_entry(&alias, None, Some(unix_now()));
                    items.push(entry.clone());
                    entry
                }
            };
            Ok((entry, true))
        })
    }

    /// Set the warned login-node override for `alias` (adding the host if
    /// unknown) and return the updated entry.
    pub fn set_login_serve(&mut self, alias: &str, on: bool) -> anyhow::Result<HostEntry> {
        let alias = normalize_alias(alias)?;
        self.mutate(|items| {
            if !items.iter().any(|h| h.alias == alias) {
                items.push(new_entry(&alias, None, None));
            }
            let entry = items
                .iter_mut()
                .find(|h| h.alias == alias)
                .expect("just added");
            entry.login_serve = on;
            entry.not_cluster = false;
            entry.cluster_setup_complete = true;
            Ok((entry.clone(), true))
        })
    }

    /// Choose how chimaera's ssh traffic to `alias` is carried (adding the
    /// host if unknown); `None` goes back to the platform's default. Also
    /// tells this process ([`crate::set_host_transport`]), so the next call
    /// to the host uses it.
    pub fn set_transport(
        &mut self,
        alias: &str,
        transport: Option<crate::TransportKind>,
    ) -> anyhow::Result<HostEntry> {
        let alias = normalize_alias(alias)?;
        let entry = self.mutate(|items| {
            if !items.iter().any(|h| h.alias == alias) {
                items.push(new_entry(&alias, None, None));
            }
            let entry = items
                .iter_mut()
                .find(|h| h.alias == alias)
                .expect("just added");
            let changed = entry.transport != transport;
            entry.transport = transport;
            Ok((entry.clone(), changed))
        })?;
        crate::set_host_transport(&alias, transport);
        Ok(entry)
    }

    /// Say `alias` is (`on`) or isn't a cluster after all (adding the host if
    /// unknown). Kept for older clients; maps to the direct-host choice.
    pub fn set_not_cluster(&mut self, alias: &str, on: bool) -> anyhow::Result<HostEntry> {
        // Compatibility for older clients: direct-host mode still records
        // the detected scheduler and keeps shared-host advice available.
        self.set_login_serve(alias, on)
    }

    /// Remember which scheduler the last connect found (a display hint).
    /// Saves only when it changed.
    pub fn record_scheduler(
        &mut self,
        alias: &str,
        scheduler: chimaera_core::slurm::Scheduler,
    ) -> anyhow::Result<Option<HostEntry>> {
        self.mutate(|items| {
            let Some(entry) = items.iter_mut().find(|h| h.alias == alias) else {
                return Ok((None, false));
            };
            let seen = scheduler.is_cluster().then_some(scheduler);
            let changed = entry.scheduler != seen;
            entry.scheduler = seen;
            Ok((Some(entry.clone()), changed))
        })
    }

    /// One locked read-modify-write. `change` gets the list as it is on disk
    /// NOW and answers `(result, changed)`; the list is saved only when it
    /// changed. The lock is released when this returns.
    fn mutate<T>(
        &mut self,
        change: impl FnOnce(&mut Vec<HostEntry>) -> anyhow::Result<(T, bool)>,
    ) -> anyhow::Result<T> {
        let _lock = lock_file(&self.path);
        let (items, unreadable) = read_items(&self.path);
        self.items = items;
        self.unreadable = unreadable;
        let (out, changed) = change(&mut self.items)?;
        if changed {
            self.save()?;
        }
        Ok(out)
    }

    /// Atomically persist the list (tmp file + rename). The tmp name is
    /// unique per writer, so even a writer that went on without the lock
    /// (see [`LOCK_WAIT`]) never renames a torn file into place — which
    /// `load` would read as corrupt: an EMPTY host list.
    fn save(&self) -> anyhow::Result<()> {
        if self.unreadable {
            anyhow::bail!(
                "refusing to overwrite {} — it could not be read on load, and saving now would replace every saved host with this session's",
                self.path.display()
            );
        }
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp = self
            .path
            .with_extension(format!("json.{}.{nanos}.tmp", std::process::id()));
        if let Err(err) = std::fs::write(&tmp, serde_json::to_vec_pretty(&self.items)?) {
            std::fs::remove_file(&tmp).ok();
            return Err(err).with_context(|| format!("failed to write {}", tmp.display()));
        }
        if let Err(err) = std::fs::rename(&tmp, &self.path) {
            std::fs::remove_file(&tmp).ok();
            return Err(err)
                .with_context(|| format!("failed to rename into {}", self.path.display()));
        }
        Ok(())
    }
}

/// A fresh entry for a normalized `alias`.
fn new_entry(alias: &str, binary: Option<PathBuf>, connected: Option<u64>) -> HostEntry {
    HostEntry {
        alias: alias.to_string(),
        binary,
        added_at: unix_now(),
        last_connected_at: connected,
        login_serve: false,
        cluster_setup_complete: false,
        not_cluster: false,
        scheduler: None,
        transport: None,
    }
}

/// The host list at `path` (healed and deduplicated), and whether the file
/// existed but could not be read.
fn read_items(path: &Path) -> (Vec<HostEntry>, bool) {
    let mut unreadable = false;
    let mut items: Vec<HostEntry> = match std::fs::read_to_string(path) {
        Ok(contents) => match serde_json::from_str(&contents) {
            Ok(items) => items,
            Err(err) => {
                tracing::warn!(path = %path.display(), %err, "corrupt hosts.json; serving an empty host list and refusing to overwrite it");
                unreadable = true;
                Vec::new()
            }
        },
        Err(err) if err.kind() == ErrorKind::NotFound => Vec::new(),
        Err(err) => {
            tracing::warn!(path = %path.display(), %err, "failed to read hosts.json; serving an empty host list and refusing to overwrite it");
            unreadable = true;
            Vec::new()
        }
    };
    for entry in &mut items {
        // The former two overrides are one connection choice now. Keep
        // the user's direct-host choice without suppressing scheduler facts.
        if entry.not_cluster || entry.login_serve {
            entry.login_serve = true;
            entry.not_cluster = false;
            entry.cluster_setup_complete = true;
        }
        if let Ok(normalized) = normalize_alias(&entry.alias) {
            entry.alias = normalized;
        }
    }
    // Keep the first of each alias. `dedup_by` only collapses *adjacent*
    // equals, but normalization can map two originally-distinct, non-
    // adjacent entries onto the same alias (e.g. "ssh cluster" + "cluster"),
    // which `dedup_by` would leave both of — so the host shows up twice and
    // a stale twin lingers in hosts.json. Retain-with-a-seen-set removes
    // duplicates at any position; `list()` re-sorts by recency anyway.
    let mut seen = std::collections::HashSet::new();
    items.retain(|entry| seen.insert(entry.alias.clone()));
    (items, unreadable)
}

/// An exclusive advisory lock on `<path>.lock`, held until the file is
/// dropped. A lock file beside the list, not the list itself: `save` renames
/// a new file over `hosts.json`, which would orphan a lock taken on the old
/// one. `None` (with a warning) when the lock can't be had within
/// [`LOCK_WAIT`] or the filesystem has no locks — the write goes on unlocked,
/// as it always did.
fn lock_file(path: &Path) -> Option<std::fs::File> {
    let lock_path = path.with_extension("json.lock");
    if let Some(parent) = lock_path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
    {
        Ok(file) => file,
        Err(err) => {
            tracing::warn!(path = %lock_path.display(), %err, "could not open the hosts.json lock; writing unlocked");
            return None;
        }
    };
    let deadline = Instant::now() + LOCK_WAIT;
    loop {
        match file.try_lock() {
            Ok(()) => return Some(file),
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(err) => {
                tracing::warn!(path = %lock_path.display(), %err, "could not lock hosts.json; writing unlocked");
                return None;
            }
        }
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_store(tag: &str) -> (HostsStore, PathBuf) {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-hosts-test-{tag}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hosts.json");
        (HostsStore::load(path.clone()), dir)
    }

    #[test]
    fn add_list_remove_round_trip() {
        let (mut store, dir) = tmp_store("round-trip");
        assert!(store.list().is_empty());

        store.add("cluster", None).unwrap();
        store.add("cluster", None).unwrap(); // idempotent
        store.add("hpc2", Some(PathBuf::from("/tmp/bin"))).unwrap();
        assert_eq!(store.list().len(), 2);

        store.record_connected("cluster").unwrap();
        let reloaded = HostsStore::load(dir.join("hosts.json"));
        let list = reloaded.list();
        assert_eq!(list[0].alias, "cluster", "connected sorts first");
        assert!(list[0].last_connected_at.is_some());
        assert_eq!(list[1].binary, Some(PathBuf::from("/tmp/bin")));

        let mut reloaded = reloaded;
        assert!(reloaded.remove("cluster").unwrap());
        assert!(!reloaded.remove("cluster").unwrap());
        assert_eq!(reloaded.list().len(), 1);

        std::fs::remove_dir_all(&dir).ok();
    }

    /// A hosts.json that exists but cannot be parsed serves an empty list —
    /// and refuses to save, so the connect that follows a transient read
    /// failure cannot rewrite the user's whole host list as one alias. The
    /// file on disk stays byte-for-byte what it was.
    #[test]
    fn unreadable_file_serves_empty_and_refuses_to_save() {
        let (_, dir) = tmp_store("unreadable");
        let path = dir.join("hosts.json");
        std::fs::write(&path, b"{ not json").unwrap();
        let mut store = HostsStore::load(path.clone());
        assert!(store.list().is_empty());
        let err = store.record_connected("cluster").unwrap_err();
        assert!(err.to_string().contains("refusing to overwrite"), "{err}");
        assert_eq!(std::fs::read(&path).unwrap(), b"{ not json");
        let tmp_files = std::fs::read_dir(&dir)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".tmp")
            })
            .count();
        assert_eq!(tmp_files, 0, "no tmp file left beside it");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A store loaded before another writer's change (the CLI's, or another
    /// connect flight's) never writes its stale copy back: each mutation
    /// re-reads under the lock. The old save-what-I-loaded brought back a
    /// login-node override the user had just turned off.
    #[test]
    fn a_stale_store_never_writes_back_over_a_newer_change() {
        let (mut first, dir) = tmp_store("stale");
        first.set_login_serve("cluster", true).unwrap();
        let mut stale = HostsStore::load(dir.join("hosts.json"));
        assert!(stale.get("cluster").unwrap().login_serve);
        first.set_login_serve("cluster", false).unwrap();
        stale.record_connected("cluster").unwrap();
        let saved = HostsStore::load(dir.join("hosts.json"))
            .get("cluster")
            .unwrap();
        assert!(!saved.login_serve, "the user's later choice stands");
        assert!(saved.last_connected_at.is_some());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Writers in parallel, each holding a store loaded before any of them
    /// wrote: every one's change lands.
    #[test]
    fn concurrent_writers_keep_every_update() {
        let (_, dir) = tmp_store("concurrent");
        let path = dir.join("hosts.json");
        let stores: Vec<HostsStore> = (0..8).map(|_| HostsStore::load(path.clone())).collect();
        let threads: Vec<_> = stores
            .into_iter()
            .enumerate()
            .map(|(i, mut store)| {
                std::thread::spawn(move || {
                    store.record_connected(&format!("host{i}")).unwrap();
                    store.set_login_serve(&format!("host{i}"), true).unwrap();
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let saved = HostsStore::load(path);
        for i in 0..8 {
            assert!(
                saved
                    .get(&format!("host{i}"))
                    .is_some_and(|h| h.login_serve),
                "host{i} lost: {:?}",
                saved.list()
            );
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn record_connected_stamps_the_normalized_alias() {
        let (mut store, dir) = tmp_store("normalized");
        store.add("cluster", None).unwrap();
        let stamped = store.record_connected("ssh cluster").unwrap();
        assert_eq!(stamped.alias, "cluster");
        assert_eq!(store.list().len(), 1, "no twin entry");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn record_connected_adds_unknown_alias() {
        let (mut store, dir) = tmp_store("record");
        store.record_connected("fresh").unwrap();
        assert_eq!(store.get("fresh").unwrap().alias, "fresh");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn cluster_setup_is_saved_and_legacy_overrides_keep_the_detected_scheduler() {
        let (mut store, dir) = tmp_store("cluster-setup");
        assert!(!store.add("cluster", None).unwrap().cluster_setup_complete);
        assert!(
            store
                .set_login_serve("cluster", false)
                .unwrap()
                .cluster_setup_complete
        );
        let saved = HostsStore::load(dir.join("hosts.json"))
            .get("cluster")
            .unwrap();
        assert!(saved.cluster_setup_complete && !saved.login_serve);
        std::fs::write(
            dir.join("hosts.json"),
            r#"[{"alias":"old","added_at":1,"not_cluster":true,"scheduler":"slurm"}]"#,
        )
        .unwrap();
        let old = HostsStore::load(dir.join("hosts.json")).get("old").unwrap();
        assert!(old.cluster_setup_complete && old.login_serve && !old.not_cluster);
        assert_eq!(old.scheduler, Some(chimaera_core::slurm::Scheduler::Slurm));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn login_serve_is_opt_in_and_persists() {
        let (mut store, dir) = tmp_store("login-serve");
        let entry = store.add("cluster", None).unwrap();
        assert!(!entry.login_serve);
        assert!(store.set_login_serve("cluster", true).unwrap().login_serve);
        store
            .record_scheduler("cluster", chimaera_core::slurm::Scheduler::Slurm)
            .unwrap();
        let reloaded = HostsStore::load(dir.join("hosts.json"));
        let e = reloaded.get("cluster").unwrap();
        assert!(e.login_serve);
        assert_eq!(e.scheduler, Some(chimaera_core::slurm::Scheduler::Slurm));
        let older = serde_json::json!([{"alias": "cluster", "added_at": 1}]);
        std::fs::write(dir.join("hosts.json"), older.to_string()).unwrap();
        assert!(
            !HostsStore::load(dir.join("hosts.json"))
                .get("cluster")
                .unwrap()
                .login_serve
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Older clients can still toggle placement without hiding the scheduler.
    #[test]
    fn legacy_not_cluster_action_uses_direct_mode_and_preserves_awareness() {
        let (mut store, dir) = tmp_store("not-cluster");
        store.set_login_serve("box", true).unwrap();
        let e = store.set_not_cluster("box", true).unwrap();
        assert!(!e.not_cluster && e.login_serve && e.cluster_setup_complete);
        let reloaded = HostsStore::load(dir.join("hosts.json"));
        assert!(reloaded.get("box").unwrap().login_serve);
        assert!(!store.set_not_cluster("box", false).unwrap().not_cluster);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Entries written by builds that persisted a per-host `dev` flag (it is
    /// now the build's property, not the host's) must still parse — serde
    /// ignores the leftover key.
    #[test]
    fn legacy_dev_flag_entries_still_parse() {
        let (_, dir) = tmp_store("legacy-dev");
        let legacy = serde_json::json!([{"alias": "old", "added_at": 1, "dev": true}]);
        std::fs::write(dir.join("hosts.json"), legacy.to_string()).unwrap();
        let legacy_store = HostsStore::load(dir.join("hosts.json"));
        assert_eq!(legacy_store.get("old").unwrap().alias, "old");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Normalization can map two originally-distinct, NON-ADJACENT stored
    /// entries onto the same alias; `load` must keep only one. The old
    /// adjacency-only `dedup_by` left both, so the host showed up twice.
    #[test]
    fn load_dedups_non_adjacent_aliases_after_heal() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-hosts-test-nonadj-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hosts.json");
        // "ssh cluster" heals to "cluster", colliding with the last entry —
        // which is NOT adjacent to it.
        let json = r#"[
            {"alias":"ssh cluster","added_at":1},
            {"alias":"gpu-box","added_at":2},
            {"alias":"cluster","added_at":3}
        ]"#;
        std::fs::write(&path, json).unwrap();
        let store = HostsStore::load(path);
        let aliases: Vec<String> = store.list().into_iter().map(|h| h.alias).collect();
        assert_eq!(
            aliases.iter().filter(|a| a.as_str() == "cluster").count(),
            1,
            "healed non-adjacent duplicate must be removed: {aliases:?}"
        );
        assert_eq!(store.list().len(), 2);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Terminal muscle memory types `ssh <alias>`; the prefix is stripped,
    /// while flags/whitespace/option-shaped input fail with a human message.
    #[test]
    fn normalize_alias_strips_ssh_prefix_and_rejects_junk() {
        assert_eq!(normalize_alias("cluster").unwrap(), "cluster");
        assert_eq!(normalize_alias("ssh cluster").unwrap(), "cluster");
        assert_eq!(
            normalize_alias("  ssh   jane@login.example.edu ").unwrap(),
            "jane@login.example.edu"
        );
        for bad in [
            "",
            "   ",
            "ssh ",
            "ssh -p 22 host",
            "host uname",
            "-oProxyCommand=x",
        ] {
            let err = normalize_alias(bad).unwrap_err().to_string();
            assert!(err.contains("config"), "{bad:?}: {err}");
        }
    }

    /// Entries saved before validation existed ("ssh cluster" verbatim)
    /// heal on load; duplicates collapse.
    #[test]
    fn load_heals_legacy_ssh_prefixed_aliases() {
        let (mut store, dir) = tmp_store("heal");
        store.add("clean", None).unwrap();
        // Simulate a pre-normalization file by writing entries directly.
        let raw = serde_json::json!([
            {"alias": "ssh cluster", "added_at": 1},
            {"alias": "cluster", "added_at": 2},
            {"alias": "clean", "added_at": 3},
        ]);
        std::fs::write(dir.join("hosts.json"), raw.to_string()).unwrap();
        let healed = HostsStore::load(dir.join("hosts.json"));
        let aliases: Vec<String> = healed.list().into_iter().map(|h| h.alias).collect();
        assert!(aliases.contains(&"cluster".to_string()), "{aliases:?}");
        assert!(
            !aliases.iter().any(|a| a.starts_with("ssh ")),
            "{aliases:?}"
        );
        assert_eq!(aliases.iter().filter(|a| *a == "cluster").count(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }
}
