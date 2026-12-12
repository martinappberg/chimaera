//! Keep the activated agent package; defer reclamation while a session can
//! still resolve companions from an older package. Locks live on the shared
//! filesystem, so workspace daemons on different cluster nodes cooperate.

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;

use crate::agents::AgentKind;
use crate::AppState;

const ENTRY_LIMIT: usize = 1024;

fn open_lock(root: &Path, name: &str) -> std::io::Result<File> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.join(name))
}

/// Plain terminals also protect installed packages: agents started by typing
/// into a shell must not lose companions during an update in another window.
/// Holding every kind for a plain shell is conservative and uses a fixed small
/// set of locks. Failed preparation/spawn drops the guards without a registry row.
pub(crate) struct Usage(Vec<(PathBuf, AgentKind, LeaseLock)>);

/// A held flock (usage lease, removal guard, or the install lock —
/// `runtimes::InstallLock` is this type). A fork inherits the same open file
/// description until exec, so closing our descriptor alone would leave the
/// lock held by that unrelated child; an explicit unlock ends it at once.
#[derive(Debug)]
pub(crate) struct LeaseLock(pub(crate) File);
impl Drop for LeaseLock {
    fn drop(&mut self) {
        if let Err(error) = self.0.unlock() {
            tracing::warn!(%error, "agent lock release deferred until descriptor close");
        }
    }
}

pub(crate) async fn acquire(
    state: &AppState,
    agent: Option<AgentKind>,
    mut executables: Vec<PathBuf>,
) -> anyhow::Result<(Usage, Vec<PathBuf>)> {
    let mut roots = vec![state.managed_root.clone()];
    roots.extend(state.legacy_managed_root.clone());
    tokio::task::spawn_blocking(move || {
        let mut locks = Vec::new();
        for root in roots {
            std::fs::create_dir_all(&root)?;
            // Never std's own: on Windows that answers a `\\?\` path, which
            // would become the spawned program's argv[0].
            let canonical_root = chimaera_core::paths::canonicalize(&root)?;
            for kind in AgentKind::ALL {
                if agent.is_some_and(|agent| agent != kind) {
                    continue;
                }
                let file = open_lock(&root, &format!(".{}.use", kind.as_str()))
                    .with_context(|| format!("Cannot protect agent files in {}", root.display()))?;
                file.try_lock_shared()
                    .map_err(std::io::Error::from)
                    .context("Agent storage is being cleaned up. Try again in a moment")?;
                let file = LeaseLock(file);
                if agent.is_none() {
                    locks.push((root.clone(), kind, file));
                    continue;
                }
                // Pin argv to the same package whose lease we acquire. An
                // activation pointer may change before the child executes.
                for executable in &mut executables {
                    let resolved = match chimaera_core::paths::canonicalize(&*executable) {
                        Ok(path) => path,
                        Err(error) if executable.starts_with(&root) => return Err(error.into()),
                        Err(_) => continue,
                    };
                    let Ok(relative) = resolved.strip_prefix(canonical_root.join(kind.as_str()))
                    else {
                        continue;
                    };
                    let Some(Component::Normal(version)) = relative.components().next() else {
                        continue;
                    };
                    let Some(version) = version.to_str().filter(|version| valid_version(version))
                    else {
                        continue;
                    };
                    let lease = open_lock(&root, &format!(".{}-{version}.use", kind.as_str()))?;
                    lease.try_lock_shared().map_err(std::io::Error::from)?;
                    locks.push((root.clone(), kind, LeaseLock(lease)));
                    *executable = resolved;
                }
            }
        }
        Ok((Usage(locks), executables))
    })
    .await?
}

/// Whether session `id` may still run from the packages its spawn leased: a
/// terminal, a chat with a process (or one still stopping), or a view
/// switch in between. A sleeping chat runs nothing: its lease goes, and the
/// wake leases the package it then starts from (`chat::sleep`), so a chat
/// that sleeps and wakes holds one watch, not one per wake.
pub(crate) fn in_use(state: &AppState, id: &str) -> bool {
    state.sessions.get(id).is_some()
        || state
            .chat
            .get(id)
            .is_some_and(|info| info.has_process() || state.chat.is_stopping(id))
        || crate::lock(&state.chat_switching).contains_key(id)
}

