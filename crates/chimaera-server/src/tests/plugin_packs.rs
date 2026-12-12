//! Data packs (API 0.6) through the routes, with a local release host and
//! archives built here: a pack installs into its own slot, lists one row
//! per pack, reads through `packs::read` and nowhere else; a wrong sha256,
//! a link (symbolic or hard), a device, a FIFO, too many entries or a file
//! over the cap installs nothing and leaves nothing; execute bits are
//! stripped; an update that changes a pack is not read until it is
//! installed again; a held plugin installs no pack; two packs of one tool
//! install and remove independently; the program-tool routes refuse a data
//! tool. A slot keeps one version: an update removes the old one once the
//! new one is current and never under a read, a failed update keeps it,
//! Remove takes every version in one step and waits for a read, and what
//! an earlier update or a stopped removal left is swept at the next install
//! and at daemon start. A path deeper than a pack may have is refused.

use std::io::Write as _;
use std::sync::OnceLock;

use serde_json::{json, Value};

use super::plugin_updates::FakeReleases;
use super::support::*;
use crate::plugins::Manifest;
use crate::AppState;

const PID: &str = "test-packs";
/// A prefix of its own: the download override is process-wide, one local
/// server per prefix, so these never fetch from `plugin_jobs`'s server.
const HOST: &str = "https://packs.invalid";

/// The tests here that point the prefix at their own server run one at a
/// time.
static PACK_DOWNLOADS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A tar entry: name, type, body, link target, mode.
type TarEntry<'a> = (&'a str, tar::EntryType, Vec<u8>, &'a str, u32);

fn tar_gz(entries: &[TarEntry]) -> Vec<u8> {
    let mut out = tar::Builder::new(Vec::new());
    for (name, kind, body, link, mode) in entries {
        let mut h = tar::Header::new_gnu();
        h.set_path(name).unwrap();
        if !link.is_empty() {
            h.set_link_name(link).unwrap();
        }
        h.set_entry_type(*kind);
        h.set_mode(*mode);
        h.set_mtime(0);
        h.set_uid(0);
        h.set_gid(0);
        h.set_size(body.len() as u64);
        h.set_cksum();
        out.append(&h, body.as_slice()).unwrap();
    }
    let tar = out.into_inner().unwrap();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&tar).unwrap();
    gz.finish().unwrap()
}

/// A zip of `(name, body, link)`: a non-empty `link` makes a symbolic link
/// to it.
fn zip_of(entries: &[(String, Vec<u8>, &str)]) -> Vec<u8> {
    use zip::write::SimpleFileOptions;
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored)
        .unix_permissions(0o644);
    for (name, body, link) in entries {
        if link.is_empty() {
            out.start_file(name.as_str(), options).unwrap();
            out.write_all(body).unwrap();
        } else {
            out.add_symlink(name.as_str(), *link, options).unwrap();
        }
    }
    out.finish().unwrap().into_inner()
}

fn sha256(bytes: &[u8]) -> String {
    crate::fs::sha256_hex(bytes)
}

/// One pack: its id, version, the bytes served, the sha256 declared, how
/// it unpacks.
struct Pack {
    id: &'static str,
    version: &'static str,
    bytes: Vec<u8>,
    declared: String,
    unpack: &'static str,
}

impl Pack {
    fn new(id: &'static str, version: &'static str, bytes: Vec<u8>, unpack: &'static str) -> Self {
        Pack {
            id,
            version,
            declared: sha256(&bytes),
            bytes,
            unpack,
        }
    }

    fn path(&self) -> String {
        format!("/{}-{}.{}", self.id, self.version, self.unpack)
    }

    fn toml(&self) -> String {
        format!(
            "[[tools.packs]]\nid = \"{id}\"\nname = \"Pack {id}\"\nversion = \"{version}\"\n\
             platform = \"any\"\nurl = \"{HOST}{path}\"\nsha256 = \"{sha}\"\nsize = {size}\n\
             unpack = \"{unpack}\"\n",
            id = self.id,
            version = self.version,
            path = self.path(),
            sha = self.declared,
            size = self.bytes.len(),
            unpack = self.unpack,
        )
    }
}

struct Archives {
    packs: Vec<Pack>,
    /// `upd`'s next release (not in the manifest; the update test swaps it
    /// in).
    upd_next: Pack,
    manifest: String,
}

