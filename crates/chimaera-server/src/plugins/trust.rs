//! Trust: who approved what a plugin can do, and whether it may run here.
//! Design: docs/design/plugin-platform-plan.md §2 ("Trust and verification").
//!
//! - **Standing.** A build is *verified* when the lock covers it (the
//!   release chimaera pins, byte for byte, or a sandboxed first-party update
//!   whose capability digest is the one the lock recorded) or covered it
//!   once (a release `plugins/plugins.history` lists, byte for byte: the
//!   lock pinned it before, so a newer chimaera moving the pin on doesn't
//!   turn it off; evidence embedded in the binary, never per-host state),
//!   *trusted* when
//!   a trust record covers it (the user approved exactly that capability
//!   digest from that source), and *untrusted* otherwise: it stays installed
//!   and off until the user trusts what it can do.
//! - **Trust records** live in `<data dir>/plugins/trust.json` (small,
//!   capped, rewritten atomically): `{id, source, caps, version, granted_ms,
//!   how}`. A record covers a digest, not a version: an update that asks for
//!   nothing new needs no new answer. The first daemon to read no file
//!   writes one that trusts every copy already installed (they were the
//!   user's own installs, from before chimaera asked); a file that doesn't
//!   parse trusts nothing (fail closed) until the user trusts again.
//! - **Admission** (`admit`): an install, update or rollback runs only a
//!   build that is verified, trusted, a subset of the covered build it
//!   replaces, or confirmed by the caller with the digest the user was shown
//!   (`trust`). Anything else is refused with `409` and the capabilities to
//!   show (`needs_trust`), so the window or the CLI can ask and try again. A
//!   privileged plugin's answer is its name typed out, except a curated one
//!   (its id in the lock, the release from the lock's repository: `curated`,
//!   `checked_version`): the lock names it, so a click answers.
//! - **Policy** (`policy`): the host setting `plugins.allowUnverified` and a
//!   machine-wide `/etc/chimaera/policy.json` (`allowUnverified`,
//!   `allowPrivileged`, `blocked`), which can only tighten. A file that
//!   doesn't parse fails closed: no unverified and no privileged plugin. On
//!   Windows it is `%ProgramData%\chimaera\policy.json`, counted only when
//!   it and its folder are owned by SYSTEM, Administrators or
//!   TrustedInstaller and no one else may change or replace them (any user
//!   may create that folder); otherwise it is ignored, with a warning.
//! - **Holds** (`hold`): why a loaded plugin may not run here — blocked
//!   (the kill switch or the policy's list), refused by policy, or untrusted.
//!   `active` never returns a held plugin.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use axum::extract::{Path as AxPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::capabilities::Tier;
use super::revoke::{self, Block, Level};
use super::{Manifest, Refusal};
use crate::AppState;

const TRUST_FILE: &str = "trust.json";
const RECORDS_MAX: usize = 512;
/// Read cap for `trust.json`: `RECORDS_MAX` records of an id, a source (a
/// `path:` source is up to PATH_MAX), a digest and a version — ~8 KiB each
/// pretty-printed at the worst, a few hundred bytes in practice — plus one
/// skip and one allowed block per installed plugin. Past 8 MiB the file is
/// not one this daemon wrote, and it fails closed like a corrupt one.
pub(crate) const TRUST_MAX: usize = 8 << 20;
/// The machine-wide policy (an admin's; users can't loosen it).
#[cfg(unix)]
fn policy_file() -> PathBuf {
    PathBuf::from("/etc/chimaera/policy.json")
}

/// Windows keeps machine-wide configuration under `%ProgramData%`. Every
/// user may create a folder there and owns what they create, so the file
/// counts only when an administrator put it there (`machine::vetted`).
#[cfg(windows)]
fn policy_file() -> PathBuf {
    std::env::var_os("ProgramData")
        .filter(|d| !d.is_empty())
        .map_or_else(|| PathBuf::from(r"C:\ProgramData"), PathBuf::from)
        .join("chimaera")
        .join("policy.json")
}
/// Whether a machine policy file on Windows is an administrator's.
#[cfg(windows)]
mod machine {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;

