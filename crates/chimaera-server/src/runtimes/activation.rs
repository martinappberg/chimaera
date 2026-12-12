//! Which package a managed agent's name runs: the `current` of the managed
//! layout, `<root>/bin/<name>`.
//!
//! Unix: a relative symbolic link to the package's entrypoint
//! (`../<agent>/<package>/bin/<agent>`), put in place under a fresh name and
//! renamed over the old one, so a reader sees the old target or the new one.
//!
//! Windows: a small text file of the same name holding the same relative
//! target, written under a fresh name and renamed over the old one. Not a
//! symbolic link (it needs Developer Mode or an administrator), not a
//! junction (a folder link, and replacing one is a delete then a create: a
//! moment with no target), and not a copied or hard-linked `.exe` (Windows
//! refuses to replace the file of a running program, and a package's
//! entrypoint finds its companions beside its own path). So nothing on
//! Windows runs `bin\<name>` itself: [`resolve`] reads the pointer and
//! answers the package's own executable, and a session started from it keeps
//! that path whatever the pointer says next.
//!
//! An install never writes into a package folder a session may be running
//! from. Unix replaces a file by rename, which leaves the running inode
//! alone. Windows gives every install a folder of its own
//! (`install`'s `single_binary_package` and `stamped`) and removes an old
//! one only once no program is running from it and no file in it is open
//! ([`remove_unused_tree`]).
//!
//! An automatic update keeps the target it replaced as `bin/.<name>.previous`
//! ([`remember_previous`]), a pointer of the same form. Retention keeps that
//! package whole; it is still removed only through [`remove_unused_tree`],
//! once a later update has rotated the record past it.

use std::io;
use std::path::{Component, Path, PathBuf};

use crate::agents::AgentKind;
use crate::confined;

/// A pointer's ceiling, in bytes: a target is under a hundred.
const TARGET_MAX: usize = 1024;

/// The file name of a program called `name` on this platform.
pub(crate) fn exe_name(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

/// The entrypoint inside a package folder, relative to it: what the pointer
/// names after `../<agent>/<package>/`. Unix packages all present
/// `bin/<agent>` (Cursor's is a link to its `cursor-agent` script). Windows
/// has no such link to make, so Cursor's launcher is named directly: the
/// `.cmd` its package ships (an `.exe` should a release bring one), which
/// every spawn runs as the bundled node (`chimaera_agent::cursor_launcher`).
pub(crate) fn package_entry(kind: AgentKind, package: &Path) -> Option<PathBuf> {
    let candidates: Vec<PathBuf> = if cfg!(windows) && kind == AgentKind::Cursor {
        vec!["cursor-agent.exe".into(), "cursor-agent.cmd".into()]
    } else {
        vec![Path::new("bin").join(exe_name(kind.as_str()))]
    };
    candidates
        .into_iter()
        .find(|rel| package.join(rel).is_file())
}

/// The pointer target for `entry` (relative to the package folder) of
/// `package`: always `/`-separated, the text of the Unix link.
pub(crate) fn target(kind: AgentKind, package: &str, entry: &Path) -> String {
    let entry = entry
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/");
    format!("../{}/{package}/{entry}", kind.as_str())
}

/// Whether `bin/<name>` is a pointer this host wrote: a symbolic link
/// (Unix), a small plain file (Windows). An agent's own updater has written
/// its new build over the path it was started from before (agy, 2026-11-03).
pub(crate) fn is_pointer(link: &Path) -> io::Result<bool> {
    let meta = std::fs::symlink_metadata(link)?;
    #[cfg(unix)]
    {
        Ok(meta.file_type().is_symlink())
    }
    #[cfg(windows)]
    {
        Ok(meta.is_file() && meta.len() <= TARGET_MAX as u64)
    }
}

/// The relative target `bin/<name>` holds (blocking): `NotFound` when there
/// is no pointer (or no `bin`).
pub(crate) fn read_target(link: &Path) -> io::Result<PathBuf> {
    let (Some(bin), Some(name)) = (link.parent(), link.file_name()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not an activation pointer",
        ));
    };
    #[cfg(windows)]
    if !is_pointer(link)? {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not an activation pointer",
        ));
    }
    let text = confined::Dir::open(bin)?
        .read_pointer(name, TARGET_MAX)
        .map_err(|e| match e.kind() {
            io::ErrorKind::InvalidData => {
                io::Error::new(io::ErrorKind::InvalidData, "an empty activation pointer")
            }
            _ => e,
        })?;
    Ok(PathBuf::from(text))
}

