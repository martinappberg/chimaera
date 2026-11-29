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
//! - **Never run.** Nothing here executes, hands a path to a job, or mints
//!   a ticket or route that serves the folder.

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::download::Beneath;

pub(crate) const READ_MAX: usize = 8 << 20;
pub(crate) const READS_PER_MINUTE: usize = 600;
pub(crate) const READ_GRANT: std::time::Duration = std::time::Duration::from_secs(10);

/// Pack reads at once, daemon-wide.
const READERS: usize = 2;
/// How long a read waits for a reader: well inside `READ_GRANT`, the host
/// time the call may take beyond the guest's budget.
const READER_WAIT: Duration = Duration::from_secs(5);
const WINDOW: Duration = Duration::from_secs(60);
/// A path's length, in bytes.
const PATH_MAX: usize = 1024;

/// Pack reads, daemon-wide (`plugin_platform.packs`).
pub(crate) struct PackReads {
    /// `READERS` reads at a time.
    readers: Arc<tokio::sync::Semaphore>,
    /// Reads in the last minute, per (plugin, workspace).
    windows: Mutex<HashMap<(String, String), VecDeque<Instant>>>,
}

impl Default for PackReads {
    fn default() -> Self {
        PackReads {
            readers: Arc::new(tokio::sync::Semaphore::new(READERS)),
            windows: Mutex::default(),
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
    let reader = packs.reader(READER_WAIT).await?;
    super::hostfns::blocking(move || {
        let _reader = reader;
        read_blocking(&target, &rel, offset, cap)
    })
    .await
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
fn version_name(target: &[u8]) -> Option<&str> {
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
    if crate::fs::hard_linked(&meta) {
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

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn temp(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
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
}