    use windows_sys::Win32::Foundation::{LocalFree, ERROR_SUCCESS, GENERIC_ALL, GENERIC_WRITE};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, GetSecurityInfo, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        GetAce, ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, INHERIT_ONLY_ACE,
        OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_APPEND_DATA, FILE_DELETE_CHILD, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_WRITE_DATA, READ_CONTROL,
        WRITE_DAC, WRITE_OWNER,
    };

    /// SYSTEM, Administrators, TrustedInstaller, and OWNER RIGHTS (which
    /// speaks for an owner already required to be one of those).
    const TRUSTED: [&str; 4] = [
        "S-1-5-18",
        "S-1-5-32-544",
        "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
        "S-1-3-4",
    ];
    const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
    const ACCESS_ALLOWED_CALLBACK_ACE_TYPE: u8 = 9;
    const ACCESS_ALLOWED_OBJECT_ACE_TYPE: u8 = 5;
    const ACCESS_ALLOWED_CALLBACK_OBJECT_ACE_TYPE: u8 = 11;
    /// Rights that let someone replace or remove the folder or a name in it.
    /// Adding a new file is not among them: `ProgramData`'s inherited
    /// default gives every user that, and it can't touch a file already
    /// there.
    const FOLDER_RIGHTS: u32 =
        GENERIC_ALL | GENERIC_WRITE | WRITE_DAC | WRITE_OWNER | DELETE | FILE_DELETE_CHILD;
    /// Rights that let someone change, replace or remove the file.
    const FILE_RIGHTS: u32 = GENERIC_ALL
        | GENERIC_WRITE
        | WRITE_DAC
        | WRITE_OWNER
        | DELETE
        | FILE_WRITE_DATA
        | FILE_APPEND_DATA;

    /// `Ok` when the file at `path` and its folder are owned by SYSTEM,
    /// Administrators or TrustedInstaller, no one else may change or replace
    /// either, neither is a link, and the file has one name. `NotFound` when
    /// there is none, whoever owns the folder: the file is opened first, so
    /// an absent policy is never reported as a refused one. Blocking.
    pub(super) fn vetted(path: &Path) -> std::io::Result<()> {
        let parent = path
            .parent()
            .ok_or_else(|| std::io::Error::other("no folder"))?;
        let file = open(path, false)?;
        let folder = open(parent, true)?;
        admin_only(&folder, FOLDER_RIGHTS).map_err(|why| denied(format!("its folder {why}")))?;
        if crate::fs::file_hard_linked(&file)? {
            return Err(denied("it has other hard links".into()));
        }
        admin_only(&file, FILE_RIGHTS).map_err(denied)
    }

    fn denied(why: String) -> std::io::Error {
        std::io::Error::new(std::io::ErrorKind::PermissionDenied, why)
    }

    /// `path` itself, never a link's target, opened to read its security.
    fn open(path: &Path, folder: bool) -> std::io::Result<std::fs::File> {
        let mut flags = FILE_FLAG_OPEN_REPARSE_POINT;
        if folder {
            flags |= FILE_FLAG_BACKUP_SEMANTICS;
        }
        let file = std::fs::OpenOptions::new()
            .access_mode(READ_CONTROL | FILE_READ_ATTRIBUTES)
            .custom_flags(flags)
            .open(path)?;
        let meta = file.metadata()?;
        if meta.file_type().is_symlink() {
            return Err(denied(format!("{} is a link", path.display())));
        }
        if meta.is_dir() != folder {
            return Err(denied(format!(
                "{} is not a {}",
                path.display(),
                if folder { "folder" } else { "file" }
            )));
        }
        Ok(file)
    }

    /// Whether `file`'s owner is trusted and its DACL grants `rights` to no
    /// one else; the reason when not.
    pub(super) fn admin_only(file: &std::fs::File, rights: u32) -> Result<(), String> {
        let mut owner: PSID = std::ptr::null_mut();
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: the handle is `file`'s for the call; the out pointers point
        // into `sd`, which is freed once below and never read after.
        let err = unsafe {
            GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                std::ptr::null_mut(),
                &mut dacl,
                std::ptr::null_mut(),
                &mut sd,
            )
        };
        if err != ERROR_SUCCESS {
            return Err(format!(
                "can't be checked ({})",
                std::io::Error::from_raw_os_error(err as i32)
            ));
        }
        // SAFETY: `owner` and `dacl` point into `sd`, alive until the free.
        let verdict = unsafe { judge(owner, dacl, rights) };
        // SAFETY: `sd` came from GetSecurityInfo and is freed once.
        unsafe { LocalFree(sd) };
        verdict
    }

    /// # Safety
    /// `owner` and `dacl` are null or valid for the call.
    unsafe fn judge(owner: PSID, dacl: *const ACL, rights: u32) -> Result<(), String> {
        let owner = unsafe { sid_string(owner) }.ok_or("has no owner")?;
        if !TRUSTED.contains(&owner.as_str()) {
            return Err(format!("is owned by {owner}"));
        }
        if dacl.is_null() {
            return Err("has no access list (everyone may change it)".into());
        }
        let count = u32::from(unsafe { (*dacl).AceCount });
        for i in 0..count {
            let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
            if unsafe { GetAce(dacl, i, &mut ace) } == 0 || ace.is_null() {
                return Err("has an access list that can't be read".into());
            }
            let header = unsafe { &*ace.cast::<ACE_HEADER>() };
            if u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0 {
                continue;
            }
            match header.AceType {
                ACCESS_ALLOWED_ACE_TYPE | ACCESS_ALLOWED_CALLBACK_ACE_TYPE => {
                    // The callback form lays out header, mask and SID alike.
                    let allowed = ace.cast::<ACCESS_ALLOWED_ACE>();
                    if unsafe { (*allowed).Mask } & rights == 0 {
                        continue;
                    }
                    let sid = unsafe { std::ptr::addr_of_mut!((*allowed).SidStart) }.cast();
                    let who = unsafe { sid_string(sid) }.unwrap_or_else(|| "?".into());
                    if !TRUSTED.contains(&who.as_str()) {
                        return Err(format!("may be changed by {who}"));
                    }
                }
                ACCESS_ALLOWED_OBJECT_ACE_TYPE | ACCESS_ALLOWED_CALLBACK_OBJECT_ACE_TYPE => {
                    return Err("has a directory-service grant, never set on a file".into());
                }
                // Denials only narrow; audit and label entries grant nothing.
                _ => {}
            }
        }
        Ok(())
    }

    /// # Safety
    /// `sid` is null or a valid SID for the call.
    unsafe fn sid_string(sid: PSID) -> Option<String> {
        if sid.is_null() {
            return None;
        }
        let mut text: *mut u16 = std::ptr::null_mut();
        if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 || text.is_null() {
            return None;
        }
        let mut len = 0;
        while unsafe { *text.add(len) } != 0 {
            len += 1;
        }
        let out = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) });
        unsafe { LocalFree(text.cast()) };
        Some(out)
    }
}

const POLICY_MAX: usize = 64 << 10;
/// How often the policy file is looked at (a stat; it is read again only
/// when that changed). Not tied to `update.autoCheck`: that setting is the
/// user's opt-out from network calls, and an admin's policy is neither.
const POLICY_TICK: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(crate) struct Record {
    pub(crate) id: String,
    /// `github:<owner/repo>` (lowercase) or `path:<absolute dir>`.
    pub(crate) source: String,
    /// The capability digest the user approved.
    pub(crate) caps: String,
    /// The version they approved it at (for the record; it covers others).
    pub(crate) version: String,
    pub(crate) granted_ms: u64,
    /// `prompt` (the user's answer), `subset` (asked for no more than a
    /// covered build it replaced), `grandfathered` (installed before
    /// chimaera asked).
    pub(crate) how: String,
}

/// A soft-blocked build the user switched back on anyway.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct AllowedBlock {
    id: String,
    sha256: String,
    granted_ms: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct TrustFile {
    schema: u32,
    #[serde(default)]
    records: Vec<Record>,
    /// id → the version whose growth the user skipped (its update isn't
    /// offered again).
    #[serde(default)]
    skipped: BTreeMap<String, String>,
    #[serde(default)]
    allowed_blocks: Vec<AllowedBlock>,
}

#[derive(Debug, Default)]
struct TrustStore {
    file: TrustFile,
    /// Why the file on disk couldn't be read: nothing it said is trusted.
    broken: Option<String>,
}

/// `allowPrivileged`: which plugins that run programs a host allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Privileged {
    All,
    Verified,
    None,
}