pub(crate) fn watch(state: Arc<AppState>, id: String, usage: Usage) {
    if usage.0.is_empty() {
        return;
    }
    tokio::spawn(async move {
        while in_use(&state, &id) {
            tokio::time::sleep(crate::agents::poll_interval()).await;
        }
        // Registry removal can precede the driver's polite shutdown + kill
        // grace. Keep companions through that teardown too.
        tokio::time::sleep(chimaera_agent::driver::KILL_GRACE + std::time::Duration::from_secs(2))
            .await;
        let roots: Vec<_> = usage
            .0
            .iter()
            .map(|(root, kind, _)| (root.clone(), *kind))
            .collect();
        drop(usage);
        if !state.stopping.load(std::sync::atomic::Ordering::Relaxed) {
            let _ = tokio::task::spawn_blocking(move || {
                for (root, kind) in roots {
                    cleanup(&root, kind);
                }
            })
            .await;
        }
    });
}

pub(crate) fn boot(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut restored = state.restored.subscribe();
        if restored.wait_for(|done| *done).await.is_err() {
            return;
        }
        let root = state.managed_root.clone();
        let _ = tokio::task::spawn_blocking(move || {
            // An uninstall's leftover whole-agent folder, which a cleanup of
            // the agent's own folder never sees.
            crate::runtimes::activation::sweep_gone_root(&root, None);
            for kind in AgentKind::ALL {
                cleanup(&root, kind);
            }
        })
        .await;
    });
}

fn cleanup(root: &Path, kind: AgentKind) {
    if !root.join(kind.as_str()).is_dir() {
        return;
    }
    // Same lock as install/update/remove: never sweep a package being staged
    // or activated, and never unlink the lock file itself.
    let result = (|| -> anyhow::Result<()> {
        let install = open_lock(root, &format!(".{}.lock", kind.as_str()))?;
        if install.try_lock().is_err() {
            return Ok(());
        }
        let _install = LeaseLock(install);
        prune_locked(root, kind)
    })();
    if let Err(error) = result {
        tracing::warn!(%error, agent = kind.as_str(), "agent storage cleanup deferred");
    }
}

/// Caller holds the install lock. Take the broad lock first to exclude new
/// sessions while checking every package lease, and retain all guards through
/// removal. None means a terminal, agent, or older daemon still needs the files.
pub(crate) fn lock_removal(root: &Path, kind: AgentKind) -> anyhow::Result<Option<Vec<LeaseLock>>> {
    let tree = root.join(kind.as_str());
    if !tree.exists() {
        return Ok(Some(Vec::new()));
    }
    let usage = open_lock(root, &format!(".{}.use", kind.as_str()))?;
    match usage.try_lock().map_err(std::io::Error::from) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    let usage = LeaseLock(usage);
    if untracked_daemon(root)? {
        return Ok(None);
    }
    let mut locks = vec![usage];
    for entry in bounded_entries(&tree)? {
        let name = entry.file_name();
        let Some(version) = name.to_str().filter(|name| valid_version(name)) else {
            continue;
        };
        let lease = open_lock(root, &format!(".{}-{version}.use", kind.as_str()))?;
        match lease.try_lock().map_err(std::io::Error::from) {
            Ok(()) => locks.push(LeaseLock(lease)),
            Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(None),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(Some(locks))
}

/// Caller holds the install lock. Plain terminals protect the whole tree;
/// agent sessions lease their exact packages, including companion executables.
pub(crate) fn prune_locked(root: &Path, kind: AgentKind) -> anyhow::Result<()> {
    let tree = root.join(kind.as_str());
    if !tree.is_dir() || std::fs::symlink_metadata(&tree)?.file_type().is_symlink() {
        return Ok(());
    }
    let usage = open_lock(root, &format!(".{}.use", kind.as_str()))?;
    match usage.try_lock().map_err(std::io::Error::from) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(()),
        Err(error) => return Err(error.into()),
    }
    let _usage = LeaseLock(usage);
    if untracked_daemon(root)? {
        return Ok(());
    }
    let mut keep = vec![active_version(root, kind, kind.as_str())?];
    if kind == AgentKind::Antigravity && root.join("bin/agy-acp").exists() {
        keep.push(active_version(root, kind, "agy-acp")?);
    }
    // The package an automatic update replaced stays, whole (an agy chat
    // runtime inside it included), for a person to go back to.
    let mut protected = keep.clone();
    for name in [kind.as_str(), "agy-acp"] {
        if name == "agy-acp" && kind != AgentKind::Antigravity {
            continue;
        }
        protected.extend(previous_version(root, kind, name));
    }
    for entry in bounded_entries(&tree)? {
        let name = entry.file_name();
        let Some(version) = name.to_str().filter(|name| valid_version(name)) else {
            continue;
        };
        // Never follow a version-directory symlink or delete an unfamiliar
        // directory. Staging trees are owned exclusively by the installer.
        if protected.iter().any(|current| current == version)
            || !entry.file_type()?.is_dir()
            || crate::runtimes::activation::package_entry(kind, &entry.path()).is_none()
        {
            continue;
        }
        let lease = open_lock(root, &format!(".{}-{version}.use", kind.as_str()))?;
        match lease.try_lock().map_err(std::io::Error::from) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::WouldBlock => continue,
            Err(error) => return Err(error.into()),
        }
        let _lease = LeaseLock(lease);
        // Windows also refuses here while any program still runs from the
        // package (a typed agent in a terminal of an older daemon holds no
        // lease): it stays, whole, for a later sweep.
        let removed =
            crate::runtimes::activation::remove_unused_tree(&entry.path()).with_context(|| {
                format!("Could not remove unused {} {version}", kind.product_name())
            })?;
        if !removed {
            continue;
        }
        std::fs::remove_file(root.join(format!(".{}-{version}.use", kind.as_str())))?;
        tracing::info!(
            agent = kind.as_str(),
            version,
            "removed superseded agent package"
        );
    }
    crate::runtimes::activation::sweep_gone(&tree);
    if kind == AgentKind::Antigravity {
        prune_agy_chat(root, &keep)?;
    }
    Ok(())
}

