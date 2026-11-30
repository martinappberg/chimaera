//! What each installed build offers agents, kept on disk so a restarted
//! daemon answers `initialize` and `tools/list` before it has compiled the
//! build (Cranelift: seconds to a minute for a large component on a busy
//! host, past an agent's 30 s MCP connect timeout).
//!
//! - **One small file per build**, `<data dir>/plugin-offers/<sha256>.json`
//!   (a private directory beside the installed copies in `plugins/`): a
//!   format version, the plugin id and version, the build's SHA-256, and
//!   the component's RAW answer (each tool's name, description and
//!   input-schema text, and the instruction paragraph) — never the checked
//!   offer. At most `FILE_MAX`; written atomically (temp + rename).
//! - **Read back like a fresh answer**: the file's SHA-256 field must be
//!   the build's, the size cap holds, and the answer goes through
//!   `runtime::check_offer` against the manifest that is current now (the
//!   host's limits still clip). A file that fails any of that (a tools /
//!   manifest mismatch included) is ignored, logged, and the component is
//!   asked: only the component's own answer can refuse a build.
//! - **The runtime decides when** (`PluginRuntime::find_offer`): served at
//!   once, then compared with the component's own answer after its first
//!   compile in this process and replaced when it differs (`heal`); when
//!   the component does not compile or can't answer, the file and the kept
//!   offer are dropped and the next caller asks the component. The gates
//!   (fault, hold, `still_current`) are passed before any of it.
//! - **A private folder**: created 0700, an existing one tightened to
//!   0700; one that is a link or not the daemon's user's is neither read
//!   nor written.
//! - **Bounded**: the sweep keeps only the files of builds in the catalog
//!   (at boot, and after every install, update, rollback or removal), so
//!   there are never more files than installed builds; a write checks the
//!   build is still current inside the same disk job.
//! - **Off the reactor**: every read, write and sweep is one job on the
//!   runtime's `DiskGate`, one at a time.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::runtime::wit;
use super::Manifest;
use crate::persist::Bounded;
use crate::AppState;

/// The file format; another version is ignored, as a missing file is.
const FORMAT: u32 = 1;
/// One file's size: a plugin's schemas are capped at 256 KiB together
/// (`TOOL_SCHEMAS_TOTAL_MAX`), its paragraph and descriptions well under.
pub(crate) const FILE_MAX: usize = 512 << 10;
const DIR: &str = "plugin-offers";

/// One tool as the component described it, before any check or clip.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RawTool {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) input_schema: String,
}

/// A component's answer to `tools` and `instructions`, as it gave it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RawOffer {
    pub(crate) tools: Vec<RawTool>,
    pub(crate) instructions: Option<String>,
}

impl RawOffer {
    pub(crate) fn of(defs: Vec<wit::ToolDef>, instructions: Option<String>) -> Self {
        RawOffer {
            tools: defs
                .into_iter()
                .map(|d| RawTool {
                    name: d.name,
                    description: d.description,
                    input_schema: d.input_schema,
                })
                .collect(),
            instructions,
        }
    }

    pub(crate) fn defs(&self) -> Vec<wit::ToolDef> {
        self.tools
            .iter()
            .map(|t| wit::ToolDef {
                name: t.name.clone(),
                description: t.description.clone(),
                input_schema: t.input_schema.clone(),
            })
            .collect()
    }
}

#[derive(Serialize, Deserialize)]
struct OfferFile {
    format: u32,
    plugin: String,
    version: String,
    sha256: String,
    offer: RawOffer,
}

/// Where a daemon keeps its builds' offers.
pub(crate) fn dir(state: &AppState) -> PathBuf {
    // `root` is `<data dir>/plugins`: the offers sit beside it, outside the
    // tree an install or a remove renames and deletes.
    state.plugin_catalog.root.with_file_name(DIR)
}