impl Privileged {
    fn as_str(self) -> &'static str {
        match self {
            Privileged::All => "all",
            Privileged::Verified => "verified",
            Privileged::None => "none",
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct PolicyPlugins {
    #[serde(default)]
    allow_unverified: Option<bool>,
    #[serde(default)]
    allow_privileged: Option<Privileged>,
    #[serde(default)]
    blocked: Vec<String>,
}

/// What the machine-wide file says (`Default`: there is none).
#[derive(Debug, Clone, Default)]
struct FilePolicy {
    present: bool,
    plugins: PolicyPlugins,
    /// It didn't parse: fail closed.
    error: Option<String>,
}

/// What tells one policy file from another without reading it: its inode
/// (an atomic replace makes a new one), size and both times (an edit in
/// place within the same second still moves ctime's nanoseconds). `None`:
/// there is none, or it can't be looked at — the read then decides.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PolicyStamp {
    dev: u64,
    ino: u64,
    len: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
}

#[cfg(unix)]
fn policy_stamp(path: &Path) -> Option<PolicyStamp> {
    use std::os::unix::fs::MetadataExt;
    let md = std::fs::metadata(path).ok()?;
    Some(PolicyStamp {
        dev: md.dev(),
        ino: md.ino(),
        len: md.len(),
        mtime: (md.mtime(), md.mtime_nsec()),
        ctime: (md.ctime(), md.ctime_nsec()),
    })
}

/// Windows: the volume serial and file index stand in for dev and inode (a
/// replace makes a new index), the last-write time (100 ns ticks) for
/// mtime, and the creation time for ctime, which Windows doesn't keep.
#[cfg(windows)]
fn policy_stamp(path: &Path) -> Option<PolicyStamp> {
    let file = std::fs::File::open(path).ok()?;
    let info = crate::fs::handle_info(&file).ok()?;
    let ticks = |t: windows_sys::Win32::Foundation::FILETIME| {
        ((u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)) as i64
    };
    Some(PolicyStamp {
        dev: u64::from(info.dwVolumeSerialNumber),
        ino: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        len: (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow),
        mtime: (ticks(info.ftLastWriteTime), 0),
        ctime: (ticks(info.ftCreationTime), 0),
    })
}

/// One policy tick: a policy file that changed is read again, and what it
/// now refuses stops at once (instances, jobs, offers — `revoke::apply`,
/// which re-applies the kill switch's lists with it). Whether it changed.
pub(crate) async fn policy_tick(state: &Arc<AppState>) -> bool {
    let reading = state.clone();
    let changed =
        tokio::task::spawn_blocking(move || reading.plugin_guard.reload_policy_if_changed())
            .await
            .unwrap_or(false);
    if changed {
        tracing::info!("plugin policy file changed: applied");
        revoke::apply(state).await;
    }
    changed
}

/// The policy tick, every `POLICY_TICK` for the daemon's life (spawned by
/// `update::run_checker`, whatever `update.autoCheck` says).
pub(crate) async fn watch_policy(state: Arc<AppState>) {
    let mut every = tokio::time::interval(POLICY_TICK);
    every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    every.tick().await;
    loop {
        every.tick().await;
        policy_tick(&state).await;
    }
}

fn load_policy_file(path: &Path) -> FilePolicy {
    #[derive(Deserialize)]
    struct Top {
        #[serde(default)]
        plugins: Option<PolicyPlugins>,
    }
    // Only the machine-wide path is vetted: `CHIMAERA_POLICY_FILE` and a
    // test's file are the user's own choice for their own daemon.
    #[cfg(windows)]
    if path == policy_file() {
        match machine::vetted(path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return FilePolicy::default(),
            Err(err) => {
                tracing::warn!(path = %path.display(), %err, "plugin policy file ignored: not put there by an administrator");
                return FilePolicy::default();
            }
        }
    }
    let bytes = match crate::persist::read_bounded(path, POLICY_MAX) {
        crate::persist::Bounded::Missing => return FilePolicy::default(),
        crate::persist::Bounded::Ok(bytes) => Ok(bytes),
        crate::persist::Bounded::TooLarge => Err(format!("over its {} KiB cap", POLICY_MAX >> 10)),
        crate::persist::Bounded::Io(err) => Err(err.to_string()),
    };
    let parsed = bytes.and_then(|b| serde_json::from_slice::<Top>(&b).map_err(|e| e.to_string()));
    match parsed {
        Ok(top) => FilePolicy {
            present: true,
            plugins: top.plugins.unwrap_or_default(),
            error: None,
        },
        Err(err) => {
            tracing::error!(path = %path.display(), %err, "plugin policy file unreadable: unverified and privileged plugins are refused");
            FilePolicy {
                present: true,
                plugins: PolicyPlugins::default(),
                error: Some(format!("{}: {err}", path.display())),
            }
        }
    }
}

/// The policy in force: the host setting and the machine-wide file.
#[derive(Debug, Clone)]
pub(crate) struct Policy {
    pub(crate) allow_unverified: bool,
    pub(crate) allow_privileged: Privileged,
    pub(crate) blocked: BTreeSet<String>,
    /// A machine-wide file is in force.
    pub(crate) managed: bool,
    /// The machine-wide file didn't parse (the policy failed closed).
    pub(crate) error: Option<String>,
}

impl Policy {
    pub(crate) fn json(&self) -> Value {
        json!({
            "allow_unverified": self.allow_unverified,
            "allow_privileged": self.allow_privileged.as_str(),
            "managed": self.managed,
            "error": self.error,
        })
    }
}

/// The trust records, the policy file and the kill switch (on `AppState`).
pub(crate) struct Guard {
    path: PathBuf,
    store: Mutex<TrustStore>,
    /// Trust writes, one at a time, each writing the store as it is then.
    writing: tokio::sync::Mutex<()>,
    policy_path: RwLock<PathBuf>,
    policy_file: RwLock<FilePolicy>,
    /// What the policy file looked like when it was last read.
    policy_seen: Mutex<Option<PolicyStamp>>,
    pub(crate) revoked: RwLock<revoke::Revocations>,
}

impl Guard {
    /// Read the trust records (writing the first file when there is none),
    /// the policy file and the revocation lists (blocking; boot).
    pub(crate) fn load(catalog: &super::Catalog) -> Guard {
        let path = catalog.root.join(TRUST_FILE);
        // Oversized or unreadable fails closed like a corrupt file: only a
        // MISSING file grandfathers what is installed. A trust the user
        // grants afterwards rewrites the file (the module doc's rule).
        let store = match crate::persist::read_bounded(&path, TRUST_MAX) {
            crate::persist::Bounded::Ok(bytes) => match serde_json::from_slice::<TrustFile>(&bytes)
            {
                Ok(file) if file.schema == 1 => TrustStore { file, broken: None },
                Ok(file) => TrustStore {
                    file: TrustFile::default(),
                    broken: Some(format!("unknown schema {}", file.schema)),
                },
                Err(err) => TrustStore {
                    file: TrustFile::default(),
                    broken: Some(err.to_string()),
                },
            },
            crate::persist::Bounded::Missing => {
                let store = TrustStore {
                    file: grandfathered(catalog),
                    broken: None,
                };
                if let Err(err) = write_file(&path, &store.file) {
                    tracing::warn!(%err, "plugin trust records not written");
                }
                store
            }
            crate::persist::Bounded::TooLarge => TrustStore {
                file: TrustFile::default(),
                broken: Some(format!("over its {} MiB cap", TRUST_MAX >> 20)),
            },
            crate::persist::Bounded::Io(err) => TrustStore {
                file: TrustFile::default(),
                broken: Some(err.to_string()),
            },
        };
        if let Some(err) = &store.broken {
            tracing::error!(path = %path.display(), %err, "plugin trust records unreadable: no third-party plugin runs until trusted again");
        }
        let policy_path = std::env::var_os("CHIMAERA_POLICY_FILE")
            .map(PathBuf::from)
            .unwrap_or_else(policy_file);
        Guard {
            path,
            store: Mutex::new(store),
            writing: tokio::sync::Mutex::new(()),
            policy_seen: Mutex::new(policy_stamp(&policy_path)),
            policy_file: RwLock::new(load_policy_file(&policy_path)),
            policy_path: RwLock::new(policy_path),
            revoked: RwLock::new(revoke::Revocations::load(&catalog.root)),
        }
    }