/// Built once per test process, so every test registers the same manifest
/// (the test catalog keeps the first registration of an id).
fn archives() -> &'static Archives {
    static ARCHIVES: OnceLock<Archives> = OnceLock::new();
    ARCHIVES.get_or_init(|| {
        use tar::EntryType::{Char, Directory, Fifo, Link, Regular, Symlink};
        let good = tar_gz(&[
            ("svg/", Directory, vec![], "", 0o755),
            ("svg/a.svg", Regular, b"<svg/>".to_vec(), "", 0o644),
            (
                "run.sh",
                Regular,
                b"#!/bin/sh\necho hi\n".to_vec(),
                "",
                0o755,
            ),
            ("index.json", Regular, b"0123456789".to_vec(), "", 0o644),
        ]);
        let zipped = zip_of(&[
            ("readme.txt".into(), b"hello".to_vec(), ""),
            ("sub/b.txt".into(), b"bee".to_vec(), ""),
        ]);
        let many: Vec<(String, Vec<u8>, &str)> = (0..=crate::plugins::toolchain::PACK_ENTRIES_MAX)
            .map(|i| (format!("f{i}"), Vec::new(), ""))
            .collect();
        let big = vec![0u8; crate::plugins::toolchain::PACK_FILE_MAX as usize + 1];
        // A path of `n` components: folders `d`, then the file `f`.
        let nested = |n: usize| {
            let path = format!("{}f", "d/".repeat(n - 1));
            tar_gz(&[(path.as_str(), Regular, b"deep".to_vec(), "", 0o644)])
        };
        let depth = crate::plugins::toolchain::PACK_DEPTH_MAX;
        let mut wrong = Pack::new("wrongsum", "1.0.0", good.clone(), "tar.gz");
        wrong.declared = sha256(b"another file");
        let packs = vec![
            Pack::new("good", "1.0.0", good, "tar.gz"),
            Pack::new("zipped", "2.0.0", zipped, "zip"),
            wrong,
            Pack::new(
                "link",
                "1.0.0",
                tar_gz(&[
                    ("a", Regular, b"a".to_vec(), "", 0o644),
                    ("b", Symlink, vec![], "a", 0o777),
                ]),
                "tar.gz",
            ),
            Pack::new(
                "ziplink",
                "1.0.0",
                zip_of(&[("a".into(), b"a".to_vec(), ""), ("b".into(), vec![], "a")]),
                "zip",
            ),
            Pack::new(
                "hardlink",
                "1.0.0",
                tar_gz(&[
                    ("a", Regular, b"a".to_vec(), "", 0o644),
                    ("b", Link, vec![], "a", 0o644),
                ]),
                "tar.gz",
            ),
            Pack::new(
                "device",
                "1.0.0",
                tar_gz(&[("dev", Char, vec![], "", 0o644)]),
                "tar.gz",
            ),
            Pack::new(
                "fifo",
                "1.0.0",
                tar_gz(&[("p", Fifo, vec![], "", 0o644)]),
                "tar.gz",
            ),
            Pack::new("many", "1.0.0", zip_of(&many), "zip"),
            Pack::new(
                "big",
                "1.0.0",
                tar_gz(&[("big.bin", Regular, big, "", 0o644)]),
                "tar.gz",
            ),
            Pack::new(
                "upd",
                "1.0.0",
                tar_gz(&[("v.txt", Regular, b"one".to_vec(), "", 0o644)]),
                "tar.gz",
            ),
            Pack::new("deep", "1.0.0", nested(depth + 1), "tar.gz"),
            Pack::new("deepest", "1.0.0", nested(depth), "tar.gz"),
        ];
        let upd_next = Pack::new(
            "upd",
            "2.0.0",
            tar_gz(&[("v.txt", Regular, b"two".to_vec(), "", 0o644)]),
            "tar.gz",
        );
        let mut manifest = format!(
            "id = \"{PID}\"\nname = \"Test packs\"\nversion = \"0.1.0\"\nsummary = \"x\"\n\
             api = \"0.6\"\n\n[[tools]]\nid = \"icons\"\nname = \"Icon packs\"\nkind = \"data\"\n\
             home = \"{HOST}/home\"\n"
        );
        for p in &packs {
            manifest.push_str(&p.toml());
        }
        Archives {
            packs,
            upd_next,
            manifest,
        }
    })
}

fn pack(id: &str) -> &'static Pack {
    archives().packs.iter().find(|p| p.id == id).unwrap()
}

fn register() -> Arc<Manifest> {
    crate::plugins::test_catalog::add(
        &archives().manifest,
        crate::plugins::test_catalog::fixture_wasm(),
    )
}