/// Point `bin/<name>` at `target` in one step (blocking): readers see the
/// old target or the new one, never a missing one (`confined::Dir::point`
/// through `.<name>.new`).
pub(crate) fn point(root: &Path, name: &str, target: &str) -> io::Result<()> {
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin)?;
    confined::Dir::open(&bin)?.point(name, format!(".{name}.new"), target)
}

/// The record of what `bin/<name>` named before an automatic update moved
/// it: `bin/.<name>.previous`, a pointer of the same form (a link on Unix, a
/// pointer file on Windows). One per entrypoint; the next automatic update
/// replaces it.
pub(crate) fn previous_name(name: &str) -> String {
    format!(".{name}.previous")
}

/// Before an automatic update points `bin/<name>` at `next`, keep what it
/// names now as [`previous_name`] (blocking), written the way [`point`]
/// writes, so the package a person may want back stays known and
/// `runtime_retention` keeps it. Nothing to keep when there is no pointer (a
/// first install), when it is not one this host wrote (an agent's own
/// updater wrote over it), or when it already names `next`: the record from
/// an earlier update then stays as it is.
pub(crate) fn remember_previous(root: &Path, name: &str, next: &str) -> io::Result<()> {
    let link = root.join("bin").join(name);
    match is_pointer(&link) {
        Ok(true) => {}
        Ok(false) => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    }
    let current = read_target(&link)?;
    let Some(current) = current.to_str() else {
        return Ok(());
    };
    if current == next {
        return Ok(());
    }
    point(root, &previous_name(name), current)
}

/// The executable `<managed_bin>/<name>` runs, if it is there and runnable
/// (blocking). Unix answers the link itself, as it always has: a spawn
/// resolves it at exec, and `runtime_retention::acquire` pins the package.
/// Windows answers the package's own executable, read from the pointer: the
/// target must stay under the managed root (`..`, then plain names).
pub(crate) fn resolve(managed_bin: &Path, name: &str) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        let path = managed_bin.join(name);
        chimaera_core::paths::is_executable(&path).then_some(path)
    }
    #[cfg(windows)]
    {
        let target = read_target(&managed_bin.join(name)).ok()?;
        let path = beneath_root(managed_bin, &target)?;
        (chimaera_core::paths::is_executable(&path) && still_beneath(managed_bin, &path))
            .then_some(path)
    }
}

/// Whether `path`, with every link and junction on its way followed, is still
/// inside the managed root: [`beneath_root`] reads the names alone, and a
/// junction in a package's place would lead elsewhere (blocking).
#[cfg(windows)]
fn still_beneath(managed_bin: &Path, path: &Path) -> bool {
    let canonical = chimaera_core::paths::canonicalize;
    match (
        managed_bin.parent().map(canonical),
        path.parent().map(canonical),
    ) {
        (Some(Ok(root)), Some(Ok(dir))) => dir.starts_with(&root) && dir != root,
        _ => false,
    }
}