    fn trusts(&self, id: &str, source: &str, caps: &str) -> bool {
        crate::lock(&self.store)
            .file
            .records
            .iter()
            .any(|r| r.id == id && r.source == source && r.caps == caps)
    }

    pub(crate) fn skipped(&self, id: &str) -> Option<String> {
        crate::lock(&self.store).file.skipped.get(id).cloned()
    }

    fn block_allowed(&self, id: &str, sha256: &str) -> bool {
        crate::lock(&self.store)
            .file
            .allowed_blocks
            .iter()
            .any(|a| a.id == id && a.sha256 == sha256)
    }

    /// Re-read the machine-wide policy file (blocking).
    pub(crate) fn reload_policy(&self) {
        let path = super::read(&self.policy_path).clone();
        *crate::lock(&self.policy_seen) = policy_stamp(&path);
        *super::write(&self.policy_file) = load_policy_file(&path);
    }

    /// Re-read the policy file when it changed since it was last read
    /// (created, removed, rewritten or replaced); whether it did
    /// (blocking: one stat, and a read only on a change).
    pub(crate) fn reload_policy_if_changed(&self) -> bool {
        let path = super::read(&self.policy_path).clone();
        if *crate::lock(&self.policy_seen) == policy_stamp(&path) {
            return false;
        }
        self.reload_policy();
        true
    }

    /// Tests only: read the policy from `path` instead.
    #[cfg(test)]
    pub(crate) fn set_policy_path_for_tests(&self, path: PathBuf) {
        *super::write(&self.policy_path) = path;
        self.reload_policy();
    }
}

fn write_file(path: &Path, file: &TrustFile) -> anyhow::Result<()> {
    let text = serde_json::to_vec_pretty(file)?;
    crate::persist::atomic_write_json(path, text)
}

/// The first trust file: every copy already installed that the lock
/// doesn't cover, trusted as it is — the user installed each of them.
fn grandfathered(catalog: &super::Catalog) -> TrustFile {
    let now = crate::timeline::now_ms();
    let records = catalog
        .installed_copies()
        .iter()
        .filter(|c| !c.manifest.origin.first_party)
        .map(|c| Record {
            id: c.manifest.id.clone(),
            source: source_of(&c.manifest),
            caps: c.manifest.caps.digest(),
            version: c.manifest.version.clone(),
            granted_ms: now,
            how: "grandfathered".into(),
        })
        .collect();
    TrustFile {
        schema: 1,
        records,
        ..Default::default()
    }
}

/// Write the store as it is now (off the reactor, one write at a time).
async fn persist(state: &AppState) -> Result<(), Refusal> {
    let _one = state.plugin_guard.writing.lock().await;
    let (path, file) = {
        let store = crate::lock(&state.plugin_guard.store);
        (state.plugin_guard.path.clone(), store.file.clone())
    };
    tokio::task::spawn_blocking(move || write_file(&path, &file))
        .await
        .map_err(|e| Refusal::internal(format!("the trust write failed: {e}")))?
        .map_err(|e| Refusal::internal(format!("could not save the trust records: {e:#}")))?;
    crate::lock(&state.plugin_guard.store).broken = None;
    Ok(())
}

fn now_record(m: &Manifest, source: String, how: &str) -> Record {
    Record {
        id: m.id.clone(),
        source,
        caps: m.caps.digest(),
        version: m.version.clone(),
        granted_ms: crate::timeline::now_ms(),
        how: how.into(),
    }
}

/// Add `record` (replacing the same id + source), keeping the newest
/// `RECORDS_MAX`.
fn insert(state: &AppState, record: Record) {
    let mut store = crate::lock(&state.plugin_guard.store);
    let records = &mut store.file.records;
    records.retain(|r| !(r.id == record.id && r.source == record.source && r.caps == record.caps));
    records.push(record);
    if records.len() > RECORDS_MAX {
        records.sort_by_key(|r| std::cmp::Reverse(r.granted_ms));
        records.truncate(RECORDS_MAX);
    }
    store.file.schema = 1;
}

/// Where an installed copy came from, as a trust record names it.
pub(crate) fn source_of(m: &Manifest) -> String {
    if let Some(dir) = &m.origin.local_path {
        return format!("path:{}", chimaera_core::paths::wire_path(dir));
    }
    match m
        .origin
        .source_github
        .as_deref()
        .or(m.release.as_ref().map(|r| r.github.as_str()))
    {
        Some(repo) => format!("github:{}", repo.to_ascii_lowercase()),
        None => "unknown".into(),
    }
}

/// A source as the trust prompt shows it.
fn source_words(source: &str) -> String {
    match source.split_once(':') {
        Some(("github", repo)) => format!("github.com/{repo}"),
        Some(("path", dir)) => format!("a local build in {dir}"),
        _ => "an unknown source".into(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Standing {
    Verified,
    Trusted,
    Untrusted,
}

impl Standing {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Standing::Verified => "verified",
            Standing::Trusted => "trusted",
            Standing::Untrusted => "untrusted",
        }
    }
}

/// The lock covers `m`'s capabilities: its entry is sandboxed and records
/// exactly this digest (a privileged plugin is covered only at the pin).
fn lock_covers(m: &Manifest) -> bool {
    super::lock_entry(&m.id).is_some_and(|l| {
        l.tier == Tier::Sandboxed.as_str()
            && m.caps.tier() == Tier::Sandboxed
            && m.caps.digest() == l.caps
    })
}

/// `id` `version` from `source`, with these two files, is a release the lock
/// pinned before (`plugins/plugins.history`) — from the lock's repository,
/// byte for byte: never another release with the same capabilities.
pub(crate) fn past_pin(
    id: &str,
    source: &str,
    version: &str,
    wasm_sha256: &str,
    toml_sha256: &str,
) -> bool {
    super::lock_entry(id).is_some_and(|l| {
        source == format!("github:{}", l.repo.to_ascii_lowercase())
            && super::was_pinned(id, version, wasm_sha256, toml_sha256)
    })
}

/// How a loaded build stands (see the module header).
pub(crate) fn standing(state: &AppState, m: &Manifest) -> Standing {
    // A test build's catalog extras aren't installed copies: the test put
    // them there.
    #[cfg(test)]
    if m.origin.path.is_none() {
        return Standing::Trusted;
    }
    if m.origin.first_party {
        let pinned =
            super::lock_entry(&m.id).is_some_and(|l| l.version == m.version && m.origin.verified);
        if pinned || lock_covers(m) {
            return Standing::Verified;
        }
        // A release the lock pinned before, its files still the ones
        // released (checked against the kept SHA256SUMS at every load).
        if m.origin.verified
            && m.origin.fault.is_none()
            && past_pin(
                &m.id,
                &source_of(m),
                &m.version,
                &m.wasm.sha256,
                &m.origin.toml_sha256,
            )
        {
            return Standing::Verified;
        }
    }
    if state
        .plugin_guard
        .trusts(&m.id, &source_of(m), &m.caps.digest())
    {
        return Standing::Trusted;
    }
    Standing::Untrusted
}

/// The policy in force (the host setting read from the settings cache: no
/// disk read on the reactor).
pub(crate) fn policy(state: &AppState) -> Policy {
    let setting = crate::lock(&state.settings)
        .map_cached()
        .get("plugins.allowUnverified")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let file = super::read(&state.plugin_guard.policy_file).clone();
    let closed = file.error.is_some();
    Policy {
        allow_unverified: setting && !closed && file.plugins.allow_unverified.unwrap_or(true),
        allow_privileged: if closed {
            Privileged::None
        } else {
            file.plugins.allow_privileged.unwrap_or(Privileged::All)
        },
        blocked: file.plugins.blocked.iter().cloned().collect(),
        managed: file.present,
        error: file.error,
    }
}

/// The block on `m` in force: the kill switch's (a soft one the user
/// allowed doesn't count) or the host policy's list.
pub(crate) fn block(state: &AppState, m: &Manifest) -> Option<Block> {
    let listed = super::read(&state.plugin_guard.revoked).block(&m.id, &m.version, &m.wasm.sha256);
    if let Some(b) = listed {
        if b.level == Level::Hard || !state.plugin_guard.block_allowed(&m.id, &m.wasm.sha256) {
            return Some(b);
        }
    }
    policy(state).blocked.contains(&m.id).then(|| Block {
        level: Level::Hard,
        reason: "this host's policy blocks it".into(),
    })
}

/// Why a loaded plugin may not run here.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Hold {
    Blocked(Block),
    Policy(String),
    Untrusted,
}

/// What a policy refuses of a build in `standing` at `tier`, in words.
fn refused_by(policy: &Policy, standing: Standing, tier: Tier) -> Option<String> {
    if tier == Tier::Privileged {
        match policy.allow_privileged {
            Privileged::None => {
                return Some("this host allows no plugin that runs programs".into())
            }
            Privileged::Verified if standing != Standing::Verified => {
                return Some("this host allows only verified plugins that run programs".into())
            }
            _ => {}
        }
    }
    (standing != Standing::Verified && !policy.allow_unverified)
        .then(|| "this host only allows verified plugins".into())
}

pub(crate) fn hold(state: &AppState, m: &Manifest) -> Option<Hold> {
    if let Some(b) = block(state, m) {
        return Some(Hold::Blocked(b));
    }
    let standing = standing(state, m);
    if let Some(why) = refused_by(&policy(state), standing, m.caps.tier()) {
        return Some(Hold::Policy(why));
    }
    (standing == Standing::Untrusted).then_some(Hold::Untrusted)
}

/// The card's trust fields: `tier`, `caps` and `can` (from the manifest,
/// `manifest_fields`), plus `standing` and, when the plugin is held, `hold`
/// (`{kind: blocked|policy|untrusted, reason?, level?}`).
pub(crate) fn wire(state: &AppState, m: &Manifest, v: &mut Value) {
    v["standing"] = json!(standing(state, m).as_str());
    // A copy that can't run at all says why once (its `fault`), not also
    // that it waits for trust it couldn't use.
    let held = if m.origin.fault.is_some() {
        None
    } else {
        hold(state, m)
    };
    v["hold"] = match held {
        None => Value::Null,
        Some(Hold::Blocked(b)) => {
            json!({"kind": "blocked", "level": b.level.as_str(), "reason": b.reason})
        }
        Some(Hold::Policy(why)) => json!({"kind": "policy", "reason": why}),
        Some(Hold::Untrusted) => json!({"kind": "untrusted"}),
    };
    if let Some(skipped) = state.plugin_guard.skipped(&m.id) {
        v["skipped_version"] = json!(skipped);
    }
}

/// A build on its way in: an install, an update or a rollback.
pub(crate) struct Incoming<'a> {
    pub(crate) m: &'a Manifest,
    /// Where it comes from (`source_of`'s words).
    pub(crate) source: String,
    pub(crate) wasm_sha256: &'a str,
    /// Its `plugin.toml`'s sha256 (what the release's `SHA256SUMS` lists,
    /// the fetched manifest checked against it; an installed copy's own).
    pub(crate) toml_sha256: &'a str,
    /// The release the lock pins, its bytes checked against the lock.
    pub(crate) pinned: bool,
}