fn prune_agy_chat(root: &Path, versions: &[String]) -> anyhow::Result<()> {
    // What the pointer names, as a link in `bin` resolves it (a Windows
    // pointer is a file: canonicalizing it would answer the file itself).
    let bin = root.join("bin");
    let named = match crate::runtimes::activation::read_target(&bin.join("agy-acp")) {
        Ok(target) => bin.join(target),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let active = match chimaera_core::paths::canonicalize(&named) {
        Ok(path) => path,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for version in versions {
        let lease = open_lock(root, &format!(".agy-{version}.use"))?;
        match lease.try_lock().map_err(std::io::Error::from) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::WouldBlock => continue,
            Err(error) => return Err(error.into()),
        }
        let _lease = LeaseLock(lease);
        let chat = root.join("agy").join(version).join("chat");
        if !chat.is_dir() || std::fs::symlink_metadata(&chat)?.file_type().is_symlink() {
            continue;
        }
        for entry in bounded_entries(&chat)? {
            if entry.file_type()?.is_dir()
                && entry.file_name().to_str().is_some_and(valid_version)
                && !active.starts_with(chimaera_core::paths::canonicalize(&entry.path())?)
                && entry.path().join("agy_acp_server.par").is_file()
                && entry.path().join("localharness_external").is_file()
            {
                std::fs::remove_dir_all(entry.path())?;
            }
        }
    }
    Ok(())
}

fn valid_version(name: &str) -> bool {
    name.len() <= 128
        && name.starts_with(|c: char| c.is_ascii_digit())
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'-')
}

fn active_version(root: &Path, kind: AgentKind, executable: &str) -> anyhow::Result<String> {
    let link = root.join("bin").join(executable);
    // An agent's own updater can write its new build over the path it ran
    // from (agy did, 2026-11-03). Which package is live is then unknown, so
    // nothing is pruned until the next managed install restores the link.
    anyhow::ensure!(
        crate::runtimes::activation::is_pointer(&link)?,
        "{} replaced its activation link with a file (its own updater); \
         keeping every package until the next install or update",
        kind.product_name()
    );
    let target = crate::runtimes::activation::read_target(&link)?;
    let components: Vec<_> = target.components().collect();
    anyhow::ensure!(
        components.len() >= 4
            && components[0] == Component::ParentDir
            && components[1] == Component::Normal(kind.as_str().as_ref()),
        "unrecognized agent activation link"
    );
    let Component::Normal(version) = components[2] else {
        anyhow::bail!("invalid activated version")
    };
    let version = version
        .to_str()
        .filter(|s| valid_version(s))
        .context("invalid activated version")?;
    // What the pointer names, as a link in `bin` resolves it.
    let entry = root.join("bin").join(&target);
    anyhow::ensure!(entry.is_file(), "activated agent package is missing");
    let canonical = chimaera_core::paths::canonicalize;
    anyhow::ensure!(
        crate::confined::canonical_beneath(
            &canonical(&entry)?,
            &canonical(&root.join(kind.as_str()).join(version))?
        ),
        "agent activation link leaves its version directory"
    );
    Ok(version.to_string())
}