/// A fresh state and workspace, the plugin registered, the release host
/// serving every pack (and `upd`'s next release).
async fn setup(label: &str) -> (Arc<AppState>, String, Arc<Manifest>, FakeReleases) {
    let m = register();
    let fake = FakeReleases::start().await;
    for p in archives().packs.iter().chain([&archives().upd_next]) {
        fake.put(&p.path(), p.bytes.clone());
    }
    crate::plugins::toolchain::set_downloads_for_tests(HOST, fake.base());
    let state = test_state();
    let ws = make_workspace(&state, label).await;
    (state, ws, m, fake)
}

async fn install(state: &Arc<AppState>, id: &str) -> (StatusCode, Value) {
    request(
        state,
        Method::POST,
        &format!("/api/v1/plugins/{PID}/tools/icons/packs/{id}/install"),
        None,
    )
    .await
}

async fn remove(state: &Arc<AppState>, id: &str) -> (StatusCode, Value) {
    request(
        state,
        Method::DELETE,
        &format!("/api/v1/plugins/{PID}/tools/icons/packs/{id}"),
        None,
    )
    .await
}

async fn row(state: &Arc<AppState>, id: &str) -> Value {
    let (status, listed) = request(
        state,
        Method::GET,
        &format!("/api/v1/plugins/{PID}/tools"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    listed["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["pack"] == id)
        .cloned()
        .unwrap_or_else(|| panic!("no row for {id}: {listed}"))
}

fn slot(state: &AppState, id: &str) -> PathBuf {
    crate::plugins::toolchain::tools_root(state)
        .join(PID)
        .join(format!("icons+{id}"))
}

/// What a slot's `current` names, as this platform's install writes it (a
/// link on Unix, a small file on Windows).
fn current_of(dir: &std::path::Path) -> String {
    crate::confined::Dir::open(dir)
        .unwrap()
        .read_pointer(
            crate::plugins::packs::CURRENT,
            crate::plugins::packs::POINTER_MAX,
        )
        .unwrap()
}

/// Point `dir`'s `current` at `target`, as an install does.
fn set_current(dir: &std::path::Path, target: &str) {
    crate::confined::Dir::open(dir)
        .unwrap()
        .point(crate::plugins::packs::CURRENT, ".current-test", target)
        .unwrap();
}

/// What is in a slot's folder (empty when it isn't there).
fn entries(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|d| {
            d.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

async fn read(
    state: &Arc<AppState>,
    m: &Manifest,
    ws: &str,
    id: &str,
    path: &str,
) -> Result<Vec<u8>, String> {
    crate::plugins::packs::read(state, m, ws, "icons", id, path, 0, 1 << 20).await
}

async fn activity(state: &Arc<AppState>, kind: &str) -> Value {
    let started = std::time::Instant::now();
    loop {
        let log = crate::plugins::activity::recent(&state.plugin_catalog.root, PID, 50);
        if let Some(e) = log.into_iter().find(|e| e["kind"] == kind) {
            return e;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "no {kind} activity"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn a_pack_installs_lists_reads_and_removes() {
    let _one = PACK_DOWNLOADS.lock().await;
    let (state, ws, m, _fake) = setup("packs-good").await;
    assert_eq!(m.caps.tier().as_str(), "privileged");
    let before = row(&state, "good").await;
    assert_eq!(
        before,
        json!({
            "tool": "icons", "pack": "good", "kind": "data", "name": "Pack good",
            "tool_name": "Icon packs", "version": "1.0.0", "programs": [],
            "installing": false, "progress": null, "installed": null, "current": false,
            "download": {"host": "packs.invalid", "size": pack("good").bytes.len()},
        })
    );
    assert!(read(&state, &m, &ws, "good", "svg/a.svg")
        .await
        .unwrap_err()
        .contains("not installed"));

    let (status, done) = install(&state, "good").await;
    assert_eq!(status, StatusCode::OK, "{done}");
    assert_eq!(done["pack"], "good");
    assert_eq!(done["version"], "1.0.0");
    let after = row(&state, "good").await;
    assert_eq!(after["installed"]["version"], "1.0.0");
    assert_eq!(after["current"], true);
    // `tool-state`'s shape.
    let state_json = crate::plugins::toolchain::tool_json(&state, &m, &m.tools[0]).await;
    assert_eq!(state_json["kind"], "data");
    assert_eq!(state_json["home"], format!("{HOST}/home"));
    let good = state_json["packs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["pack"] == "good")
        .unwrap();
    assert_eq!(good["current"], true);
    assert_eq!(good["installed"]["version"], "1.0.0");
    assert!(state_json.get("programs").is_none());

    // Read through the host, and only there.
    assert_eq!(
        read(&state, &m, &ws, "good", "svg/a.svg").await.unwrap(),
        b"<svg/>"
    );
    assert_eq!(
        crate::plugins::packs::read(&state, &m, &ws, "icons", "good", "index.json", 4, 3)
            .await
            .unwrap(),
        b"456"
    );
    for bad in [
        "../good",
        "/etc/passwd",
        ".chimaera-tool.json",
        "svg/../run.sh",
    ] {
        assert!(read(&state, &m, &ws, "good", bad).await.is_err(), "{bad}");
    }
    assert!(read(&state, &m, &ws, "nope", "svg/a.svg")
        .await
        .unwrap_err()
        .contains("declares no pack"));

    // On disk: its own slot, `current`, a record that says "any" and no
    // bin, and (Unix, where files have modes) no execute bit anywhere.
    let dir = slot(&state, "good");
    assert_eq!(current_of(&dir), "1.0.0");
    let record: Value =
        serde_json::from_slice(&std::fs::read(dir.join("1.0.0/.chimaera-tool.json")).unwrap())
            .unwrap();
    assert_eq!(record["platform"], "any");
    assert_eq!(record["bin"], Value::Null);
    assert_eq!(record["sha256"], pack("good").declared.as_str());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &str| {
            std::fs::metadata(dir.join("1.0.0").join(p))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode("run.sh") & 0o111, 0, "an executable is stripped");
        assert_eq!(mode("index.json") & 0o111, 0);
        assert_eq!(mode("svg") & 0o700, 0o700);
    }
    assert!(!crate::plugins::toolchain::tools_root(&state)
        .join(PID)
        .join("icons")
        .exists());

    // The activity log names the pack.
    let entry = activity(&state, "tool-install").await;
    assert_eq!(entry["pack"], "good");
    assert_eq!(entry["tool"], "icons");
    assert_eq!(entry["url"], format!("{HOST}/good-1.0.0.tar.gz"));

    // The program-tool routes refuse a data tool, in words.
    for method in [Method::POST, Method::DELETE] {
        let url = if method == Method::POST {
            format!("/api/v1/plugins/{PID}/tools/icons/install")
        } else {
            format!("/api/v1/plugins/{PID}/tools/icons")
        };
        let (status, body) = request(&state, method, &url, None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            body["error"],
            "Icon packs is a set of data packs: install or remove one by name"
        );
    }

    // Remove: gone, and no longer read.
    let (status, body) = remove(&state, "good").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["removed"], true);
    assert!(!dir.exists());
    assert!(read(&state, &m, &ws, "good", "svg/a.svg")
        .await
        .unwrap_err()
        .contains("not installed"));
    assert_eq!(activity(&state, "tool-remove").await["pack"], "good");
}

#[tokio::test]
async fn a_wrong_sha256_installs_and_leaves_nothing() {
    let _one = PACK_DOWNLOADS.lock().await;
    let (state, _ws, _m, _fake) = setup("packs-wrongsum").await;
    let (status, body) = install(&state, "wrongsum").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("checksum"),
        "{body}"
    );
    assert_eq!(entries(&slot(&state, "wrongsum")), Vec::<String>::new());
    let entry = activity(&state, "tool-install-failed").await;
    assert_eq!(entry["pack"], "wrongsum");
}

#[tokio::test]
async fn a_hostile_pack_installs_and_leaves_nothing() {
    let _one = PACK_DOWNLOADS.lock().await;
    let (state, _ws, _m, _fake) = setup("packs-hostile").await;
    for (id, why) in [
        ("link", "a link"),
        ("ziplink", "a link"),
        ("hardlink", "a hard link"),
        ("device", "Char"),
        ("fifo", "Fifo"),
        ("many", "more than 65536 entries"),
        ("big", "a file over 16 MiB"),
        ("deep", "a path of more than 32 names"),
    ] {
        let (status, body) = install(&state, id).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{id}: {body}");
        let err = body["error"].as_str().unwrap();
        assert!(err.contains("could not be unpacked"), "{id}: {err}");
        assert!(err.contains(why), "{id}: {err}");
        assert_eq!(
            entries(&slot(&state, id)),
            Vec::<String>::new(),
            "{id} left something"
        );
        assert_eq!(row(&state, id).await["installed"], Value::Null, "{id}");
    }
}

/// The same build with `upd`'s next release declared (what an update that
/// changes only the pack looks like to the host), held to `sha256` when one
/// is given in place of the file's own.
fn next_release(m: &Manifest, sha256: Option<&str>) -> Arc<Manifest> {
    let next = &archives().upd_next;
    let mut updated = m.clone();
    let decl = updated.tools[0]
        .packs
        .iter_mut()
        .find(|p| p.id == "upd")
        .unwrap();
    decl.version = next.version.into();
    decl.url = format!("{HOST}{}", next.path());
    decl.sha256 = sha256.map_or_else(|| next.declared.clone(), str::to_string);
    decl.size = next.bytes.len() as u64;
    Arc::new(updated)
}

/// A folder in a slot as an install leaves a version: one file, and a
/// record of `platform` when one is given.
fn plant(slot: &std::path::Path, version: &str, platform: Option<&str>) {
    let dir = slot.join(version);
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("sub/v.txt"), version.as_bytes()).unwrap();
    if let Some(platform) = platform {
        let record = json!({
            "version": version, "platform": platform, "sha256": sha256(version.as_bytes()),
            "bytes": 5, "bin": null, "installed_ms": 1,
        });
        std::fs::write(dir.join(".chimaera-tool.json"), record.to_string()).unwrap();
    }
}

#[tokio::test]
async fn a_failed_update_keeps_the_installed_pack() {
    let _one = PACK_DOWNLOADS.lock().await;
    let (state, ws, m, _fake) = setup("packs-update-fails").await;
    let (status, body) = install(&state, "upd").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // What an update before a slot kept one version left beside it.
    plant(&slot(&state, "upd"), "0.9.0", Some("any"));

    // The next release, held to a sha256 its file does not have.
    let broken = next_release(&m, Some(&sha256(b"another file")));
    let tool = &broken.tools[0];
    let err =
        crate::plugins::toolchain::install_pack(&state, &broken, tool, tool.pack("upd").unwrap())
            .await
            .unwrap_err();
    assert!(err.contains("checksum"), "{err}");
    // The installed version is still there, current and read; the leftover
    // went at the install's start, failed or not.
    assert_eq!(entries(&slot(&state, "upd")), ["1.0.0", "current"]);
    assert_eq!(read(&state, &m, &ws, "upd", "v.txt").await.unwrap(), b"one");
    assert_eq!(row(&state, "upd").await["installed"]["version"], "1.0.0");
}

#[tokio::test]
async fn an_update_waits_for_a_read_and_a_read_never_sees_it_half_done() {
    let _one = PACK_DOWNLOADS.lock().await;
    let (state, ws, m, _fake) = setup("packs-update-read").await;
    let (status, body) = install(&state, "upd").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let updated = next_release(&m, None);
    let packs = &state.plugin_platform.packs;

    // A read inside the old version: the update downloads and unpacks, then
    // waits; the old version stays whole and current meanwhile.
    let reading = packs.reading_for_tests(PID, "icons+upd").await;
    let update = {
        let (state, updated) = (state.clone(), updated.clone());
        tokio::spawn(async move {
            let tool = &updated.tools[0];
            crate::plugins::toolchain::install_pack(
                &state,
                &updated,
                tool,
                tool.pack("upd").unwrap(),
            )
            .await
        })
    };
    let started = std::time::Instant::now();
    while !entries(&slot(&state, "upd"))
        .iter()
        .any(|n| n.starts_with(".unpack-"))
    {
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!update.is_finished(), "the update waits for the read");
    let dir = slot(&state, "upd");
    assert_eq!(current_of(&dir), "1.0.0");
    assert_eq!(std::fs::read(dir.join("1.0.0/v.txt")).unwrap(), b"one");
    // The read ends: the update lands, and the old folder goes after it.
    drop(reading);
    update.await.unwrap().unwrap();
    assert_eq!(entries(&dir), ["2.0.0", "current"]);
    assert_eq!(
        read(&state, &updated, &ws, "upd", "v.txt").await.unwrap(),
        b"two"
    );

    // While a change has the pack to itself, a read waits and then fails in
    // words the plugin can show, never with part of a file.
    let short = std::time::Duration::from_millis(200);
    packs.set_waits_for_tests(short, short);
    let alone = packs.alone(PID, "icons+upd").await.unwrap();
    let err = read(&state, &updated, &ws, "upd", "v.txt")
        .await
        .unwrap_err();
    assert!(err.contains("is being updated or removed"), "{err}");
    drop(alone);
    assert_eq!(
        read(&state, &updated, &ws, "upd", "v.txt").await.unwrap(),
        b"two"
    );

    // Remove with a read inside that does not end in time: refused, and
    // nothing changed.
    let reading = packs.reading_for_tests(PID, "icons+upd").await;
    let (status, body) = remove(&state, "upd").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("being read"),
        "{body}"
    );
    assert_eq!(entries(&dir), ["2.0.0", "current"]);
    assert_eq!(row(&state, "upd").await["installing"], false);
    // With time to wait, Remove waits for the read (the row says so), then
    // takes the pack in one step.
    packs.set_waits_for_tests(short, std::time::Duration::from_secs(30));
    let removal = {
        let state = state.clone();
        tokio::spawn(async move { remove(&state, "upd").await })
    };
    let started = std::time::Instant::now();
    loop {
        let r = row(&state, "upd").await;
        if r["installing"] == true {
            assert_eq!(r["progress"]["stage"], "removing", "{r}");
            assert_eq!(r["installed"]["version"], "2.0.0", "{r}");
            break;
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(std::fs::read(dir.join("2.0.0/v.txt")).unwrap(), b"two");
    drop(reading);
    let (status, body) = removal.await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["removed"], true);
    assert!(!dir.exists());
    assert_eq!(entries(dir.parent().unwrap()), Vec::<String>::new());
    let r = row(&state, "upd").await;
    assert_eq!(r["installing"], false);
    assert_eq!(r["installed"], Value::Null);
}

#[tokio::test]
async fn reads_during_an_update_get_a_whole_file_or_a_reason() {
    let _one = PACK_DOWNLOADS.lock().await;
    let (state, ws, m, _fake) = setup("packs-update-reads").await;
    let (status, body) = install(&state, "upd").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let updated = next_release(&m, None);
    // Before the update: the old release reads its copy, the new one is
    // told the installed copy is not the one it names.
    assert_eq!(read(&state, &m, &ws, "upd", "v.txt").await.unwrap(), b"one");
    assert!(read(&state, &updated, &ws, "upd", "v.txt")
        .await
        .unwrap_err()
        .contains("now declares"));

    // Real reads, one after another, of the old release's copy and of the
    // new one's, from before the update until after it has landed. A
    // workspace each: a minute's reads are counted per workspace.
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reader = |manifest: Arc<Manifest>, ws: String, whole: &'static [u8]| {
        let (state, done) = (state.clone(), done.clone());
        tokio::spawn(async move {
            let (mut whole_reads, mut reasons) = (0, Vec::new());
            for _ in 0..500 {
                match read(&state, &manifest, &ws, "upd", "v.txt").await {
                    Ok(bytes) => {
                        assert_eq!(bytes, whole, "a read answers the whole file");
                        whole_reads += 1;
                    }
                    Err(err) => reasons.push(err),
                }
                if done.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            (whole_reads, reasons)
        })
    };
    let other_ws = make_workspace(&state, "packs-update-reads-2").await;
    let old = reader(m.clone(), ws.clone(), b"one");
    let new = reader(updated.clone(), other_ws, b"two");
    let tool = &updated.tools[0];
    crate::plugins::toolchain::install_pack(&state, &updated, tool, tool.pack("upd").unwrap())
        .await
        .unwrap();
    // A few more of each after it landed, then the readers stop.
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    done.store(true, std::sync::atomic::Ordering::Relaxed);
    let (_, old_reasons) = old.await.unwrap();
    let (new_whole, new_reasons) = new.await.unwrap();
    assert!(new_whole > 0, "the new copy was read once it landed");
    assert!(!old_reasons.is_empty(), "the old release read on after it");
    // Every refusal is one a plugin can show or retry: the copy is not the
    // one its release names, or the readers were busy. Never a missing
    // file, a missing pack or a copy "chimaera did not make".
    for err in old_reasons.iter().chain(&new_reasons) {
        assert!(
            err.contains("now declares")
                || err.contains("still running")
                || err.contains("is being updated or removed"),
            "{err}"
        );
    }
    assert_eq!(entries(&slot(&state, "upd")), ["2.0.0", "current"]);
}

#[tokio::test]
async fn a_pack_reinstalls_over_itself_and_the_deepest_one_removes() {
    let _one = PACK_DOWNLOADS.lock().await;
    let (state, ws, m, _fake) = setup("packs-reinstall").await;
    // Over itself the new copy takes a folder beside the old one, so
    // `current` moves in one step; the old copy goes, and the next
    // reinstall has the version's own name again.
    for round in 0..3 {
        let (status, body) = install(&state, "good").await;
        assert_eq!(status, StatusCode::OK, "{round}: {body}");
        let names = entries(&slot(&state, "good"));
        assert_eq!(names.len(), 2, "{round}: {names:?}");
        assert_eq!(names[1], "current");
        if round == 1 {
            assert!(names[0].starts_with("1.0.0+"), "{names:?}");
        } else {
            assert_eq!(names[0], "1.0.0");
        }
        assert_eq!(
            read(&state, &m, &ws, "good", "svg/a.svg").await.unwrap(),
            b"<svg/>"
        );
        let r = row(&state, "good").await;
        assert_eq!(r["installed"]["version"], "1.0.0", "{r}");
        assert_eq!(r["current"], true, "{r}");
    }
    // A pack as deep as one may be installs, reads and is removed whole.
    let (status, body) = install(&state, "deepest").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let path = format!(
        "{}f",
        "d/".repeat(crate::plugins::toolchain::PACK_DEPTH_MAX - 1)
    );
    assert_eq!(
        read(&state, &m, &ws, "deepest", &path).await.unwrap(),
        b"deep"
    );
    let (status, body) = remove(&state, "deepest").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["removed"], true);
    let plugin = slot(&state, "deepest").parent().unwrap().to_path_buf();
    assert_eq!(entries(&plugin), ["icons+good"]);
}

#[tokio::test]
async fn remove_takes_every_version_and_a_sweep_takes_what_an_update_left() {
    let _one = PACK_DOWNLOADS.lock().await;
    let (state, ws, m, _fake) = setup("packs-sweep").await;
    let (status, body) = install(&state, "good").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let dir = slot(&state, "good");
    // Beside the current version: two old versions of the pack, a folder
    // that is no version of it, and one with a program tool's record.
    plant(&dir, "0.8.0", Some("any"));
    plant(&dir, "0.9.0", Some("any"));
    plant(&dir, "notes", None);
    plant(&dir, "0.7.0", Some("linux-x86_64"));
    // What a stop between "made current" and "old removed" leaves, and a
    // removed pack's files a stop left in the plugin's folder.
    plant(&dir, ".old-abc-v-0", Some("any"));
    let tools = crate::plugins::toolchain::tools_root(&state);
    plant(&tools.join(PID).join(".gone-abc"), "1.0.0", Some("any"));
    // A program tool's folder is not a pack's slot, whatever is in it.
    plant(&tools.join(PID).join("jq"), "0.9.0", Some("any"));
    plant(&tools.join(PID).join("jq"), "1.0.0", Some("any"));
    set_current(&tools.join(PID).join("jq"), "1.0.0");
    // Another plugin's pack of the same name.
    let other = tools.join("another").join("icons+good");
    plant(&other, "1.0.0", Some("any"));
    set_current(&other, "1.0.0");

    // Daemon start.
    {
        let state = state.clone();
        tokio::task::spawn_blocking(move || crate::plugins::toolchain::sweep_all_leftovers(&state))
            .await
            .unwrap();
    }
    assert_eq!(entries(&dir), ["0.7.0", "1.0.0", "current", "notes"]);
    assert_eq!(entries(&tools.join(PID)), ["icons+good", "jq"]);
    assert_eq!(
        entries(&tools.join(PID).join("jq")),
        ["0.9.0", "1.0.0", "current"]
    );
    assert_eq!(entries(&other), ["1.0.0", "current"]);
    assert_eq!(
        read(&state, &m, &ws, "good", "svg/a.svg").await.unwrap(),
        b"<svg/>"
    );

    // Remove: the whole slot, whatever is current and whatever is beside it.
    plant(&dir, "0.9.0", Some("any"));
    let (status, body) = remove(&state, "good").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["removed"], true);
    assert!(!dir.exists());
    assert_eq!(row(&state, "good").await["installing"], false);
    assert!(read(&state, &m, &ws, "good", "svg/a.svg")
        .await
        .unwrap_err()
        .contains("not installed"));
    // Nothing else of the plugin's went with it, nor another plugin's
    // pack of the same name.
    assert_eq!(entries(&tools.join(PID)), ["jq"]);
    assert_eq!(
        entries(&tools.join(PID).join("jq")),
        ["0.9.0", "1.0.0", "current"]
    );
    assert_eq!(entries(&other), ["1.0.0", "current"]);
    let (status, body) = remove(&state, "good").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["removed"], false);
}

#[tokio::test]
async fn an_update_that_changes_a_pack_is_not_read_until_installed_again() {
    let _one = PACK_DOWNLOADS.lock().await;
    let (state, ws, m, _fake) = setup("packs-update").await;
    let (status, body) = install(&state, "upd").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(read(&state, &m, &ws, "upd", "v.txt").await.unwrap(), b"one");

    assert_eq!(entries(&slot(&state, "upd")), ["1.0.0", "current"]);

    let updated = next_release(&m, None);
    let tool = &updated.tools[0];
    let upd = |v: &Value| {
        v["packs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["pack"] == "upd")
            .cloned()
            .unwrap()
    };
    let stale = upd(&crate::plugins::toolchain::tool_json(&state, &updated, tool).await);
    assert_eq!(stale["current"], false);
    assert_eq!(stale["installed"]["version"], "1.0.0");
    let err = read(&state, &updated, &ws, "upd", "v.txt")
        .await
        .unwrap_err();
    assert!(err.contains("now declares"), "{err}");

    // Installed again: the new copy is current and read.
    let p = tool.pack("upd").unwrap();
    crate::plugins::toolchain::install_pack(&state, &updated, tool, p)
        .await
        .unwrap();
    let fresh = upd(&crate::plugins::toolchain::tool_json(&state, &updated, tool).await);
    assert_eq!(fresh["current"], true);
    assert_eq!(fresh["installed"]["version"], "2.0.0");
    assert_eq!(
        read(&state, &updated, &ws, "upd", "v.txt").await.unwrap(),
        b"two"
    );
    // The old version's folder went with the update: one version a slot.
    assert_eq!(entries(&slot(&state, "upd")), ["2.0.0", "current"]);
    // And the build that declared the old pack no longer reads the new one.
    assert!(read(&state, &m, &ws, "upd", "v.txt")
        .await
        .unwrap_err()
        .contains("now declares"));
}

#[tokio::test]
async fn two_packs_of_one_tool_install_and_remove_independently() {
    let _one = PACK_DOWNLOADS.lock().await;
    let (state, ws, m, _fake) = setup("packs-two").await;
    for id in ["good", "zipped"] {
        let (status, body) = install(&state, id).await;
        assert_eq!(status, StatusCode::OK, "{id}: {body}");
    }
    assert_eq!(
        read(&state, &m, &ws, "zipped", "sub/b.txt").await.unwrap(),
        b"bee"
    );
    assert_ne!(slot(&state, "good"), slot(&state, "zipped"));
    let (status, _) = remove(&state, "zipped").await;
    assert_eq!(status, StatusCode::OK);
    assert!(read(&state, &m, &ws, "zipped", "readme.txt").await.is_err());
    assert_eq!(
        read(&state, &m, &ws, "good", "svg/a.svg").await.unwrap(),
        b"<svg/>"
    );
    assert_eq!(row(&state, "good").await["current"], true);
    assert_eq!(row(&state, "zipped").await["installed"], Value::Null);
}

#[tokio::test]
async fn a_held_plugin_installs_no_pack() {
    use crate::plugins::revoke::{Entry, Level};
    register();
    // A policy that allows no privileged plugin: a data pack makes this one
    // privileged.
    let state = test_state();
    let file = test_dir("packs-policy").join("policy.json");
    std::fs::write(&file, r#"{"plugins": {"allowPrivileged": "none"}}"#).unwrap();
    state.plugin_guard.set_policy_path_for_tests(file);
    let (status, body) = install(&state, "good").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("trusted and allowed"),
        "{body}"
    );
    assert!(!slot(&state, "good").exists());

    // A blocked build.
    let state = test_state();
    crate::plugins::write(&state.plugin_guard.revoked).set_fetched_for_tests(vec![Entry {
        id: PID.into(),
        versions: vec!["0.1.0".into()],
        sha256: vec![],
        level: Level::Hard,
        reason: "it misbehaves".into(),
    }]);
    let (status, body) = install(&state, "good").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(!slot(&state, "good").exists());
}

#[tokio::test]
async fn pack_routes_refuse_what_is_not_a_declared_pack() {
    register();
    let state = test_state();
    let (status, _) = install(&state, "missing").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = request(
        &state,
        Method::POST,
        &format!("/api/v1/plugins/{PID}/tools/nope/packs/good/install"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = remove(&state, "Bad+id").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