/// How an admitted build is covered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Admitted {
    Verified,
    /// Trusted, and how (`Record::how`): a new record to write, or an
    /// existing one (`None`).
    Trusted(Option<&'static str>),
}

/// Whether `incoming` may be installed here, as `token` (the digest the
/// user was shown and confirmed, if they were asked) allows. See the
/// module header; the refusal carries what to show (`needs_trust`).
pub(crate) fn admit(
    state: &AppState,
    incoming: &Incoming<'_>,
    token: Option<&str>,
) -> Result<Admitted, Refusal> {
    let m = incoming.m;
    if let Some(b) =
        super::read(&state.plugin_guard.revoked).block(&m.id, &m.version, incoming.wasm_sha256)
    {
        return Err(Refusal::invalid(format!(
            "Chimaera blocked {} {}: {}",
            m.name, m.version, b.reason
        ))
        .with(json!({"blocked": revoke::block_json(&b)})));
    }
    let policy = policy(state);
    if policy.blocked.contains(&m.id) {
        return Err(Refusal::new(
            StatusCode::FORBIDDEN,
            format!("this host's policy blocks {}", m.name),
        ));
    }
    let digest = m.caps.digest();
    let first_party_source = super::lock_entry(&m.id)
        .is_some_and(|l| incoming.source == format!("github:{}", l.repo.to_ascii_lowercase()));
    let verified = incoming.pinned
        || (first_party_source && lock_covers(m))
        || past_pin(
            &m.id,
            &incoming.source,
            &m.version,
            incoming.wasm_sha256,
            incoming.toml_sha256,
        );
    let standing = if verified {
        Standing::Verified
    } else {
        Standing::Trusted
    };
    if let Some(why) = refused_by(&policy, standing, m.caps.tier()) {
        return Err(Refusal::new(
            StatusCode::FORBIDDEN,
            format!("{} can't be installed: {why}", m.name),
        )
        .with(json!({"policy": policy.json()})));
    }
    if verified {
        return Ok(Admitted::Verified);
    }
    if state.plugin_guard.trusts(&m.id, &incoming.source, &digest) {
        return Ok(Admitted::Trusted(None));
    }
    // The build it replaces, if that one was covered and came from the same
    // place: asking for no more than it is no new question. Except where
    // only the lock vouched for a privileged build: the lock covers its pin
    // alone, so a later release asks (privileged updates come through the
    // lock, plan §17).
    let running = super::manifest(state, &m.id)
        .filter(|r| source_of(r) == incoming.source && standing_ok(state, r));
    let lock_only = |r: &Manifest| {
        m.caps.tier() == Tier::Privileged
            && crate::plugins::trust::standing(state, r) == Standing::Verified
    };
    if running
        .as_ref()
        .is_some_and(|r| r.caps.covers(&m.caps) && !lock_only(r))
    {
        return Ok(Admitted::Trusted(Some("subset")));
    }
    if token == Some(digest.as_str()) {
        return Ok(Admitted::Trusted(Some("prompt")));
    }
    Err(needs_trust(
        m,
        &incoming.source,
        incoming.wasm_sha256,
        running.as_deref(),
        token.is_some(),
    ))
}