/// The package folder `bin/<name>`'s previous record names
/// (`activation::previous_name`), read through the activation module, so a
/// link (Unix) and a pointer file (Windows) alike. Read by name only: it
/// keeps a folder and never removes one, so a record whose package is gone
/// (or one that is unreadable) protects nothing and stops no cleanup.
fn previous_version(root: &Path, kind: AgentKind, name: &str) -> Option<String> {
    let record = root
        .join("bin")
        .join(crate::runtimes::activation::previous_name(name));
    let target = crate::runtimes::activation::read_target(&record).ok()?;
    let mut parts = target.components();
    if parts.next() != Some(Component::ParentDir)
        || parts.next() != Some(Component::Normal(kind.as_str().as_ref()))
    {
        return None;
    }
    match parts.next() {
        Some(Component::Normal(version)) => version
            .to_str()
            .filter(|version| valid_version(version))
            .map(str::to_string),
        _ => None,
    }
}

fn bounded_entries(path: &Path) -> anyhow::Result<Vec<std::fs::DirEntry>> {
    let entries: Vec<_> = std::fs::read_dir(path)?
        .take(ENTRY_LIMIT + 1)
        .collect::<Result<_, _>>()?;
    anyhow::ensure!(
        entries.len() <= ENTRY_LIMIT,
        "too many entries to safely inspect agent storage"
    );
    Ok(entries)
}

fn untracked_manifest(path: &Path) -> anyhow::Result<bool> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let mut bytes = Vec::new();
    file.take(16 * 1024).read_to_end(&mut bytes)?;
    let manifest: chimaera_core::Manifest = serde_json::from_slice(&bytes)?;
    Ok(!manifest.runtime_leases && (!manifest.written_here() || manifest.is_alive()))
}