/// A build's file, when `sha256` is one (64 lowercase hex digits): never a
/// path a stray value could steer.
fn file_for(dir: &Path, sha256: &str) -> Option<PathBuf> {
    let hex = sha256.len() == 64
        && sha256
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    hex.then(|| dir.join(format!("{sha256}.json")))
}

/// The raw offer kept for `m`'s build, if a file holds one that passes.
pub(crate) async fn load(state: &Arc<AppState>, m: &Manifest) -> Option<RawOffer> {
    let dir = dir(state);
    let sha = m.wasm.sha256.to_string();
    let id = m.id.clone();
    state
        .plugin_runtime
        .offers_disk
        .run(move || read_file(&dir, &sha, &id))
        .await
        .ok()
        .flatten()
}

/// Keep `raw` as `m`'s build's offer, if `m` is still the build that runs
/// when the write comes up (an update or a remove in between sweeps first).
pub(crate) async fn store(state: &Arc<AppState>, m: &Manifest, raw: &RawOffer) {
    let (dir, app, m, raw) = (dir(state), state.clone(), m.clone(), raw.clone());
    let done = state
        .plugin_runtime
        .offers_disk
        .run(move || {
            if super::still_current(&app, &m, None).is_err() {
                return Ok(());
            }
            write_file(&dir, &m, &raw)
        })
        .await;
    match done {
        Ok(Ok(())) => {}
        Ok(Err(err)) => tracing::warn!(%err, "plugin offer not kept on disk"),
        Err(err) => tracing::warn!(%err, "plugin offer not kept on disk"),
    }
}

/// Forget `m`'s build's file: its component could not confirm it.
pub(crate) async fn remove(state: &Arc<AppState>, m: &Manifest) {
    let (dir, sha) = (dir(state), m.wasm.sha256.to_string());
    let done = state
        .plugin_runtime
        .offers_disk
        .run(move || remove_file(&dir, &sha))
        .await;
    if let Ok(Err(err)) = done {
        tracing::warn!(plugin = %m.id, %err, "kept plugin offer not removed");
    }
}

/// Blocking: remove the file for `sha256` from `dir`, never through a link
/// put where the folder was (the file it would delete is not this
/// daemon's). A missing folder or file is nothing to do.
fn remove_file(dir: &Path, sha256: &str) -> std::io::Result<()> {
    let Some(path) = file_for(dir, sha256) else {
        return Ok(());
    };
    match owned_dir(dir) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    }
    match std::fs::remove_file(&path) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

/// Drop the files of builds that are not in the catalog now.
pub(crate) async fn sweep(state: &Arc<AppState>) {
    let keep: HashSet<String> = super::catalog(state)
        .iter()
        .map(|m| m.wasm.sha256.to_string())
        .collect();
    let dir = dir(state);
    let swept = state
        .plugin_runtime
        .offers_disk
        .run(move || sweep_dir(&dir, &keep))
        .await;
    if let Ok(n) = swept {
        if n > 0 {
            tracing::info!(removed = n, "offers of builds no longer installed removed");
        }
    }
}

/// Blocking: the file for `sha256`, if it is one this format reads, under
/// the cap, and says it is that build's.
fn read_file(dir: &Path, sha256: &str, id: &str) -> Option<RawOffer> {
    let path = file_for(dir, sha256)?;
    match owned_dir(dir) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return None,
        Err(err) => {
            tracing::warn!(plugin = %id, dir = %dir.display(), %err, "kept plugin offers not read");
            return None;
        }
    }
    let bytes = match crate::persist::read_bounded(&path, FILE_MAX) {
        Bounded::Ok(bytes) => bytes,
        Bounded::Missing => return None,
        Bounded::TooLarge => {
            tracing::warn!(plugin = %id, path = %path.display(), "kept plugin offer over its cap; ignored");
            return None;
        }
        Bounded::Io(err) => {
            tracing::warn!(plugin = %id, path = %path.display(), %err, "kept plugin offer unreadable");
            return None;
        }
    };
    match serde_json::from_slice::<OfferFile>(&bytes) {
        Ok(file) if file.format == FORMAT && file.sha256 == sha256 => Some(file.offer),
        Ok(_) => {
            tracing::warn!(plugin = %id, "kept plugin offer is another build's; ignored");
            None
        }
        Err(err) => {
            tracing::warn!(plugin = %id, %err, "kept plugin offer is not one; ignored");
            None
        }
    }
}