/// Whether `m` from `source` would be admitted without asking (an update
/// offer's dry run: no answer, no file hashes, nothing written).
pub(crate) fn admits_unasked(state: &AppState, m: &Manifest, source: &str) -> bool {
    admit(
        state,
        &Incoming {
            m,
            source: source.to_string(),
            wasm_sha256: "",
            toml_sha256: "",
            pinned: false,
        },
        None,
    )
    .is_ok()
}

/// A covered build that isn't blocked (its capabilities can vouch for a
/// smaller update).
fn standing_ok(state: &AppState, m: &Manifest) -> bool {
    standing(state, m) != Standing::Untrusted && block(state, m).is_none()
}

/// The 409 a trust prompt answers: what `m` from `source` can do, what it
/// asks for beyond `running` (the build it would replace), and the digest
/// to confirm with.
pub(crate) fn needs_trust(
    m: &Manifest,
    source: &str,
    wasm_sha256: &str,
    running: Option<&Manifest>,
    stale_token: bool,
) -> Refusal {
    let grown = running.map(|r| m.caps.beyond(&r.caps));
    // From the curated list's own repository: the maintainers checked
    // another version of it, so it is confirmed with a click, never typed.
    let pin = super::lock_entry(&m.id)
        .filter(|l| source == format!("github:{}", l.repo.to_ascii_lowercase()));
    let message = if stale_token {
        format!(
            "what {} {} can do changed since you looked — review it again",
            m.name, m.version
        )
    } else if let Some(l) = pin {
        let relation = if super::releases::newer(&m.version, &l.version) {
            "is newer than"
        } else {
            "isn't"
        };
        let more = match (running, grown.as_ref()) {
            (Some(r), Some(g)) if !g.is_empty() => {
                format!(", and would do more than {}", r.version)
            }
            _ => String::new(),
        };
        format!(
            "{} {} {relation} the version Chimaera has checked ({}){more}",
            m.name, m.version, l.version
        )
    } else if let (Some(r), Some(g)) = (running, grown.as_ref()) {
        if g.is_empty() {
            format!("{} {} needs your trust to run", m.name, m.version)
        } else {
            format!(
                "{} {} would do more than {}: allow it to update",
                m.name, m.version, r.version
            )
        }
    } else {
        format!(
            "{} {} isn't verified by the Chimaera maintainers: trust what it can do to install it",
            m.name, m.version
        )
    };
    let tier = m.caps.tier();
    Refusal::conflict(message).with(json!({"trust": {
        "id": m.id,
        "name": m.name,
        "version": m.version,
        "source": source_words(source),
        "tier": tier.as_str(),
        "caps": m.caps.digest(),
        "can": m.caps.lines_json(),
        "grown": grown.map(|g| g.lines_json()),
        "from_version": running.map(|r| r.version.clone()),
        "sha256": wasm_sha256,
        // A privileged plugin is confirmed by typing its name, unless it is
        // curated: then the lock already names it, and a click confirms.
        "confirm": (tier == Tier::Privileged && pin.is_none()).then(|| m.name.clone()),
        "curated": pin.is_some(),
        // The version the maintainers checked (the lock's pin), when curated.
        "checked_version": pin.map(|l| l.version.clone()),
    }}))
}

/// After an admitted install or update: the trust record it earned, and the
/// activity line. The skip of a version the user has now taken is dropped.
pub(crate) async fn after_admit(
    state: &AppState,
    m: &Manifest,
    source: &str,
    admitted: Admitted,
) -> Result<(), Refusal> {
    if let Admitted::Trusted(Some(how)) = admitted {
        insert(state, now_record(m, source.to_string(), how));
        crate::lock(&state.plugin_guard.store)
            .file
            .skipped
            .remove(&m.id);
        persist(state).await?;
        super::activity::record(
            state,
            &m.id,
            json!({"kind": "trust", "version": m.version, "caps": m.caps.digest(), "how": how}),
        )
        .await;
    }
    Ok(())
}

#[derive(Deserialize)]
pub(crate) struct TrustBody {
    /// The capability digest the user was shown and confirmed (`trust`,
    /// as the install and update routes name it, is read the same).
    #[serde(default, alias = "trust")]
    caps: Option<String>,
    /// Switch a soft-blocked build back on (its sha256 is the one running).
    #[serde(default)]
    allow_block: bool,
}

/// POST /plugins/{pid}/trust {caps} — trust what the installed build can
/// do (its card's Trust), or {allow_block: true} — run a soft-blocked build
/// anyway. Either takes effect at once; windows are told.
pub(crate) async fn trust_route(
    State(state): State<Arc<AppState>>,
    AxPath(pid): AxPath<String>,
    Json(body): Json<TrustBody>,
) -> Response {
    let Some(m) = super::manifest(&state, &pid) else {
        return super::not_installed(&pid).into_response();
    };
    if body.allow_block {
        let listed =
            super::read(&state.plugin_guard.revoked).block(&m.id, &m.version, &m.wasm.sha256);
        match listed {
            Some(b) if b.level == Level::Soft => {
                {
                    // One allowance per build: asking again only renews it.
                    let mut store = crate::lock(&state.plugin_guard.store);
                    let allowed = &mut store.file.allowed_blocks;
                    allowed.retain(|a| !(a.id == m.id && a.sha256 == *m.wasm.sha256));
                    allowed.push(AllowedBlock {
                        id: m.id.clone(),
                        sha256: m.wasm.sha256.to_string(),
                        granted_ms: crate::timeline::now_ms(),
                    });
                }
                if let Err(r) = persist(&state).await {
                    return r.into_response();
                }
                super::activity::record(
                    &state,
                    &m.id,
                    json!({"kind": "allow-block", "version": m.version, "reason": b.reason}),
                )
                .await;
            }
            Some(_) => {
                return Refusal::conflict(format!(
                    "Chimaera blocked {} {} for good: update or remove it",
                    m.name, m.version
                ))
                .into_response()
            }
            None => return Refusal::conflict(format!("{} isn't blocked", m.name)).into_response(),
        }
    } else {
        let digest = m.caps.digest();
        if body.caps.as_deref() != Some(digest.as_str()) {
            let source = source_of(&m);
            return needs_trust(&m, &source, &m.wasm.sha256, Some(&m), body.caps.is_some())
                .into_response();
        }
        let refused = refused_by(&policy(&state), Standing::Trusted, m.caps.tier());
        if let Some(why) = refused {
            return Refusal::new(
                StatusCode::FORBIDDEN,
                format!("{} can't run here: {why}", m.name),
            )
            .into_response();
        }
        insert(&state, now_record(&m, source_of(&m), "prompt"));
        if let Err(r) = persist(&state).await {
            return r.into_response();
        }
        super::activity::record(
            &state,
            &m.id,
            json!({"kind": "trust", "version": m.version, "caps": digest, "how": "prompt"}),
        )
        .await;
    }
    state.plugin_runtime.forget_plugin(&m.id);
    // Trusted now: compiled, and its offer asked and kept, before a session
    // or a window first needs it (`warm` skips a build still held).
    super::runtime::warm(&state, Some(m.id.clone()), std::time::Duration::ZERO);
    super::releases::announce(&state);
    Json(json!({"id": pid, "plugin": super::entry_json(&state, &pid)})).into_response()
}