/// Older daemons cannot participate in usage locks. A foreign-node manifest
/// is deliberately treated as live; its pid is meaningless on this node.
/// Closed cluster workspaces remove their manifest. An unknown/old daemon
/// therefore delays cleanup until it closes or upgrades, never risks its work.
fn untracked_daemon(root: &Path) -> anyhow::Result<bool> {
    let data = root.parent().context("agent storage has no parent")?;
    if untracked_manifest(&data.join("manifest.json"))? {
        return Ok(true);
    }
    let workspaces = data.join("cluster/w");
    if !workspaces.exists() {
        return Ok(false);
    }
    for entry in bounded_entries(&workspaces)? {
        if untracked_manifest(&entry.path().join("data/manifest.json"))? {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtimes::activation::{self, exe_name};

    /// A package's entrypoint, as this platform names it.
    fn entry(package: &Path, kind: &str) -> PathBuf {
        package.join("bin").join(exe_name(kind))
    }

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let dir = chimaera_core::test_support::temp_path(format!(
                "chimaera-retention-{}",
                chimaera_core::generate_token()
            ));
            std::fs::create_dir_all(dir.join("agents/bin")).unwrap();
            Self(dir)
        }
        fn root(&self) -> PathBuf {
            self.0.join("agents")
        }
        fn package(&self, kind: &str, version: &str) -> PathBuf {
            let dir = self.root().join(kind).join(version);
            std::fs::create_dir_all(dir.join("bin")).unwrap();
            std::fs::write(entry(&dir, kind), "executable fixture").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(entry(&dir, kind), std::fs::Permissions::from_mode(0o755))
                    .unwrap();
            }
            std::fs::write(dir.join("companion"), "needed by a running session").unwrap();
            dir
        }
        /// As an install does: a link on Unix, a pointer file on Windows.
        fn activate(&self, kind: &str, version: &str) {
            let target = format!("../{kind}/{version}/bin/{}", exe_name(kind));
            activation::point(&self.root(), kind, &target).unwrap();
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn cleanup_keeps_activated_package_and_removes_all_superseded_versions() {
        let f = Fixture::new();
        let old = f.package("codex", "0.155.1");
        let older = f.package("codex", "0.144.1");
        let current = f.package("codex", "0.159.2");
        f.activate("codex", "0.159.2");
        cleanup(&f.root(), AgentKind::Codex);
        assert!(!old.exists());
        assert!(!older.exists());
        assert!(current.join("companion").exists());
    }

    /// agy's own updater wrote its new build over `bin/agy` (2026-11-03):
    /// the live package is unknown, so nothing is pruned, and the reason
    /// says so.
    #[test]
    fn a_self_updated_activation_keeps_every_package() {
        let f = Fixture::new();
        let old = f.package("agy", "1.2.16");
        let chat_owner = f.package("agy", "1.3.4");
        // A build, far larger than any pointer.
        std::fs::write(f.root().join("bin/agy"), vec![b'x'; 64 << 10]).unwrap();
        let error = prune_locked(&f.root(), AgentKind::Antigravity).unwrap_err();
        assert!(
            error.to_string().contains("replaced its activation link"),
            "{error}"
        );
        assert!(old.join("companion").exists());
        assert!(chat_owner.join("companion").exists());
    }

    #[tokio::test]
    async fn another_workspace_and_plain_shell_defer_cleanup_until_last_use_ends() {
        let f = Fixture::new();
        let old = f.package("codex", "0.155.1");
        f.package("codex", "0.159.2");
        f.activate("codex", "0.159.2");
        let mut state = AppState::new(
            "token".into(),
            "host".into(),
            1,
            0,
            f.0.join("workspace"),
            f.0.join("config"),
        );
        state.managed_root = f.root();
        let first = acquire(&state, Some(AgentKind::Codex), vec![entry(&old, "codex")])
            .await
            .unwrap()
            .0;
        let shell = acquire(&state, None, vec![]).await.unwrap().0;
        cleanup(&f.root(), AgentKind::Codex);
        assert!(old.join("companion").exists());
        drop(first);
        cleanup(&f.root(), AgentKind::Codex);
        assert!(old.exists());
        drop(shell);
        cleanup(&f.root(), AgentKind::Codex);
        assert!(!old.exists());
    }

    #[tokio::test]
    async fn current_agent_does_not_keep_unused_older_packages_and_argv_is_pinned() {
        let f = Fixture::new();
        let old = f.package("codex", "0.155.1");
        let current = f.package("codex", "0.159.2");
        f.activate("codex", "0.159.2");
        let mut state = AppState::new(
            "token".into(),
            "host".into(),
            1,
            0,
            f.0.join("workspace"),
            f.0.join("config"),
        );
        state.managed_root = f.root();
        // What detection hands a spawn: the link itself on Unix, the
        // package's own executable on Windows. Either way argv is pinned to
        // the package, with no `\\?\` prefix on Windows.
        let resolved = activation::resolve(&f.root().join("bin"), "codex").unwrap();
        let (usage, binaries) = acquire(&state, Some(AgentKind::Codex), vec![resolved])
            .await
            .unwrap();
        assert_eq!(
            binaries,
            vec![chimaera_core::paths::canonicalize(&entry(&current, "codex")).unwrap()]
        );
        assert!(!binaries[0].to_string_lossy().starts_with(r"\\?\"));
        cleanup(&f.root(), AgentKind::Codex);
        assert!(!old.exists());
        let next = f.package("codex", "0.160.0");
        f.activate("codex", "0.160.0");
        cleanup(&f.root(), AgentKind::Codex);
        assert!(current.join("companion").exists());
        drop(usage);
        cleanup(&f.root(), AgentKind::Codex);
        assert!(!current.exists());
        assert!(next.join("companion").exists());
    }

    #[test]
    fn installation_lock_blocks_cleanup() {
        let f = Fixture::new();
        let old = f.package("codex", "0.155.1");
        f.package("codex", "0.159.2");
        f.activate("codex", "0.159.2");
        let install = open_lock(&f.root(), ".codex.lock").unwrap();
        install.try_lock().unwrap();
        let install = LeaseLock(install);
        cleanup(&f.root(), AgentKind::Codex);
        assert!(old.exists());
        drop(install);
        cleanup(&f.root(), AgentKind::Codex);
        assert!(!old.exists());
    }

    #[test]
    fn old_daemon_on_another_node_prevents_cleanup_until_it_closes() {
        let f = Fixture::new();
        let old = f.package("codex", "0.155.1");
        f.package("codex", "0.159.2");
        f.activate("codex", "0.159.2");
        let manifest = f.0.join("cluster/w/w-12345678/data/manifest.json");
        std::fs::create_dir_all(manifest.parent().unwrap()).unwrap();
        std::fs::write(
            &manifest,
            serde_json::to_vec(&serde_json::json!({
                "hostname": "some-other-compute-node", "port": 1, "token": "test", "pid": 1,
                "version": "0.1.0", "started_at": 1
            }))
            .unwrap(),
        )
        .unwrap();
        cleanup(&f.root(), AgentKind::Codex);
        assert!(old.exists());
        assert!(lock_removal(&f.root(), AgentKind::Codex).unwrap().is_none());
        std::fs::remove_file(manifest).unwrap();
        cleanup(&f.root(), AgentKind::Codex);
        assert!(!old.exists());
        assert!(lock_removal(&f.root(), AgentKind::Codex).unwrap().is_some());
    }

    // A fork's inherited descriptor is a Unix matter.
    #[cfg(unix)]
    #[tokio::test]
    async fn original_usage_and_removal_unlock_before_inherited_descriptors_close() {
        let f = Fixture::new();
        let package = f.package("codex", "0.159.2");
        f.activate("codex", "0.159.2");
        let mut state = AppState::new(
            "token".into(),
            "host".into(),
            1,
            0,
            f.0.join("workspace"),
            f.0.join("config"),
        );
        state.managed_root = f.root();
        for agent in [None, Some(AgentKind::Codex)] {
            let executables = agent
                .map(|_| package.join("bin/codex"))
                .into_iter()
                .collect();
            let (usage, _) = acquire(&state, agent, executables).await.unwrap();
            // try_clone models a pre-exec fork's identical open description.
            let inherited: Vec<_> = usage
                .0
                .iter()
                .map(|(_, _, lease)| lease.0.try_clone().unwrap())
                .collect();
            assert!(!inherited.is_empty());
            assert!(lock_removal(&f.root(), AgentKind::Codex).unwrap().is_none());
            drop(usage);
            let removal = lock_removal(&f.root(), AgentKind::Codex).unwrap().unwrap();
            drop(inherited);
            // Closing old inherited files cannot unlock the successor owner.
            assert!(acquire(&state, None, vec![]).await.is_err());
            let inherited_removal: Vec<_> = removal
                .iter()
                .map(|lease| lease.0.try_clone().unwrap())
                .collect();
            drop(removal);
            let (successor, _) = acquire(&state, None, vec![]).await.unwrap();
            drop(inherited_removal);
            assert!(lock_removal(&f.root(), AgentKind::Codex).unwrap().is_none());
            drop(successor);
            assert!(lock_removal(&f.root(), AgentKind::Codex).unwrap().is_some());
        }
    }

    #[tokio::test]
    async fn uninstall_keeps_both_roots_while_another_workspace_uses_either() {
        use axum::extract::{Path as UrlPath, State};
        use axum::http::StatusCode;

        let shared = Fixture::new();
        let legacy = Fixture::new();
        let packages: Vec<_> = [&shared, &legacy]
            .into_iter()
            .map(|f| {
                let package = f.package("codex", "0.159.2");
                f.activate("codex", "0.159.2");
                package
            })
            .collect();
        let make_state = |name: &str| {
            let mut state = AppState::new(
                "token".into(),
                "host".into(),
                1,
                0,
                shared.0.join(name).join("data"),
                shared.0.join(name).join("config"),
            );
            state.managed_root = shared.root();
            state.legacy_managed_root = Some(legacy.root());
            state
        };
        let owner = make_state("owner");
        let remover = Arc::new(make_state("remover"));
        // Exact package leases from either root, then a plain shell's broad
        // leases. Every refusal must leave BOTH installations intact.
        for executable in packages
            .iter()
            .map(|p| Some(entry(p, "codex")))
            .chain([None])
        {
            let agent = executable.as_ref().map(|_| AgentKind::Codex);
            let (usage, _) = acquire(&owner, agent, executable.into_iter().collect())
                .await
                .unwrap();
            let response =
                crate::runtimes::uninstall_agent(State(remover.clone()), UrlPath("codex".into()))
                    .await;
            assert_eq!(response.status(), StatusCode::CONFLICT);
            for package in &packages {
                assert!(package.join("companion").exists());
            }
            drop(usage);
        }
        // The broad removal guard also fences a new session while deletion
        // is in progress, closing the check-then-spawn race.
        let removal = lock_removal(&shared.root(), AgentKind::Codex)
            .unwrap()
            .unwrap();
        assert!(acquire(
            &owner,
            Some(AgentKind::Codex),
            vec![entry(&packages[0], "codex")]
        )
        .await
        .is_err());
        drop(removal);
        let response =
            crate::runtimes::uninstall_agent(State(remover), UrlPath("codex".into())).await;
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        assert_eq!(status, StatusCode::OK, "uninstall response: {body:?}");
        for package in packages {
            assert!(!package.exists());
        }
    }

    #[test]
    fn missing_or_malformed_activation_never_deletes_packages() {
        let f = Fixture::new();
        let old = f.package("codex", "0.155.1");
        cleanup(&f.root(), AgentKind::Codex);
        assert!(old.exists());
        // A pointer to a package that is not there, then one that leaves
        // the agent's own folder.
        f.activate("codex", "0.159.2");
        cleanup(&f.root(), AgentKind::Codex);
        assert!(old.exists());
        for target in [
            "../claude/0.155.1/bin/codex",
            "../../codex/0.155.1/bin/codex",
            "../codex/../codex/0.155.1/bin/codex",
        ] {
            activation::point(&f.root(), "codex", target).unwrap();
            assert!(
                prune_locked(&f.root(), AgentKind::Codex).is_err(),
                "{target}"
            );
            assert!(old.exists());
        }
    }

    /// Windows refuses to move a folder a program still runs from, lease or
    /// no lease (a typed agent in a terminal of an older daemon holds none):
    /// the package stays whole, with its lease file, and goes on a later
    /// sweep.
    #[cfg(windows)]
    #[test]
    fn a_package_still_open_stays_whole_and_goes_on_a_later_sweep() {
        use std::os::windows::fs::OpenOptionsExt;
        let f = Fixture::new();
        let old = f.package("codex", "0.155.1");
        f.package("codex", "0.159.2");
        f.activate("codex", "0.159.2");
        // No sharing, as a running image has none for writers or deleters.
        let held = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(entry(&old, "codex"))
            .unwrap();
        cleanup(&f.root(), AgentKind::Codex);
        assert!(entry(&old, "codex").is_file() && old.join("companion").is_file());
        drop(held);
        cleanup(&f.root(), AgentKind::Codex);
        assert!(!old.exists());
        let left: Vec<_> = std::fs::read_dir(f.root().join("codex"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left, ["0.159.2"]);
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_does_not_follow_version_symlinks_or_remove_unknown_directories() {
        use std::os::unix::fs::symlink;
        let f = Fixture::new();
        f.package("codex", "0.159.2");
        f.activate("codex", "0.159.2");
        let outside = f.0.join("personal");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("keep"), "user data").unwrap();
        symlink(&outside, f.root().join("codex/0.1.0")).unwrap();
        let unknown = f.root().join("codex/notes");
        std::fs::create_dir_all(&unknown).unwrap();
        cleanup(&f.root(), AgentKind::Codex);
        assert!(outside.join("keep").exists());
        assert!(unknown.exists());
    }

    #[test]
    fn agy_retains_both_active_entrypoints_and_only_current_chat_package() {
        let f = Fixture::new();
        let old = f.package("agy", "1.0.0");
        let current = f.package("agy", "1.1.2");
        f.activate("agy", "1.1.2");
        for release in ["0.1.0-100", "0.1.0-200"] {
            let chat = current.join("chat").join(release);
            std::fs::create_dir_all(&chat).unwrap();
            std::fs::write(chat.join("agy_acp_server.par"), "server").unwrap();
            std::fs::write(chat.join("localharness_external"), "harness").unwrap();
        }
        activation::point(
            &f.root(),
            "agy-acp",
            "../agy/1.1.2/chat/0.1.0-200/agy_acp_server.par",
        )
        .unwrap();
        cleanup(&f.root(), AgentKind::Antigravity);
        assert!(!old.exists());
        assert!(!current.join("chat/0.1.0-100").exists());
        assert!(current
            .join("chat/0.1.0-200/localharness_external")
            .exists());
    }
}