/// The version the package `<managed_bin>/<name>` points into was installed
/// as, read from its folder name (blocking: one small read): `<version>`, or
/// `<version>-<unix seconds>-<tag>` for a folder an install stamped
/// (`install`'s `stamped`; the old scripts ended it with a process id). What
/// a managed agent's row says when its own `--version` gave no answer: a
/// 280 MB agy can take longer than the probe's budget to start on a busy
/// machine. `None` when the pointer is not one (an agent's updater wrote
/// over it) or the name is not a plain version.
pub(crate) fn package_version(managed_bin: &Path, name: &str) -> Option<String> {
    let target = read_target(&managed_bin.join(name)).ok()?;
    let mut parts = target.components();
    if parts.next() != Some(Component::ParentDir) {
        return None;
    }
    let (Some(Component::Normal(_agent)), Some(Component::Normal(package))) =
        (parts.next(), parts.next())
    else {
        return None;
    };
    version_of_package(package.to_str()?)
}

/// A package folder's name without an install's stamp, if what is left is a
/// plain version (a digit first; digits, letters, dots and dashes).
fn version_of_package(package: &str) -> Option<String> {
    let stamp = || {
        let (rest, tag) = package.rsplit_once('-')?;
        let (version, secs) = rest.rsplit_once('-')?;
        let stamped = secs.len() >= 9
            && secs.bytes().all(|c| c.is_ascii_digit())
            && !tag.is_empty()
            && tag.bytes().all(|c| c.is_ascii_alphanumeric());
        stamped.then_some(version)
    };
    let version = stamp().unwrap_or(package);
    let plain = version.len() <= 96
        && version.bytes().next().is_some_and(|c| c.is_ascii_digit())
        && version
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'-');
    plain.then(|| version.to_string())
}

/// `target` (as a pointer holds it) joined onto the managed bin folder and
/// read lexically: `../<plain names>` only, so the answer is under the
/// managed root whatever the file says.
///
/// A drive prefix is parsed only at the start of a path, so in
/// `../C:/elsewhere/x.exe` the `C:` arrives as a `Normal` part, and joining
/// a part that has a prefix replaces the whole path. So every part must,
/// read as a path of its own, be that one plain name, and none may hold a
/// `:` (a drive, or an alternate data stream).
#[cfg(any(windows, test))]
fn beneath_root(managed_bin: &Path, target: &Path) -> Option<PathBuf> {
    let mut parts = target.components();
    if parts.next() != Some(Component::ParentDir) {
        return None;
    }
    let mut path = managed_bin.parent()?.to_path_buf();
    let mut names = 0;
    for part in parts {
        let Component::Normal(name) = part else {
            return None;
        };
        let plain = !name.to_string_lossy().contains(':')
            && Path::new(name)
                .components()
                .eq(std::iter::once(Component::Normal(name)));
        if !plain {
            return None;
        }
        path = path.join(name);
        names += 1;
    }
    (names >= 3).then_some(path)
}

/// Remove a package (or a whole agent's) folder nothing is using (blocking).
/// `Ok(false)` leaves it exactly as it was because something is still using
/// it. Unix removes it; a running program keeps its inode.
///
/// Windows has to look, in two ways, because it removes nothing a program
/// still has mapped and a half-removed package is worse than a whole one:
/// - a program or library RUNNING from the folder holds no file handle, so
///   the folder can still be renamed; what Windows refuses is opening that
///   file for writing ([`has_running_image`]);
/// - a file merely OPEN (a reader, the folder as someone's working
///   directory) is what refuses the rename.
///
/// So: look for a running image, rename the folder aside (from then on
/// nothing new can start from it), look again for one that started in
/// between and put the folder back if there is one, and only then remove.
pub(crate) fn remove_unused_tree(path: &Path) -> io::Result<bool> {
    match take_unused_tree(path, std::time::Duration::ZERO)? {
        Some(taken) => taken.remove().map(|()| true),
        None => Ok(false),
    }
}

/// A folder [`take_unused_tree`] found unused and took out of use, not yet
/// removed: [`Taken::remove`] finishes, [`Taken::put_back`] undoes it. For
/// a caller that must know several folders are free before removing any.
pub(crate) struct Taken {
    path: PathBuf,
    #[cfg(windows)]
    aside: PathBuf,
}