/// DELETE /plugins/{pid}/trust — withdraw every trust record for `pid`
/// (and any soft block allowed): a plugin the lock doesn't cover goes off
/// in every workspace at once, its instances dropped.
pub(crate) async fn untrust_route(
    State(state): State<Arc<AppState>>,
    AxPath(pid): AxPath<String>,
) -> Response {
    if !super::valid_id(&pid) {
        return super::not_found("unknown plugin");
    }
    // A build the lock vouches for (its pin, or one it pinned before) holds
    // no trust of the user's: withdrawing would do nothing, so say so.
    let holds_any = {
        let store = crate::lock(&state.plugin_guard.store);
        store.file.records.iter().any(|r| r.id == pid)
            || store.file.allowed_blocks.iter().any(|a| a.id == pid)
    };
    if !holds_any {
        if let Some(m) = super::manifest(&state, &pid) {
            if standing(&state, &m) == Standing::Verified {
                return Refusal::conflict(format!(
                    "{} {} is verified by Chimaera's curated list, so there is no trust of yours to withdraw — switch it off or remove it",
                    m.name, m.version
                ))
                .into_response();
            }
        }
    }
    {
        let mut store = crate::lock(&state.plugin_guard.store);
        store.file.records.retain(|r| r.id != pid);
        store.file.allowed_blocks.retain(|a| a.id != pid);
    }
    if let Err(r) = persist(&state).await {
        return r.into_response();
    }
    state.plugin_runtime.forget_plugin(&pid);
    // Its programs stop with its trust, wherever they run, and what it
    // published goes.
    super::jobs::cancel_where(&state, &pid, None);
    crate::lock(&state.plugin_platform.surfaces).forget_plugin(&pid);
    crate::lock(&state.knowledge).forget_provider(&pid, None);
    super::activity::record(&state, &pid, json!({"kind": "untrust"})).await;
    super::releases::announce(&state);
    Json(json!({"id": pid, "plugin": super::entry_json(&state, &pid)})).into_response()
}

#[derive(Deserialize)]
pub(crate) struct SkipBody {
    version: String,
}

/// POST /plugins/{pid}/skip {version} — Skip this version: an update that
/// asks for more is not offered again at that version (the build that
/// runs keeps running).
pub(crate) async fn skip_route(
    State(state): State<Arc<AppState>>,
    AxPath(pid): AxPath<String>,
    Json(body): Json<SkipBody>,
) -> Response {
    let Some(m) = super::manifest(&state, &pid) else {
        return super::not_installed(&pid).into_response();
    };
    if super::plugin_version(&body.version).is_err() {
        return super::bad_request("version is MAJOR.MINOR.PATCH");
    }
    crate::lock(&state.plugin_guard.store)
        .file
        .skipped
        .insert(m.id.clone(), body.version.clone());
    if let Err(r) = persist(&state).await {
        return r.into_response();
    }
    super::activity::record(
        &state,
        &m.id,
        json!({"kind": "skip", "version": body.version}),
    )
    .await;
    super::releases::announce(&state);
    Json(json!({"id": pid, "plugin": super::entry_json(&state, &pid)})).into_response()
}

/// A Remove: the user's answers about `id` go with it (a later install of
/// the id is a new question). A failed write is logged; the records in
/// memory are gone either way.
pub(crate) async fn forget(state: &AppState, id: &str) {
    {
        let mut store = crate::lock(&state.plugin_guard.store);
        store.file.records.retain(|r| r.id != id);
        store.file.allowed_blocks.retain(|a| a.id != id);
        store.file.skipped.remove(id);
    }
    if let Err(r) = persist(state).await {
        tracing::warn!(plugin = id, error = %r.message, "trust records not updated after a remove");
    }
}

/// Tests only: why the trust file on disk isn't trusted, if it isn't.
#[cfg(test)]
pub(crate) fn broken_for_tests(state: &AppState) -> Option<String> {
    crate::lock(&state.plugin_guard.store).broken.clone()
}