/// Blocking: write `raw` as `m`'s build's file.
fn write_file(dir: &Path, m: &Manifest, raw: &RawOffer) -> Result<(), String> {
    let path = file_for(dir, &m.wasm.sha256)
        .ok_or_else(|| format!("{}: the build's digest is not a SHA-256", m.id))?;
    let bytes = serde_json::to_vec(&OfferFile {
        format: FORMAT,
        plugin: m.id.clone(),
        version: m.version.clone(),
        sha256: m.wasm.sha256.to_string(),
        offer: raw.clone(),
    })
    .map_err(|e| e.to_string())?;
    if bytes.len() > FILE_MAX {
        return Err(format!(
            "{}'s offer is {} KiB, over the {} KiB kept",
            m.id,
            bytes.len() >> 10,
            FILE_MAX >> 10
        ));
    }
    private_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    crate::persist::atomic_write_json(&path, bytes).map_err(|e| format!("{e:#}"))
}

/// The directory, created readable by the daemon's user only; an existing
/// one is tightened to that.
fn private_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)?;
    owned_dir(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if std::fs::symlink_metadata(dir)?.mode() & 0o077 != 0 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

/// `dir` is a real folder (not a link) owned by the daemon's user: what is
/// read from it reaches agents, and what is written there must not land in
/// someone else's folder.
fn owned_dir(dir: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(dir)?;
    if !meta.is_dir() {
        return Err(std::io::Error::other(
            "is not a folder (a link or a file is there)",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != nix::unistd::geteuid().as_raw() {
            return Err(std::io::Error::other("is not owned by the daemon's user"));
        }
    }
    Ok(())
}

/// Blocking: remove every entry of `dir` but the files of the builds in
/// `keep` (a leftover temp file included); how many went.
fn sweep_dir(dir: &Path, keep: &HashSet<String>) -> usize {
    if owned_dir(dir).is_err() {
        return 0;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let kept = name
            .to_str()
            .and_then(|n| n.strip_suffix(".json"))
            .is_some_and(|sha| keep.contains(sha));
        let is_file = entry.file_type().is_ok_and(|t| t.is_file());
        if kept || !is_file {
            continue;
        }
        match std::fs::remove_file(entry.path()) {
            Ok(()) => removed += 1,
            Err(err) => {
                tracing::warn!(path = %entry.path().display(), %err, "old plugin offer not removed")
            }
        }
    }
    removed
}

#[cfg(test)]
pub(crate) fn file_for_tests(state: &AppState, sha256: &str) -> PathBuf {
    file_for(&dir(state), sha256).expect("a SHA-256")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(label: &str) -> PathBuf {
        chimaera_core::test_support::temp_path(format!(
            "chimaera-offers-test-{}-{label}-{}",
            std::process::id(),
            &chimaera_core::generate_token()[..8]
        ))
    }

    fn raw() -> RawOffer {
        RawOffer {
            tools: vec![RawTool {
                name: "echo".into(),
                description: "Echo it back.".into(),
                input_schema: r#"{"type":"object"}"#.into(),
            }],
            instructions: Some("Use echo.".into()),
        }
    }

    #[test]
    fn a_kept_offer_reads_back_only_for_its_own_build() {
        let dir = temp("roundtrip");
        let m = crate::plugins::test_catalog::fixture();
        write_file(&dir, &m, &raw()).unwrap();
        assert_eq!(read_file(&dir, &m.wasm.sha256, &m.id), Some(raw()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        // Another build's digest names another file: none here.
        let other = "0".repeat(64);
        assert_eq!(read_file(&dir, &other, &m.id), None);
        // A file under this build's name that says it is another's.
        let path = file_for(&dir, &other).unwrap();
        let text = std::fs::read_to_string(file_for(&dir, &m.wasm.sha256).unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        assert_eq!(read_file(&dir, &other, &m.id), None);
        // Not JSON, another format, over the cap: ignored.
        std::fs::write(&path, b"{not json").unwrap();
        assert_eq!(read_file(&dir, &other, &m.id), None);
        let mut file: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(file_for(&dir, &m.wasm.sha256).unwrap()).unwrap(),
        )
        .unwrap();
        file["format"] = 2.into();
        let mine = file_for(&dir, &m.wasm.sha256).unwrap();
        std::fs::write(&mine, file.to_string()).unwrap();
        assert_eq!(read_file(&dir, &m.wasm.sha256, &m.id), None);
        std::fs::write(&mine, vec![b' '; FILE_MAX + 1]).unwrap();
        assert_eq!(read_file(&dir, &m.wasm.sha256, &m.id), None);
        // Nothing but a SHA-256 names a file.
        assert!(file_for(&dir, "../x").is_none());
        assert!(file_for(&dir, &"A".repeat(64)).is_none());
    }

    #[test]
    fn an_offer_over_the_cap_is_not_written() {
        let dir = temp("big");
        let m = crate::plugins::test_catalog::fixture();
        let mut big = raw();
        big.tools[0].description = "d".repeat(FILE_MAX);
        assert!(write_file(&dir, &m, &big).is_err());
        assert!(!file_for(&dir, &m.wasm.sha256).unwrap().exists());
    }

    /// An existing folder others can read is tightened; a link in its
    /// place is neither written through nor read.
    #[cfg(unix)]
    #[test]
    fn the_folder_is_private_and_never_a_link() {
        use std::os::unix::fs::PermissionsExt;
        let m = crate::plugins::test_catalog::fixture();
        let dir = temp("open");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        write_file(&dir, &m, &raw()).unwrap();
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);

        let elsewhere = temp("elsewhere");
        write_file(&elsewhere, &m, &raw()).unwrap();
        let link = temp("link");
        std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
        let err = write_file(&link, &m, &raw()).unwrap_err();
        assert!(err.contains("not a folder"), "{err}");
        assert_eq!(read_file(&link, &m.wasm.sha256, &m.id), None);
        assert_eq!(sweep_dir(&link, &HashSet::new()), 0);
        assert!(remove_file(&link, &m.wasm.sha256).is_err());
        assert!(file_for(&elsewhere, &m.wasm.sha256).unwrap().exists());
        // The real folder's file goes; a missing one is nothing to do.
        remove_file(&elsewhere, &m.wasm.sha256).unwrap();
        assert!(!file_for(&elsewhere, &m.wasm.sha256).unwrap().exists());
        remove_file(&elsewhere, &m.wasm.sha256).unwrap();
        remove_file(&temp("absent"), &m.wasm.sha256).unwrap();
    }

    #[test]
    fn the_sweep_keeps_only_the_builds_named() {
        let dir = temp("sweep");
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = ("a".repeat(64), "b".repeat(64));
        for name in [
            format!("{a}.json"),
            format!("{b}.json"),
            format!("{b}.json.tmp"),
            "stray".into(),
        ] {
            std::fs::write(dir.join(name), b"{}").unwrap();
        }
        std::fs::create_dir(dir.join("sub")).unwrap();
        let keep: HashSet<String> = [a.clone()].into();
        assert_eq!(sweep_dir(&dir, &keep), 3);
        let mut left: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, vec![format!("{a}.json"), "sub".to_string()]);
        assert_eq!(sweep_dir(&temp("missing"), &keep), 0);
    }
}