impl Taken {
    pub(crate) fn remove(self) -> io::Result<()> {
        #[cfg(unix)]
        {
            std::fs::remove_dir_all(&self.path)
        }
        #[cfg(windows)]
        {
            // Out of every reader's way already; what can't be removed now
            // (an indexer or a scanner holding a file) goes with a later
            // `sweep_gone` or `sweep_gone_root`.
            let _ = std::fs::remove_dir_all(&self.aside);
            Ok(())
        }
    }

    /// As it was before it was taken. Unix took nothing.
    pub(crate) fn put_back(self) -> io::Result<()> {
        #[cfg(unix)]
        {
            let _ = self.path;
            Ok(())
        }
        #[cfg(windows)]
        {
            rename_settled(&self.aside, &self.path)
        }
    }
}

/// How long an uninstall keeps looking before it calls a tree in use
/// (Windows; [`take_unused_tree`]'s `settle`). A program that has just
/// exited keeps its image mapped until Windows has torn the process down,
/// and a virus scanner reading a file just written keeps it open: both for
/// a moment, longer on a loaded host. An install's own `--version` run and
/// a catalog refresh's are such programs, and an uninstall right after one
/// was refused as in use. A program that really runs is still there after
/// this.
pub(crate) const IN_USE_SETTLE: std::time::Duration = std::time::Duration::from_secs(5);

/// The first half of [`remove_unused_tree`] (blocking): `Ok(None)` leaves
/// `path` exactly as it was because something is still using it. Unix only
/// looks that it is there; Windows renames it aside, so nothing new starts
/// from it while the caller decides, and looks again for up to `settle`
/// before it answers that the tree is in use.
pub(crate) fn take_unused_tree(
    path: &Path,
    settle: std::time::Duration,
) -> io::Result<Option<Taken>> {
    #[cfg(unix)]
    {
        let _ = settle;
        std::fs::symlink_metadata(path)?;
        Ok(Some(Taken {
            path: path.to_path_buf(),
        }))
    }
    #[cfg(windows)]
    {
        let deadline = std::time::Instant::now() + settle;
        loop {
            match take_if_unused(path)? {
                Some(taken) => return Ok(Some(taken)),
                None if std::time::Instant::now() >= deadline => return Ok(None),
                None => std::thread::sleep(std::time::Duration::from_millis(200)),
            }
        }
    }
}

/// One look of [`take_unused_tree`] (Windows).
#[cfg(windows)]
fn take_if_unused(path: &Path) -> io::Result<Option<Taken>> {
    let Some(parent) = path.parent() else {
        return Err(io::Error::other("a folder with no parent"));
    };
    std::fs::symlink_metadata(path)?;
    if has_running_image(path) {
        return Ok(None);
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return Err(io::Error::other("a folder with no plain name"));
    };
    let aside = parent.join(gone_name(name));
    match std::fs::rename(path, &aside) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Err(err),
        // Access denied or a sharing violation: a file in it is open.
        Err(_) => return Ok(None),
    }
    if has_running_image(&aside) {
        // Started between the look and the rename: it finds its companions
        // by its own path, so the folder goes back (past a scanner that
        // opened a file meanwhile).
        return rename_settled(&aside, path).map(|()| None);
    }
    Ok(Some(Taken {
        path: path.to_path_buf(),
        aside,
    }))
}

/// The most files [`has_running_image`] looks at: the unpacker's own
/// ceiling for a package (`toolchain::ENTRIES_MAX`). A larger tree is not
/// one an install made, and is left alone.
#[cfg(windows)]
const IN_USE_LOOK_MAX: usize = crate::plugins::toolchain::ENTRIES_MAX;