/// Tests only: the records in force.
#[cfg(test)]
pub(crate) fn records_for_tests(state: &AppState) -> Vec<Record> {
    crate::lock(&state.plugin_guard.store).file.records.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_policy_file_tightens_and_fails_closed() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-policy-{}-{}",
            std::process::id(),
            crate::timeline::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("policy.json");
        assert!(!load_policy_file(&path).present, "none: nothing tightened");
        std::fs::write(
            &path,
            r#"{"plugins": {"allowUnverified": false, "allowPrivileged": "verified", "blocked": ["x"]}}"#,
        )
        .unwrap();
        let p = load_policy_file(&path);
        assert!(p.present && p.error.is_none());
        assert_eq!(p.plugins.allow_unverified, Some(false));
        assert_eq!(p.plugins.allow_privileged, Some(Privileged::Verified));
        std::fs::write(&path, r#"{"plugins": {"allowUnverified": fals"#).unwrap();
        assert!(load_policy_file(&path).error.is_some(), "a syntax error");
        std::fs::write(&path, r#"{"plugins": {"allowEverything": true}}"#).unwrap();
        assert!(load_policy_file(&path).error.is_some(), "an unknown key");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A policy file in a folder its user owns is not an administrator's,
    /// whether or not the test runs elevated: the user's own grant on the
    /// folder (and an unelevated user's ownership) refuses it. The system's
    /// own files pass, owned by TrustedInstaller and writable by no user.
    #[cfg(windows)]
    #[test]
    fn a_machine_policy_counts_only_when_an_administrator_put_it_there() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-policy-owner-{}-{}",
            std::process::id(),
            crate::timeline::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("policy.json");
        let missing = machine::vetted(&path).unwrap_err();
        assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);
        std::fs::write(&path, r#"{"plugins": {"blocked": ["x"]}}"#).unwrap();
        let refused = machine::vetted(&path).unwrap_err();
        assert_eq!(
            refused.kind(),
            std::io::ErrorKind::PermissionDenied,
            "{refused}"
        );

        // `hosts`: one name (most System32 files are also linked into
        // WinSxS), owned by SYSTEM in a TrustedInstaller folder.
        let hosts = std::env::var_os("SystemRoot")
            .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
            .join(r"System32\drivers\etc\hosts");
        machine::vetted(&hosts).expect("a system file is an administrator's");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn what_a_policy_refuses() {
        let open = Policy {
            allow_unverified: true,
            allow_privileged: Privileged::All,
            blocked: BTreeSet::new(),
            managed: false,
            error: None,
        };
        assert_eq!(refused_by(&open, Standing::Trusted, Tier::Privileged), None);
        let verified_only = Policy {
            allow_unverified: false,
            ..open.clone()
        };
        assert!(refused_by(&verified_only, Standing::Trusted, Tier::Sandboxed).is_some());
        assert_eq!(
            refused_by(&verified_only, Standing::Verified, Tier::Sandboxed),
            None
        );
        let no_programs = Policy {
            allow_privileged: Privileged::None,
            ..open.clone()
        };
        assert!(refused_by(&no_programs, Standing::Verified, Tier::Privileged).is_some());
        let verified_programs = Policy {
            allow_privileged: Privileged::Verified,
            ..open
        };
        assert!(refused_by(&verified_programs, Standing::Trusted, Tier::Privileged).is_some());
        assert_eq!(
            refused_by(&verified_programs, Standing::Verified, Tier::Privileged),
            None
        );
    }

    /// A past pin matches on every part: the id, the lock's repository, the
    /// version, and both files. Identical bytes under another version, or
    /// from another source, are not it.
    #[test]
    fn a_past_pin_is_matched_on_version_source_and_both_files() {
        let (w, t) = ("a".repeat(64), "b".repeat(64));
        let toml = "id = \"unit-past\"\nname = \"U\"\nversion = \"2.0.0\"\nsummary = \"x\"\napi = \"0.1\"\n";
        let m = super::super::parse_manifest(toml).unwrap();
        super::super::pin_for_tests(super::super::Locked {
            id: "unit-past".into(),
            name: "U".into(),
            summary: "x".into(),
            category: "writing".into(),
            version: "2.0.0".into(),
            repo: "Acme/Unit-Past".into(),
            sha256_wasm: "c".repeat(64),
            sha256_toml: "d".repeat(64),
            tier: m.caps.tier().as_str().into(),
            caps: m.caps.digest(),
        });
        super::super::history_for_tests(super::super::PastPin {
            id: "unit-past".into(),
            version: "1.0.0".into(),
            sha256_wasm: w.clone(),
            sha256_toml: t.clone(),
        });
        let src = "github:acme/unit-past";
        assert!(past_pin("unit-past", src, "1.0.0", &w, &t));
        assert!(
            !past_pin("unit-past", src, "1.0.1", &w, &t),
            "the version counts"
        );
        assert!(!past_pin("unit-past", src, "1.0.0", &"e".repeat(64), &t));
        assert!(!past_pin("unit-past", src, "1.0.0", &w, &"e".repeat(64)));
        assert!(!past_pin(
            "unit-past",
            "github:other/unit-past",
            "1.0.0",
            &w,
            &t
        ));
        assert!(!past_pin("unit-past", "path:/x", "1.0.0", &w, &t));
        assert!(!past_pin("nobody", src, "1.0.0", &w, &t), "not a lock id");
    }

    /// The embedded history parses, names each (id, version) once, and
    /// only plugins the lock lists or that were retired.
    #[test]
    fn the_embedded_history_parses_and_names_only_known_plugins() {
        let text = include_str!("../../../../plugins/plugins.history");
        let pins = super::super::parse_history(text).expect("plugins.history parses");
        assert!(!pins.is_empty());
        for p in &pins {
            assert!(
                super::super::lock_entries().iter().any(|l| l.id == p.id)
                    || super::super::retired::of(&p.id).is_some(),
                "{} is neither in the lock nor retired",
                p.id
            );
        }
        let twice = "[[pinned]]\nid = \"x\"\nversion = \"1.0.0\"\nsha256_wasm = \"{a}\"\nsha256_toml = \"{a}\"\n"
            .replace("{a}", &"a".repeat(64));
        assert!(super::super::parse_history(&format!("{twice}{twice}"))
            .unwrap_err()
            .contains("twice"));
        assert!(super::super::parse_history("[[pinned]]\nid = \"x\"\n").is_err());
    }

    /// A file a dev build wrote with keys this daemon doesn't keep (an
    /// earlier `pinned` list and its flag) still reads: unknown keys are
    /// ignored, and they vouch for nothing.
    #[test]
    fn a_trust_file_with_keys_no_longer_kept_still_reads() {
        let text =
            r#"{"schema": 1, "records": [], "pinned": [{"id": "x"}], "pinned_backfill": true}"#;
        let file: TrustFile = serde_json::from_str(text).unwrap();
        assert_eq!(file.schema, 1);
        assert!(file.records.is_empty());
    }

    #[test]
    fn sources_read_as_the_prompt_says_them() {
        assert_eq!(source_words("github:acme/x"), "github.com/acme/x");
        assert_eq!(
            source_words("path:/home/me/x"),
            "a local build in /home/me/x"
        );
    }

    /// A sandboxed first-party update is verified only while the lock
    /// records its digest: starting to change documents is a new digest, so
    /// it loses that standing until the lock is bumped. Shown on mycelium's
    /// pinned release, first moved to 0.5 with the same capabilities.
    #[test]
    fn a_first_party_update_that_starts_writing_leaves_the_lock() {
        let toml = crate::plugins::test_catalog::dist_test_text("mycelium/plugin.toml");
        let pinned = super::super::parse_manifest(&toml).unwrap();
        assert!(lock_covers(&pinned), "the lock records the pinned release");
        // 0.1 implied file reads; 0.5 says them. Same atoms, same digest.
        let on_05 = toml.replacen("api = \"0.1\"", "api = \"0.5\"", 1).replacen(
            "[access]\n",
            "[access]\nfiles = \"read\"\n",
            1,
        );
        let moved = super::super::parse_manifest(&on_05).unwrap();
        assert_eq!(moved.caps.digest(), pinned.caps.digest());
        assert!(lock_covers(&moved));
        let writing = super::super::parse_manifest(&on_05.replacen(
            "[access]\n",
            "[access]\nwrites = [\"*.pptx\"]\n",
            1,
        ))
        .unwrap();
        assert_eq!(writing.caps.tier(), Tier::Sandboxed);
        assert!(!lock_covers(&writing), "a new capability is not the lock's");
        let grown: Vec<String> = writing
            .caps
            .beyond(&moved.caps)
            .lines()
            .into_iter()
            .map(|l| l.text)
            .collect();
        assert_eq!(
            grown,
            [
                "Changes *.pptx files in this workspace, never over a newer version on disk; it \
              can't add macros, embedded objects, run-program actions or links other than web and mail \
              links"
            ]
        );
    }
}