/// Whether a program or library is running from a file under `tree`
/// (blocking). Windows refuses to open a mapped image for writing
/// (`ERROR_SHARING_VIOLATION`), whoever asks and however it was started;
/// nothing is written. A file that cannot be asked (gone meanwhile, or
/// read-only) says nothing; any other refusal counts as in use.
#[cfg(windows)]
fn has_running_image(tree: &Path) -> bool {
    let mut pending = vec![tree.to_path_buf()];
    let mut seen = 0usize;
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > IN_USE_LOOK_MAX {
                return true;
            }
            // `DirEntry::file_type` does not follow a link.
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file() {
                match std::fs::OpenOptions::new().write(true).open(entry.path()) {
                    Ok(_) => {}
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                    Err(_) => {
                        let read_only = entry
                            .metadata()
                            .is_ok_and(|meta| meta.permissions().readonly());
                        if !read_only {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

/// What [`take_unused_tree`] names a folder on its way out:
/// `.gone-<its name>-<token>`. The name says whose it was, so a sweep of the
/// agents root can take that agent's install lock first ([`sweep_gone_root`]).
#[cfg(any(windows, test))]
const GONE_PREFIX: &str = ".gone-";
/// The token's length in a `.gone-` name.
#[cfg(any(windows, test))]
const GONE_TOKEN: usize = 12;
/// The most entries a sweep reads from one folder: far more than an install
/// leaves in the agents root or an agent's folder.
#[cfg(windows)]
const SWEEP_READ_MAX: usize = 4096;
/// The most leftovers one sweep removes; the rest go with the next one.
#[cfg(windows)]
const SWEEP_REMOVE_MAX: usize = 16;

#[cfg(any(windows, test))]
fn gone_name(name: &str) -> String {
    format!(
        "{GONE_PREFIX}{name}-{}",
        &chimaera_core::generate_token()[..GONE_TOKEN]
    )
}

/// The folder name a `.gone-` name was taken from, if `name` is one.
#[cfg(any(windows, test))]
fn gone_of(name: &str) -> Option<&str> {
    let rest = name.strip_prefix(GONE_PREFIX)?;
    let (of, token) = rest.rsplit_once('-')?;
    (!of.is_empty()
        && token.len() == GONE_TOKEN
        && token.bytes().all(|c| c.is_ascii_alphanumeric()))
    .then_some(of)
}

/// Remove up to [`SWEEP_REMOVE_MAX`] leftovers in `dir` that `keep` picks
/// from the names they were taken from (blocking, best effort).
#[cfg(windows)]
fn sweep_matching(dir: &Path, mut keep: impl FnMut(&str) -> bool) {
    let Ok(dir) = confined::Dir::open(dir) else {
        return;
    };
    let Ok(entries) = dir.entries() else {
        return;
    };
    let gone: Vec<_> = entries
        .take(SWEEP_READ_MAX)
        .flatten()
        .filter(|name| name.to_str().and_then(gone_of).is_some_and(&mut keep))
        .take(SWEEP_REMOVE_MAX)
        .collect();
    for name in gone {
        // Beneath the folder's handle: a link or junction in its place is
        // removed itself, never what it points at.
        let _ = dir.remove_tree(&name, SWEEP_DEPTH_MAX);
    }
}

/// Folders deep a sweep removes: past any package an install unpacks (a
/// `node_modules` tree included); a deeper one stays for a person to look at.
#[cfg(windows)]
const SWEEP_DEPTH_MAX: usize = 256;

/// Remove what an earlier [`remove_unused_tree`] renamed aside in `dir` but
/// could not finish removing (blocking, best effort): a package folder in an
/// agent's folder. The caller holds that agent's install lock. Nothing to do
/// on Unix, which removes in place.
pub(crate) fn sweep_gone(dir: &Path) {
    #[cfg(windows)]
    sweep_matching(dir, |_| true);
    #[cfg(unix)]
    let _ = dir;
}

/// [`sweep_gone`] for the agents root, where an uninstall puts a whole
/// agent's folder aside (blocking, best effort). Each leftover is removed only
/// under its agent's install lock, so a sweep never takes a folder another
/// daemon's uninstall has set aside and may still put back. `held` is the
/// agent whose lock the caller holds; any other agent's lock is tried, and its
/// leftovers wait when it is busy. At daemon start and after an uninstall.
pub(crate) fn sweep_gone_root(root: &Path, held: Option<AgentKind>) {
    #[cfg(windows)]
    for kind in AgentKind::ALL {
        let _lock = if Some(kind) == held {
            None
        } else {
            let lock = std::fs::OpenOptions::new()
                .write(true)
                .open(root.join(format!(".{}.lock", kind.as_str())));
            match lock {
                Ok(file) if file.try_lock().is_ok() => {
                    Some(crate::runtime_retention::LeaseLock(file))
                }
                Ok(_) => continue,
                // Nobody has installed it here, so nobody is removing it.
                Err(err) if err.kind() == io::ErrorKind::NotFound => None,
                Err(_) => continue,
            }
        };
        sweep_matching(root, |of| of == kind.as_str());
    }
    #[cfg(unix)]
    let _ = (root, held);
}

/// `rename`, tried again for a few seconds on Windows when it is refused:
/// a virus scanner or the indexer opens files an unpack has just written,
/// and a folder can't be renamed while one of its files is open.
pub(crate) fn rename_settled(from: &Path, to: &Path) -> io::Result<()> {
    let mut tries = if cfg!(windows) { 25 } else { 1 };
    loop {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err) => {
                tries -= 1;
                if tries == 0 || err.kind() != io::ErrorKind::PermissionDenied {
                    return Err(err);
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(label: &str) -> PathBuf {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-activation-{label}-{}",
            &chimaera_core::generate_token()[..8]
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A program this platform would run, with nothing in it.
    fn program(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn a_pointer_names_the_package_and_moves_in_one_step() {
        let root = dir("point").join("agents");
        let entry = Path::new("bin").join(exe_name("codex"));
        for package in ["1.0.0", "1.1.0-1700000000-42"] {
            program(&root.join("codex").join(package).join(&entry));
            let target = target(AgentKind::Codex, package, &entry);
            assert_eq!(
                target,
                format!("../codex/{package}/bin/{}", exe_name("codex"))
            );
            point(&root, "codex", &target).unwrap();
            let link = root.join("bin/codex");
            assert!(is_pointer(&link).unwrap());
            assert_eq!(read_target(&link).unwrap(), PathBuf::from(&target));
            let found = resolve(&root.join("bin"), "codex").expect("resolves");
            // Unix answers the link; Windows the package's own executable.
            let expected = if cfg!(windows) {
                root.join("codex").join(package).join(&entry)
            } else {
                link.clone()
            };
            assert_eq!(found, expected);
            assert!(!root.join("bin/.codex.new").exists());
        }
        // Nothing there, or a package that is gone: no answer.
        assert_eq!(resolve(&root.join("bin"), "claude"), None);
        std::fs::remove_dir_all(root.join("codex")).unwrap();
        assert_eq!(resolve(&root.join("bin"), "codex"), None);
    }

    #[test]
    fn a_package_folder_names_the_version_it_installed() {
        let root = dir("version").join("agents");
        let entry = Path::new("bin").join(exe_name("agy"));
        for (package, version) in [
            ("1.5.25", "1.5.25"),
            ("1.5.25-1796520167-152c4b", "1.5.25"),
            // The old scripts' stamp ended with a process id.
            ("1.2.14-1700000000-4242", "1.2.14"),
            // Cursor's versions carry a dash and a commit of their own.
            ("2026.10.22-27dcf5f", "2026.10.22-27dcf5f"),
            ("2026.10.22-27dcf5f-1796520167-abc123", "2026.10.22-27dcf5f"),
        ] {
            program(&root.join("agy").join(package).join(&entry));
            point(
                &root,
                "agy",
                &target(AgentKind::Antigravity, package, &entry),
            )
            .unwrap();
            assert_eq!(
                package_version(&root.join("bin"), "agy").as_deref(),
                Some(version),
                "{package}"
            );
        }
        assert_eq!(package_version(&root.join("bin"), "codex"), None);
        assert_eq!(version_of_package("latest"), None);
        assert_eq!(version_of_package("1.0 beta"), None);
    }

    #[test]
    fn a_pointer_never_resolves_outside_the_managed_root() {
        let bin = Path::new("root").join("bin");
        let inside = beneath_root(&bin, Path::new("../codex/1.0.0/bin/codex.exe")).unwrap();
        assert_eq!(inside, Path::new("root").join("codex/1.0.0/bin/codex.exe"));
        for hostile in [
            "../../outside/1.0.0/bin/codex.exe",
            "../codex/../../outside/codex.exe",
            "codex/1.0.0/bin/codex.exe",
            "/abs/codex.exe",
            "../codex.exe",
            "",
            // A drive part past the start: joined, it replaces the path.
            "../C:/outside/1.0.0/bin/codex.exe",
            "../codex/C:/1.0.0/codex.exe",
            "../codex/1.0.0/bin/codex.exe:stream",
        ] {
            assert_eq!(beneath_root(&bin, Path::new(hostile)), None, "{hostile:?}");
        }
    }

    /// The escape the plain-name check exists for: on Windows, pushing a
    /// part that carries a drive replaces the whole path, so a pointer whose
    /// third part is `D:` used to resolve to a drive-relative path anywhere.
    #[cfg(windows)]
    #[test]
    fn a_drive_part_in_a_pointer_cannot_leave_the_root() {
        let root = dir("drive").join("agents");
        let bin = root.join("bin");
        let target = Path::new("../D:/outside/1.0.0/bin/codex.exe");
        let mut parts = target.components();
        parts.next();
        let drive = parts.next().unwrap();
        assert!(
            matches!(drive, Component::Normal(name) if name == "D:"),
            "a drive past the start reads as a plain part: {drive:?}"
        );
        // What joining part by part, unchecked, produced.
        let mut escaped = root.clone();
        for part in target.components().skip(1) {
            escaped.push(part);
        }
        assert_eq!(escaped, Path::new(r"D:outside\1.0.0\bin\codex.exe"));
        assert!(!escaped.starts_with(&root));
        assert_eq!(beneath_root(&bin, target), None);
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("codex"), target.to_str().unwrap()).unwrap();
        assert_eq!(resolve(&bin, "codex"), None);
    }

    /// A package folder that is a junction to elsewhere passes the names
    /// check and is refused once followed.
    #[cfg(windows)]
    #[test]
    fn a_junction_in_a_package_place_is_not_resolved() {
        let base = dir("junction");
        let root = base.join("agents");
        let outside = base.join("outside");
        let exe = Path::new("bin").join(exe_name("codex"));
        program(&outside.join(&exe));
        std::fs::create_dir_all(root.join("codex")).unwrap();
        junction::create(&outside, root.join("codex").join("1.0.0")).unwrap();
        point(&root, "codex", &target(AgentKind::Codex, "1.0.0", &exe)).unwrap();
        assert!(beneath_root(
            &root.join("bin"),
            &read_target(&root.join("bin/codex")).unwrap()
        )
        .is_some());
        assert_eq!(resolve(&root.join("bin"), "codex"), None);
    }

    #[cfg(windows)]
    #[test]
    fn a_pointer_that_is_not_one_is_refused() {
        let root = dir("refused").join("agents");
        std::fs::create_dir_all(root.join("bin")).unwrap();
        let link = root.join("bin/agy");
        // A build written over the pointer (an agent's own updater).
        std::fs::write(&link, vec![0u8; 4096]).unwrap();
        assert!(!is_pointer(&link).unwrap());
        assert!(read_target(&link).is_err());
        assert_eq!(resolve(&root.join("bin"), "agy"), None);
        std::fs::write(&link, "../../elsewhere/1.0.0/bin/agy.exe").unwrap();
        assert_eq!(resolve(&root.join("bin"), "agy"), None);
    }

    #[test]
    fn an_unused_tree_goes_and_leaves_nothing_behind() {
        let root = dir("remove");
        let tree = root.join("codex/1.0.0");
        program(&tree.join("bin").join(exe_name("codex")));
        assert!(remove_unused_tree(&tree).unwrap());
        assert!(!tree.exists());
        sweep_gone(&root.join("codex"));
        assert_eq!(std::fs::read_dir(root.join("codex")).unwrap().count(), 0);
        assert!(remove_unused_tree(&tree).is_err());
    }

    #[test]
    fn a_gone_name_says_which_folder_it_was() {
        let name = gone_name("codex");
        assert_eq!(gone_of(&name), Some("codex"));
        assert_eq!(
            gone_of(&gone_name("1.0.0-1700000000-abc")),
            Some("1.0.0-1700000000-abc")
        );
        for not in [
            ".gone-",
            ".gone-codex",
            ".gone--abcdefabcdef",
            "codex",
            ".gone-codex-short",
        ] {
            assert_eq!(gone_of(not), None, "{not:?}");
        }
    }

    /// The agents root's leftovers go at a sweep even behind more entries
    /// than one sweep used to read, but never one whose agent's install lock
    /// another holder has: that uninstall may still put it back.
    #[cfg(windows)]
    #[test]
    fn the_agents_root_is_swept_under_each_agents_lock() {
        let root = dir("sweep-root");
        for n in 0..100 {
            std::fs::write(root.join(format!(".codex-{n}.use")), "").unwrap();
        }
        let codex = root.join(gone_name("codex"));
        let claude = root.join(gone_name("claude"));
        let stranger = root.join(".gone-notes");
        for folder in [&codex, &claude, &stranger] {
            program(&folder.join("bin").join(exe_name("x")));
        }
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(root.join(".claude.lock"))
            .unwrap();
        lock.try_lock().unwrap();
        sweep_gone_root(&root, None);
        assert!(!codex.exists(), "a free agent's leftover stayed");
        assert!(claude.exists(), "a locked agent's leftover was taken");
        assert!(stranger.exists());
        // The holder of the lock sweeps its own.
        sweep_gone_root(&root, Some(AgentKind::Claude));
        assert!(!claude.exists());
        drop(lock);
    }

    /// A leftover holding a read-only file (packages carry them) goes at the
    /// sweep, not left for every later start.
    #[cfg(windows)]
    #[test]
    fn a_leftover_holding_a_read_only_file_is_swept() {
        let root = dir("sweep-read-only");
        let gone = root.join("codex").join(gone_name("1.0.0"));
        let locked = gone.join("lib").join("locked.dll");
        program(&locked);
        let mut perms = std::fs::metadata(&locked).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&locked, perms).unwrap();
        sweep_gone(&root.join("codex"));
        assert!(!gone.exists(), "a read-only file kept the leftover");
    }

    /// Windows refuses to rename a folder while a file in it is open, which
    /// is how an in-use package is told from an unused one.
    #[cfg(windows)]
    #[test]
    fn a_tree_with_an_open_file_is_left_exactly_as_it_was() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = dir("in-use");
        let tree = root.join("codex/1.0.0");
        let exe = tree.join("bin/codex.exe");
        program(&exe);
        program(&tree.join("companion.dll"));
        // No sharing, as a running image has none for writers or deleters.
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&exe)
            .unwrap();
        assert!(!remove_unused_tree(&tree).unwrap());
        assert!(exe.is_file() && tree.join("companion.dll").is_file());
        drop(held);
        assert!(remove_unused_tree(&tree).unwrap());
        assert!(!tree.exists());
    }
}
