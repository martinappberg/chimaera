//! The installer against a fixture server on the loopback: every source is
//! served here, so no test reaches a vendor. The "builds" are a program that
//! answers `--version` and otherwise stays running: a shell script on Unix,
//! and on Windows a small Rust program compiled once per test run (Windows
//! runs only a real executable, and the running-binary cases need one).

use std::collections::HashMap;

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{header, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use futures::StreamExt as _;

use super::*;
use crate::runtime_retention::prune_locked;

// --- fixture builds -------------------------------------------------------------

/// What precedes the version a fixture program answers with.
const MARK: &str = "FIXTURE-VERSION:";

/// The Windows fixture program: its version is whatever follows the last
/// [`MARK`] in its own file, so one compile serves every version (bytes
/// after a program's image are ignored by Windows).
#[cfg(windows)]
const FIXTURE_SOURCE: &str = r#"
use std::io::Read;
fn main() {
    let mark: Vec<u8> = ["FIXTURE", "-VERSION:"].concat().into_bytes();
    let mut bytes = Vec::new();
    std::fs::File::open(std::env::current_exe().unwrap())
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    let version = bytes
        .windows(mark.len())
        .rposition(|window| window == mark.as_slice())
        .map(|at| {
            String::from_utf8_lossy(&bytes[at + mark.len()..])
                .lines()
                .next()
                .unwrap_or("")
                .trim()
                .to_string()
        })
        .unwrap_or_default();
    // Anywhere: a Cursor package's node is started with its index.js first.
    if std::env::args().skip(1).any(|arg| arg == "--version") {
        if version == "broken" {
            eprintln!("cannot start");
            std::process::exit(3);
        }
        println!("codex-cli {version}");
    } else {
        std::thread::sleep(std::time::Duration::from_secs(120));
    }
}
"#;

#[cfg(windows)]
fn base_exe() -> &'static [u8] {
    static BASE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    BASE.get_or_init(|| {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-install-fixture-{}",
            &chimaera_core::generate_token()[..8]
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("fixture.rs");
        std::fs::write(&source, FIXTURE_SOURCE).unwrap();
        // The compiler of the toolchain running these tests.
        let rustc = std::env::var_os("CARGO")
            .map(|cargo| PathBuf::from(cargo).with_file_name("rustc.exe"))
            .filter(|rustc| rustc.is_file())
            .unwrap_or_else(|| "rustc".into());
        let built = std::process::Command::new(&rustc)
            .args([
                "--edition",
                "2021",
                "-C",
                "opt-level=1",
                "-C",
                "debuginfo=0",
            ])
            .arg("--out-dir")
            .arg(&dir)
            .arg(&source)
            .output()
            .expect("rustc builds the fixture program");
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
        std::fs::read(dir.join("fixture.exe")).unwrap()
    })
}

/// A build that answers `--version` with `codex-cli <version>` (exit 3 for
/// the version `broken`) and stays running for anything else.
fn program(version: &str) -> Vec<u8> {
    #[cfg(unix)]
    {
        let answer = if version == "broken" {
            "echo 'cannot start' >&2; exit 3".to_string()
        } else {
            format!("echo 'codex-cli {version}'")
        };
        format!(
            "#!/bin/sh\n# {MARK}{version}\nif [ \"$1\" = --version ]; then {answer}; else exec sleep 120; fi\n"
        )
        .into_bytes()
    }
    #[cfg(windows)]
    {
        let mut bytes = base_exe().to_vec();
        bytes.extend_from_slice(format!("\n{MARK}{version}\n").as_bytes());
        bytes
    }
}

/// A started build, ended when dropped.
struct Running(std::process::Child);

impl Running {
    fn start(exe: &Path, cwd: &Path) -> Running {
        let child = std::process::Command::new(exe)
            .arg("stay")
            .current_dir(cwd)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("the installed build starts");
        // Long enough for the image to be mapped and held.
        std::thread::sleep(Duration::from_millis(300));
        Running(child)
    }
    fn alive(&mut self) -> bool {
        matches!(self.0.try_wait(), Ok(None))
    }
    fn stop(mut self) {
        self.end();
    }
    fn end(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        // Windows lets go of the image a moment after the process is gone.
        std::thread::sleep(Duration::from_millis(300));
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if self.alive() {
            self.end();
        }
    }
}

// --- fixture archives -------------------------------------------------------------

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn sha512_hex(bytes: &[u8]) -> String {
    Sha512::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    out.write_all(bytes).unwrap();
    out.finish().unwrap()
}

/// A gzipped tar of `(name, body, mode)`; a name ending in `/` is a folder.
/// Names are written raw, so one may hold `..`.
fn tar_gz(entries: &[(&str, &[u8], u32)]) -> Vec<u8> {
    let mut out = tar::Builder::new(Vec::new());
    for (name, body, mode) in entries {
        let mut header = tar::Header::new_old();
        header.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
        header.set_entry_type(if name.ends_with('/') {
            tar::EntryType::Directory
        } else {
            tar::EntryType::Regular
        });
        header.set_mode(*mode);
        header.set_size(body.len() as u64);
        header.set_cksum();
        out.append(&header, *body).unwrap();
    }
    gzip(&out.into_inner().unwrap())
}

/// A zip of `(name, body, mode)`; a name ending in `/` is a folder.
fn zip_of(entries: &[(&str, &[u8], u32)]) -> Vec<u8> {
    use zip::write::SimpleFileOptions;
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, body, mode) in entries {
        let options = SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored)
            .unix_permissions(*mode);
        if name.ends_with('/') {
            out.add_directory(*name, options).unwrap();
        } else {
            out.start_file(*name, options).unwrap();
            out.write_all(body).unwrap();
        }
    }
    out.finish().unwrap().into_inner()
}

// --- the fixture server -----------------------------------------------------------

#[derive(Clone)]
enum Served {
    Whole(Vec<u8>),
    /// Says the whole length, sends half, and hangs up.
    Cut(Vec<u8>),
    /// No length said, sent in pieces.
    Chunked(Vec<u8>),
    /// A first piece, then nothing more, the connection left open.
    Hangs(Vec<u8>),
}

fn text(body: impl Into<String>) -> Served {
    Served::Whole(body.into().into_bytes())
}

type Routes = Arc<Mutex<HashMap<String, Served>>>;

#[derive(Clone, Default)]
struct Shared {
    routes: Routes,
    hits: Arc<Mutex<Vec<String>>>,
}

struct Server {
    base: String,
    shared: Shared,
    task: tokio::task::JoinHandle<()>,
}

impl Server {
    async fn start() -> Server {
        let shared = Shared::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = axum::Router::new()
            .fallback(serve)
            .with_state(shared.clone());
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Server { base, shared, task }
    }
    fn put(&self, path: &str, served: Served) {
        crate::lock(&self.shared.routes).insert(path.to_string(), served);
    }
    fn asked(&self, path: &str) -> bool {
        crate::lock(&self.shared.hits).iter().any(|hit| hit == path)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn serve(State(shared): State<Shared>, uri: Uri) -> Response {
    crate::lock(&shared.hits).push(uri.path().to_string());
    let found = crate::lock(&shared.routes).get(uri.path()).cloned();
    let pieces = |bytes: &[u8]| -> Vec<Result<Bytes, io::Error>> {
        bytes
            .chunks(32 << 10)
            .map(|piece| Ok(Bytes::copy_from_slice(piece)))
            .collect()
    };
    match found {
        None => StatusCode::NOT_FOUND.into_response(),
        Some(Served::Whole(bytes)) => bytes.into_response(),
        Some(Served::Cut(bytes)) => {
            let mut sent = pieces(&bytes[..bytes.len() / 2]);
            sent.push(Err(io::Error::other("the fixture hangs up")));
            Response::builder()
                .header(header::CONTENT_LENGTH, bytes.len())
                .body(Body::from_stream(futures::stream::iter(sent)))
                .unwrap()
        }
        Some(Served::Chunked(bytes)) => {
            Body::from_stream(futures::stream::iter(pieces(&bytes))).into_response()
        }
        Some(Served::Hangs(bytes)) => {
            let first = pieces(&bytes[..bytes.len().min(1024)]);
            Body::from_stream(futures::stream::iter(first).chain(futures::stream::pending()))
                .into_response()
        }
    }
}

// --- one test's surroundings ------------------------------------------------------

struct Bed {
    dir: PathBuf,
    /// The managed root, where a daemon has it: beside its other state.
    root: PathBuf,
    server: Server,
    said: Arc<Mutex<Vec<String>>>,
    stop: CancellationToken,
    platform: Platform,
    artifact_max: u64,
    /// The chat runtime zips' pins, as the sources carry them.
    agy_chat_sha256: Mutex<std::collections::BTreeMap<String, String>>,
}

impl Bed {
    async fn new(label: &str) -> Bed {
        // The installer runs in a daemon whose state set the launcher
        // redirect (`AppState::new`); these tests make no state.
        chimaera_agent::cursor_launcher::install();
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-install-{label}-{}",
            &chimaera_core::generate_token()[..8]
        ));
        let root = dir.join("data").join("agents");
        std::fs::create_dir_all(&root).unwrap();
        Bed {
            dir,
            root,
            server: Server::start().await,
            said: Arc::default(),
            stop: CancellationToken::new(),
            platform: Platform::detect().await.unwrap(),
            artifact_max: ARTIFACT_MAX,
            agy_chat_sha256: Mutex::default(),
        }
    }

    fn sources(&self) -> Sources {
        let base = &self.server.base;
        Sources {
            claude: format!("{base}/claude"),
            codex: format!("{base}/codex"),
            agy: format!("{base}/agy"),
            agy_chat: format!("{base}/agy-chat"),
            cursor_installer: format!("{base}/cursor/install"),
            cursor_downloads: format!("{base}/cursor/lab"),
            grok: format!("{base}/grok"),
            agy_chat_sha256: crate::lock(&self.agy_chat_sha256).clone(),
            insecure: true,
        }
    }

    fn ctx(&self) -> Ctx {
        let said = self.said.clone();
        Ctx {
            root: self.root.clone(),
            sources: self.sources(),
            platform: self.platform,
            out: Arc::new(move |line: &str| crate::lock(&said).push(line.to_string())),
            stop: self.stop.clone(),
            scratch: Some(self.dir.join("scratch")),
            artifact_max: self.artifact_max,
            expected: None,
        }
    }

    /// An automatic update's install: held to `expected`.
    async fn update_to(&self, kind: AgentKind, expected: &str) -> Result<(), String> {
        let ctx = Ctx {
            expected: Some(expected.to_string()),
            ..self.ctx()
        };
        tokio::time::timeout(Duration::from_secs(120), install(kind, &ctx))
            .await
            .expect("the install ends")
    }

    /// What `bin/<name>`'s previous record names, if there is one.
    fn previous(&self, name: &str) -> Option<String> {
        activation::read_target(&self.root.join("bin").join(activation::previous_name(name)))
            .ok()
            .map(|target| target.to_string_lossy().replace('\\', "/"))
    }

    async fn install(&self, kind: AgentKind) -> Result<(), String> {
        // No test waits on a hung install: the suite fails instead.
        tokio::time::timeout(Duration::from_secs(120), install(kind, &self.ctx()))
            .await
            .expect("the install ends")
    }

    fn said(&self) -> String {
        crate::lock(&self.said).join("\n")
    }

    fn resolve(&self, name: &str) -> Option<PathBuf> {
        activation::resolve(&self.root.join("bin"), name)
    }

    fn target(&self, name: &str) -> String {
        activation::read_target(&self.root.join("bin").join(name))
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/")
    }

    /// The package folders of `kind`, sorted.
    fn packages(&self, kind: AgentKind) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.root.join(kind.as_str()))
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .filter(|name| !name.starts_with('.'))
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    /// No download and no staging folder outlives an install.
    fn assert_nothing_staged(&self, kind: AgentKind) {
        let left = |dir: PathBuf| -> Vec<String> {
            std::fs::read_dir(dir)
                .map(|entries| {
                    entries
                        .flatten()
                        .map(|entry| entry.file_name().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default()
        };
        assert_eq!(left(self.dir.join("scratch")), Vec::<String>::new());
        let hidden: Vec<String> = left(self.root.join(kind.as_str()))
            .into_iter()
            .filter(|name| name.starts_with('.'))
            .collect();
        assert_eq!(hidden, Vec::<String>::new(), "staging left behind");
        assert!(!self
            .root
            .join("bin")
            .join(format!(".{}.new", kind.as_str()))
            .exists());
    }

    fn assert_not_installed(&self, kind: AgentKind) {
        assert_eq!(self.resolve(kind.as_str()), None);
        assert!(std::fs::symlink_metadata(self.root.join("bin").join(kind.as_str())).is_err());
        assert_eq!(self.packages(kind), Vec::<String>::new());
        self.assert_nothing_staged(kind);
    }

    // What each vendor serves.

    fn claude_binary_path(&self, version: &str) -> String {
        format!(
            "/claude/{version}/{}/{}",
            self.platform.claude(),
            activation::exe_name("claude")
        )
    }

    fn serve_claude(&self, version: &str, binary: &[u8], checksum: Option<&str>) {
        let checksum = checksum.map_or_else(|| sha256_hex(binary), str::to_string);
        let mut platforms = serde_json::Map::new();
        platforms.insert(
            self.platform.claude(),
            serde_json::json!({"checksum": checksum, "size": binary.len()}),
        );
        let manifest = serde_json::json!({"version": version, "platforms": platforms});
        self.server
            .put("/claude/latest", text(format!("{version}\n")));
        self.server.put(
            &format!("/claude/{version}/manifest.json"),
            text(manifest.to_string()),
        );
        self.server.put(
            &self.claude_binary_path(version),
            Served::Whole(binary.to_vec()),
        );
    }

    /// Codex's package: the entrypoint and what it finds beside itself.
    fn codex_package(&self, version: &str) -> Vec<u8> {
        let entry = format!("bin/{}", activation::exe_name("codex"));
        tar_gz(&[
            ("bin/", b"", 0o755),
            (&entry, &program(version), 0o755),
            ("bin/codex-code-mode-host", b"host", 0o755),
            ("codex-path/", b"", 0o755),
            ("codex-path/rg", b"rg", 0o755),
            ("codex-package.json", b"{}", 0o644),
        ])
    }

    fn serve_codex(&self, archive: &[u8], checksum: Option<&str>) {
        let name = format!("codex-package-{}.tar.gz", self.platform.codex());
        let checksum = checksum.map_or_else(|| sha256_hex(archive), str::to_string);
        self.server
            .put(&format!("/codex/{name}"), Served::Whole(archive.to_vec()));
        self.server.put(
            "/codex/codex-package_SHA256SUMS",
            text(format!(
                "{}  codex-package-other-triple.tar.gz\n{checksum}  {name}\n",
                "1".repeat(64)
            )),
        );
    }

    fn serve_agy(&self, version: &str, binary: &[u8], checksum: Option<&str>) {
        // Windows' manifest names the bare program; the others a tarball
        // whose member `antigravity` is the only one an install takes,
        // whatever else is in it.
        let (file, artifact) = if cfg!(windows) {
            ("agy.exe", binary.to_vec())
        } else {
            let members: [(&str, &[u8], u32); 3] = [
                ("./", b"", 0o755),
                ("LICENSE", b"words", 0o644),
                ("antigravity", binary, 0o755),
            ];
            ("agy.tar.gz", tar_gz(&members))
        };
        let checksum = checksum.map_or_else(|| sha512_hex(&artifact), str::to_string);
        let manifest = serde_json::json!({
            "version": version,
            "url": format!("{}/agy/files/{file}", self.server.base),
            "sha512": checksum,
        });
        self.server.put(
            &format!("/agy/manifests/{}.json", self.platform.agy()),
            text(manifest.to_string()),
        );
        self.server
            .put(&format!("/agy/files/{file}"), Served::Whole(artifact));
        let (path, name) = self.agy_chat_path();
        let zip = zip_of(&[
            ("agy_acp_server.par", b"#!/bin/sh\n", 0o755),
            ("localharness_external", b"#!/bin/sh\n", 0o755),
        ]);
        crate::lock(&self.agy_chat_sha256).insert(name, sha256_hex(&zip));
        self.server.put(&path, Served::Whole(zip));
    }

    /// The chat runtime zip this platform fetches: its path on the fixture
    /// server, and its file name (the pins' key).
    fn agy_chat_path(&self) -> (String, String) {
        let (acp_os, os) = match self.platform.os {
            Os::Darwin => ("macos", "darwin"),
            _ => ("linux", "linux"),
        };
        let arch = match self.platform.arch {
            Arch::Aarch64 => "arm64",
            Arch::X86_64 => "x86_64",
        };
        let name = format!(
            "agy-acp-server-{}-{os}-{arch}.zip",
            chimaera_agent::acp::TESTED_AGY_VERSION
        );
        (format!("/agy-chat/{acp_os}/{name}"), name)
    }

    /// Cursor's package for this platform, `extra` added to it.
    fn cursor_package(&self, release: &str, extra: &[(&str, &[u8], u32)]) -> Vec<u8> {
        let build = program(release);
        let file = |name: &'static str, body: &'static [u8], mode: u32| (name, body, mode);
        let mut entries: Vec<(&str, &[u8], u32)> = vec![
            file("dist-package/", b"", 0o755),
            file("dist-package/index.js", b"// cursor", 0o644),
            file("dist-package/node_modules/", b"", 0o755),
            file("dist-package/node_modules/native.node", b"native", 0o644),
        ];
        if cfg!(windows) {
            // As 2026.12.04-3564be9 ships it: no cursor-agent.exe, a .cmd
            // that starts the .ps1 that starts the bundled node.
            entries.push(("dist-package/node.exe", build.as_slice(), 0o755));
            entries.push(file(
                "dist-package/cursor-agent.cmd",
                b"@echo off\r\n",
                0o755,
            ));
            entries.push(file(
                "dist-package/cursor-agent.ps1",
                b"# launcher\r\n",
                0o644,
            ));
        } else {
            entries.push(("dist-package/cursor-agent", build.as_slice(), 0o755));
        }
        entries.extend_from_slice(extra);
        if cfg!(windows) {
            zip_of(&entries)
        } else {
            tar_gz(&entries)
        }
    }

    fn serve_cursor(&self, release: &str, archive: Vec<u8>) {
        // The line the official installer carries its release on.
        self.server.put(
            "/cursor/install",
            text(format!(
                "#!/usr/bin/env bash\nset -euo pipefail\nDOWNLOAD_URL=\"https://downloads.cursor.com/lab/{release}/${{OS}}/${{ARCH}}/agent-cli-package.tar.gz\"\n"
            )),
        );
        self.server.put(
            &format!("/cursor/lab/{release}/{}", self.platform.cursor()),
            Served::Whole(archive),
        );
    }
}

fn exe(name: &str) -> String {
    activation::exe_name(name)
}

/// Every file name under `dir`, however deep.
fn names_under(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                pending.push(entry.path());
            }
            found.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    found
}

// --- installs -----------------------------------------------------------------------

#[tokio::test]
async fn claude_installs_checksum_verified_then_updates() {
    let bed = Bed::new("claude").await;
    let binary = program("1.0.0");
    bed.serve_claude("1.0.0", &binary, None);
    bed.install(AgentKind::Claude).await.unwrap();

    let installed = bed.root.join("claude/1.0.0/bin").join(exe("claude"));
    assert_eq!(std::fs::read(&installed).unwrap(), binary);
    assert!(chimaera_core::paths::is_executable(&installed));
    assert_eq!(
        bed.target("claude"),
        format!("../claude/1.0.0/bin/{}", exe("claude"))
    );
    let found = bed.resolve("claude").expect("the install resolves");
    if cfg!(windows) {
        assert_eq!(found, installed);
    }
    // The installed build itself said its version, through the pointer.
    assert!(bed.said().contains("codex-cli 1.0.0"), "{}", bed.said());
    assert!(bed.said().contains("chimaera: installed claude"));
    bed.assert_nothing_staged(AgentKind::Claude);

    // An update lands beside the old package and moves the pointer; the old
    // one is retention's to remove.
    bed.serve_claude("1.1.0", &program("1.1.0"), None);
    bed.install(AgentKind::Claude).await.unwrap();
    assert_eq!(
        bed.target("claude"),
        format!("../claude/1.1.0/bin/{}", exe("claude"))
    );
    assert!(bed.said().contains("codex-cli 1.1.0"));
    assert_eq!(bed.packages(AgentKind::Claude), ["1.0.0", "1.1.0"]);
    prune_locked(&bed.root, AgentKind::Claude).unwrap();
    assert_eq!(bed.packages(AgentKind::Claude), ["1.1.0"]);
    assert!(bed.resolve("claude").is_some());
    bed.assert_nothing_staged(AgentKind::Claude);
}

#[tokio::test]
async fn a_wrong_checksum_installs_nothing() {
    let bed = Bed::new("checksum").await;
    let wrong = "0".repeat(64);

    bed.serve_claude("1.0.0", &program("1.0.0"), Some(&wrong));
    let err = bed.install(AgentKind::Claude).await.unwrap_err();
    assert!(err.contains("sha256 mismatch"), "{err}");
    bed.assert_not_installed(AgentKind::Claude);
    // A manifest whose checksum is not one names no build at all.
    bed.serve_claude("1.0.0", &program("1.0.0"), Some("not-a-checksum"));
    let err = bed.install(AgentKind::Claude).await.unwrap_err();
    assert!(err.contains("no checksum"), "{err}");
    bed.assert_not_installed(AgentKind::Claude);

    bed.serve_codex(&bed.codex_package("1.0.0"), Some(&wrong));
    let err = bed.install(AgentKind::Codex).await.unwrap_err();
    assert!(err.contains("sha256 mismatch"), "{err}");
    bed.assert_not_installed(AgentKind::Codex);
    // The right sum, but for another file of the release.
    let package = bed.codex_package("1.0.0");
    bed.serve_codex(&package, None);
    bed.server.put(
        "/codex/codex-package_SHA256SUMS",
        text(format!(
            "{}  codex-package-other-triple.tar.gz\n",
            sha256_hex(&package)
        )),
    );
    let err = bed.install(AgentKind::Codex).await.unwrap_err();
    assert!(err.contains("no checksum"), "{err}");
    bed.assert_not_installed(AgentKind::Codex);

    bed.serve_agy("1.5.20", &program("1.5.20"), Some(&"0".repeat(128)));
    let err = bed.install(AgentKind::Antigravity).await.unwrap_err();
    assert!(err.contains("sha512 mismatch"), "{err}");
    bed.assert_not_installed(AgentKind::Antigravity);
    // A sha256 where the sha512 belongs is not a checksum to compare with.
    bed.serve_agy("1.5.20", &program("1.5.20"), Some(&wrong));
    let err = bed.install(AgentKind::Antigravity).await.unwrap_err();
    assert!(err.contains("not a sha512"), "{err}");
    bed.assert_not_installed(AgentKind::Antigravity);
}

#[tokio::test]
async fn a_download_cut_short_installs_nothing_and_a_retry_recovers() {
    let bed = Bed::new("cut").await;
    let binary = program("1.0.0");
    bed.serve_claude("1.0.0", &binary, None);
    bed.server.put(
        &bed.claude_binary_path("1.0.0"),
        Served::Cut(binary.clone()),
    );
    let err = bed.install(AgentKind::Claude).await.unwrap_err();
    assert!(err.contains("failed"), "{err}");
    bed.assert_not_installed(AgentKind::Claude);

    // The same for an archive: half a tarball is never unpacked.
    let package = bed.codex_package("1.0.0");
    bed.serve_codex(&package, None);
    bed.server.put(
        &format!("/codex/codex-package-{}.tar.gz", bed.platform.codex()),
        Served::Cut(package.clone()),
    );
    assert!(bed.install(AgentKind::Codex).await.is_err());
    bed.assert_not_installed(AgentKind::Codex);

    // A source that is not there at all.
    let err = bed.install(AgentKind::Grok).await.unwrap_err();
    assert!(err.contains("failed"), "{err}");
    bed.assert_not_installed(AgentKind::Grok);

    bed.serve_claude("1.0.0", &binary, None);
    bed.install(AgentKind::Claude).await.unwrap();
    assert!(bed.resolve("claude").is_some());
}

#[tokio::test]
async fn a_download_past_the_ceiling_is_stopped() {
    let mut bed = Bed::new("oversize").await;
    bed.artifact_max = 64 << 10;
    let mut big = program("1.0.0");
    big.extend_from_slice(format!("\n# {}\n", "x".repeat(400 << 10)).as_bytes());

    // Its length said up front, then not said at all.
    for served in [Served::Whole(big.clone()), Served::Chunked(big.clone())] {
        bed.serve_claude("1.0.0", &big, None);
        bed.server.put(&bed.claude_binary_path("1.0.0"), served);
        let err = bed.install(AgentKind::Claude).await.unwrap_err();
        assert!(
            err.contains("larger than the") || err.contains("(63)"),
            "{err}"
        );
        bed.assert_not_installed(AgentKind::Claude);
    }

    // Text has its own, smaller ceiling: a "version" of 5 MiB.
    bed.server.put(
        "/claude/latest",
        Served::Chunked(vec![b'1'; (TEXT_MAX + (1 << 20)) as usize]),
    );
    let err = bed.install(AgentKind::Claude).await.unwrap_err();
    assert!(
        err.contains("larger than the") || err.contains("(63)"),
        "{err}"
    );
    bed.assert_not_installed(AgentKind::Claude);

    // Under the ceiling it installs.
    bed.artifact_max = ARTIFACT_MAX;
    bed.serve_claude("1.0.0", &big, None);
    bed.install(AgentKind::Claude).await.unwrap();
}

#[tokio::test]
async fn an_archive_that_leaves_its_folder_is_refused() {
    let bed = Bed::new("escape").await;
    for hostile in ["../escaped.txt", "bin/../../../escaped.txt"] {
        let entry = format!("bin/{}", exe("codex"));
        let package = tar_gz(&[
            ("bin/", b"", 0o755),
            (&entry, &program("1.0.0"), 0o755),
            (hostile, b"outside", 0o644),
        ]);
        bed.serve_codex(&package, None);
        let err = bed.install(AgentKind::Codex).await.unwrap_err();
        assert!(err.contains("could not be unpacked"), "{hostile}: {err}");
        bed.assert_not_installed(AgentKind::Codex);

        bed.serve_cursor(
            "2026.12.04-3564be9",
            bed.cursor_package("2026.12.04-3564be9", &[(hostile, b"outside", 0o644)]),
        );
        let err = bed.install(AgentKind::Cursor).await.unwrap_err();
        assert!(err.contains("could not be unpacked"), "{hostile}: {err}");
        bed.assert_not_installed(AgentKind::Cursor);
    }
    assert!(
        !names_under(&bed.dir).contains(&"escaped.txt".to_string()),
        "an entry was written outside its folder"
    );
}

#[tokio::test]
async fn a_version_that_is_not_one_never_names_a_path() {
    let bed = Bed::new("versions").await;
    for hostile in [
        "1.0.0/../../../../outside",
        "$(reboot)",
        "1.0.0; rm -rf x",
        "1.0.0\n2.0.0",
        "..",
        "v1",
        "1..",
        "",
    ] {
        bed.server.put("/claude/latest", text(hostile));
        let err = bed.install(AgentKind::Claude).await.unwrap_err();
        assert!(err.contains("version"), "{hostile:?}: {err}");
        bed.server.put("/grok/stable", text(hostile));
        let err = bed.install(AgentKind::Grok).await.unwrap_err();
        assert!(err.contains("version"), "{hostile:?}: {err}");
        let manifest = serde_json::json!({
            "version": hostile,
            "url": format!("{}/agy/files/agy", bed.server.base),
            "sha512": "0".repeat(128),
        });
        bed.server.put(
            &format!("/agy/manifests/{}.json", bed.platform.agy()),
            text(manifest.to_string()),
        );
        let err = bed.install(AgentKind::Antigravity).await.unwrap_err();
        // Antigravity's versions are not dotted numbers by rule, so `v1` is
        // only a release whose download is not there.
        assert!(
            err.contains("version")
                || err.contains("manifest")
                || (hostile == "v1" && err.contains("failed")),
            "{hostile:?}: {err}"
        );
        bed.server.put(
            "/cursor/install",
            text(format!(
                "URL=\"https://downloads.cursor.com/lab/{hostile}/linux/x64/agent-cli-package.tar.gz\"\n"
            )),
        );
        // A release is read up to its first `/`, so one with a path in it
        // is only a release that is not there.
        let err = bed.install(AgentKind::Cursor).await.unwrap_err();
        assert!(
            err.contains("version") || err.contains("failed"),
            "{hostile:?}: {err}"
        );
    }
    for kind in [
        AgentKind::Claude,
        AgentKind::Grok,
        AgentKind::Antigravity,
        AgentKind::Cursor,
    ] {
        bed.assert_not_installed(kind);
    }
    assert!(!names_under(&bed.dir).contains(&"outside".to_string()));

    // A manifest that names a download nothing may fetch.
    for address in ["file:///etc/passwd", "ftp://example.test/agy", "-o agy"] {
        let manifest = serde_json::json!({
            "version": "1.5.20", "url": address, "sha512": "0".repeat(128),
        });
        bed.server.put(
            &format!("/agy/manifests/{}.json", bed.platform.agy()),
            text(manifest.to_string()),
        );
        let err = bed.install(AgentKind::Antigravity).await.unwrap_err();
        assert!(err.contains("not an https address"), "{address}: {err}");
    }
    bed.assert_not_installed(AgentKind::Antigravity);
}

#[tokio::test]
async fn codex_lands_whole_and_an_update_leaves_a_running_session_its_package() {
    let bed = Bed::new("codex").await;
    bed.serve_codex(&bed.codex_package("1.0.0"), None);
    bed.install(AgentKind::Codex).await.unwrap();

    let packages = bed.packages(AgentKind::Codex);
    let [first] = packages.as_slice() else {
        panic!("one package expected, got {packages:?}");
    };
    assert!(first.starts_with("1.0.0-"), "{first}");
    let old = bed.root.join("codex").join(first);
    let entry = Path::new("bin").join(exe("codex"));
    for part in [
        entry.as_path(),
        Path::new("bin/codex-code-mode-host"),
        Path::new("codex-path/rg"),
        Path::new("codex-package.json"),
    ] {
        assert!(old.join(part).is_file(), "{}", part.display());
    }
    assert!(chimaera_core::paths::is_executable(&old.join(&entry)));
    assert!(bed.said().contains("codex-cli 1.0.0"));
    bed.assert_nothing_staged(AgentKind::Codex);

    // A session started from it, then an update.
    let mut running = Running::start(&bed.resolve("codex").unwrap(), &bed.dir);
    bed.serve_codex(&bed.codex_package("1.1.0"), None);
    bed.install(AgentKind::Codex).await.unwrap();
    assert!(running.alive(), "an update never stops a running session");
    assert!(bed.target("codex").starts_with("../codex/1.1.0-"));
    assert!(bed.said().contains("codex-cli 1.1.0"));
    assert!(old.join("codex-path/rg").is_file() && old.join(&entry).is_file());
    bed.assert_nothing_staged(AgentKind::Codex);

    // Cleanup while it runs. No lease is held here (a session's own
    // `runtime_retention::acquire` takes one), so Unix removes the folder
    // and the program keeps its inode; Windows sees a program running from
    // the folder (`activation::remove_unused_tree`) and leaves it whole.
    prune_locked(&bed.root, AgentKind::Codex).unwrap();
    if cfg!(windows) {
        assert_eq!(bed.packages(AgentKind::Codex).len(), 2);
        assert!(old.join("codex-path/rg").is_file() && old.join(&entry).is_file());
    }
    assert!(running.alive());
    running.stop();
    prune_locked(&bed.root, AgentKind::Codex).unwrap();
    let packages = bed.packages(AgentKind::Codex);
    assert_eq!(packages.len(), 1, "{packages:?}");
    assert!(packages[0].starts_with("1.1.0-"));
    assert!(!old.exists());
    bed.assert_nothing_staged(AgentKind::Codex);
    assert!(bed.resolve("codex").is_some());
}

#[tokio::test]
async fn a_reinstall_over_a_running_binary_never_writes_into_its_folder() {
    let bed = Bed::new("reinstall").await;
    let binary = program("1.0.0");
    bed.serve_claude("1.0.0", &binary, None);
    bed.install(AgentKind::Claude).await.unwrap();
    let first = bed.root.join("claude/1.0.0/bin").join(exe("claude"));
    let mut running = Running::start(&bed.resolve("claude").unwrap(), &bed.dir);

    // The same version again, as a repair.
    bed.install(AgentKind::Claude).await.unwrap();
    assert!(running.alive());
    let packages = bed.packages(AgentKind::Claude);
    if cfg!(windows) {
        // Windows cannot replace a running program's file: the repair has a
        // folder of its own, and the pointer names it.
        assert_eq!(packages.len(), 2, "{packages:?}");
        assert!(bed.target("claude").starts_with("../claude/1.0.0-"));
        assert_eq!(std::fs::read(&first).unwrap(), binary);
    } else {
        // Unix replaces the file by rename; the running one keeps its inode.
        assert_eq!(packages, ["1.0.0"]);
    }
    let said = bed.said();
    assert_eq!(said.matches("codex-cli 1.0.0").count(), 2, "{said}");

    // Still running: cleanup leaves what it runs from.
    prune_locked(&bed.root, AgentKind::Claude).unwrap();
    assert!(first.is_file());
    assert!(running.alive());

    running.stop();
    prune_locked(&bed.root, AgentKind::Claude).unwrap();
    assert_eq!(bed.packages(AgentKind::Claude).len(), 1);
    assert!(bed.resolve("claude").is_some());

    // With the plain version folder free again, the next repair uses it.
    bed.install(AgentKind::Claude).await.unwrap();
    prune_locked(&bed.root, AgentKind::Claude).unwrap();
    assert_eq!(bed.packages(AgentKind::Claude), ["1.0.0"]);
    bed.assert_nothing_staged(AgentKind::Claude);
}

#[tokio::test]
async fn a_build_that_cannot_say_its_version_fails_the_install() {
    let bed = Bed::new("broken").await;
    bed.serve_claude("1.0.0", &program("broken"), None);
    let err = bed.install(AgentKind::Claude).await.unwrap_err();
    assert!(err.contains("--version` failed"), "{err}");
    assert!(bed.said().contains("cannot start"), "{}", bed.said());
    bed.assert_nothing_staged(AgentKind::Claude);
}

// --- automatic updates ----------------------------------------------------------------

/// An automatic update installs the release its check saw or nothing: a
/// vendor release that moved meanwhile, or a build that reports another
/// version (or none), leaves the pointer, the packages in use and the
/// previous record as they were.
#[tokio::test]
async fn an_automatic_update_activates_only_the_checked_release() {
    let bed = Bed::new("auto-refused").await;
    bed.serve_claude("1.0.0", &program("1.0.0"), None);
    bed.install(AgentKind::Claude).await.unwrap();
    let installed = format!("../claude/1.0.0/bin/{}", exe("claude"));

    // The release moved on after the check: nothing is fetched or changed.
    bed.serve_claude("1.2.0", &program("1.2.0"), None);
    let err = bed.update_to(AgentKind::Claude, "1.1.0").await.unwrap_err();
    assert!(err.contains(RELEASE_CHANGED), "{err}");
    assert!(!bed.server.asked(&bed.claude_binary_path("1.2.0")));
    assert_eq!(bed.target("claude"), installed);
    assert_eq!(bed.previous("claude"), None);
    assert_eq!(bed.packages(AgentKind::Claude), ["1.0.0"]);
    bed.assert_nothing_staged(AgentKind::Claude);

    // The download says it is another version, or cannot say: not activated.
    for (served, says) in [("1.1.0", "1.1.1"), ("1.3.0", "broken")] {
        bed.serve_claude(served, &program(says), None);
        let err = bed.update_to(AgentKind::Claude, served).await.unwrap_err();
        assert!(err.contains("did not report the expected version"), "{err}");
        assert_eq!(bed.target("claude"), installed);
        assert_eq!(bed.previous("claude"), None);
        bed.assert_nothing_staged(AgentKind::Claude);
    }

    // Codex reads its version from the staged build itself.
    bed.serve_codex(&bed.codex_package("2.0.0"), None);
    let err = bed.update_to(AgentKind::Codex, "2.1.0").await.unwrap_err();
    assert!(err.contains(RELEASE_CHANGED), "{err}");
    bed.assert_not_installed(AgentKind::Codex);

    // Grok's stable channel moved.
    bed.server.put("/grok/stable", text("0.9.4\n"));
    let err = bed.update_to(AgentKind::Grok, "0.9.3").await.unwrap_err();
    assert!(err.contains(RELEASE_CHANGED), "{err}");
    bed.assert_not_installed(AgentKind::Grok);
}

/// An automatic update keeps what the pointer named before as its previous
/// record, and retention keeps that package whole; a person's install
/// writes no record, and the next automatic update rotates it, so one
/// previous package is kept at most.
#[tokio::test]
async fn an_automatic_update_keeps_the_previous_package() {
    let bed = Bed::new("auto-previous").await;
    let target = |version: &str| format!("../claude/{version}/bin/{}", exe("claude"));
    bed.serve_claude("1.0.0", &program("1.0.0"), None);
    bed.install(AgentKind::Claude).await.unwrap();
    assert_eq!(bed.previous("claude"), None, "a first install has none");

    bed.serve_claude("1.1.0", &program("1.1.0"), None);
    bed.update_to(AgentKind::Claude, "1.1.0").await.unwrap();
    assert_eq!(bed.target("claude"), target("1.1.0"));
    assert_eq!(bed.previous("claude"), Some(target("1.0.0")));
    // The record is a pointer of the pointer's own form, and resolves.
    let back = activation::resolve(&bed.root.join("bin"), &activation::previous_name("claude"));
    assert!(back.is_some());
    prune_locked(&bed.root, AgentKind::Claude).unwrap();
    assert_eq!(bed.packages(AgentKind::Claude), ["1.0.0", "1.1.0"]);
    bed.assert_nothing_staged(AgentKind::Claude);

    // A person's update leaves the record as it was.
    bed.serve_claude("1.2.0", &program("1.2.0"), None);
    bed.install(AgentKind::Claude).await.unwrap();
    assert_eq!(bed.previous("claude"), Some(target("1.0.0")));
    prune_locked(&bed.root, AgentKind::Claude).unwrap();
    assert_eq!(bed.packages(AgentKind::Claude), ["1.0.0", "1.2.0"]);

    // The next automatic update rotates it.
    bed.serve_claude("1.3.0", &program("1.3.0"), None);
    bed.update_to(AgentKind::Claude, "1.3.0").await.unwrap();
    assert_eq!(bed.previous("claude"), Some(target("1.2.0")));
    prune_locked(&bed.root, AgentKind::Claude).unwrap();
    assert_eq!(bed.packages(AgentKind::Claude), ["1.2.0", "1.3.0"]);
}

/// A session of the old package keeps running through an automatic update
/// (its own folder: never written, kept as the previous package), and a
/// later launch resolves the new one. Codex: a folder per install on every
/// platform.
#[tokio::test]
async fn an_automatic_update_leaves_a_running_session_its_package() {
    let bed = Bed::new("auto-running").await;
    bed.serve_codex(&bed.codex_package("1.0.0"), None);
    bed.install(AgentKind::Codex).await.unwrap();
    let old = bed.target("codex");
    let before = bed.resolve("codex").unwrap();
    let mut running = Running::start(&before, &bed.dir);
    bed.serve_codex(&bed.codex_package("1.1.0"), None);
    bed.update_to(AgentKind::Codex, "1.1.0").await.unwrap();
    assert!(running.alive());
    assert!(bed.target("codex").starts_with("../codex/1.1.0-"));
    assert_eq!(bed.previous("codex"), Some(old.clone()));
    if cfg!(windows) {
        // A launch starts the package's own executable: the new one now.
        assert_ne!(bed.resolve("codex").unwrap(), before);
    }
    prune_locked(&bed.root, AgentKind::Codex).unwrap();
    assert_eq!(bed.packages(AgentKind::Codex).len(), 2);
    assert!(running.alive());
    running.stop();
    bed.assert_nothing_staged(AgentKind::Codex);
}

/// Antigravity remembers each entrypoint it moves: `agy`, and where the
/// separate chat runtime is installed, `agy-acp`.
#[tokio::test]
async fn an_automatic_agy_update_remembers_each_entrypoint() {
    let bed = Bed::new("auto-agy").await;
    bed.serve_agy("1.5.20", &program("1.5.20"), None);
    bed.install(AgentKind::Antigravity).await.unwrap();
    let chat = bed.root.join("bin/agy-acp").exists();
    let acp = chat.then(|| bed.target("agy-acp"));
    bed.serve_agy("1.5.21", &program("1.5.21"), None);
    bed.update_to(AgentKind::Antigravity, "1.5.21")
        .await
        .unwrap();
    assert_eq!(
        bed.previous("agy"),
        Some(format!("../agy/1.5.20/bin/{}", exe("agy")))
    );
    assert_eq!(bed.previous("agy-acp"), acp);
    prune_locked(&bed.root, AgentKind::Antigravity).unwrap();
    assert_eq!(bed.packages(AgentKind::Antigravity), ["1.5.20", "1.5.21"]);
    if chat {
        assert!(bed.target("agy-acp").starts_with("../agy/1.5.21/chat/"));
        let kept = bed.root.join("bin").join(bed.previous("agy-acp").unwrap());
        assert!(kept.is_file(), "the previous chat runtime stays whole");
    }
}

/// Cursor's candidate is its package's launcher (on Windows the `.cmd`,
/// run as the bundled node).
#[tokio::test]
async fn an_automatic_cursor_update_checks_its_launcher() {
    let bed = Bed::new("auto-cursor").await;
    let (first, next) = ("2026.10.22-27dcf5f", "2026.10.29-1a2b3c4");
    bed.serve_cursor(first, bed.cursor_package(first, &[]));
    bed.install(AgentKind::Cursor).await.unwrap();
    let old = bed.target("cursor");
    bed.serve_cursor(next, bed.cursor_package("2026.10.29-0000000", &[]));
    let err = bed.update_to(AgentKind::Cursor, next).await.unwrap_err();
    assert!(err.contains("did not report the expected version"), "{err}");
    assert_eq!(bed.target("cursor"), old);
    bed.serve_cursor(next, bed.cursor_package(next, &[]));
    bed.update_to(AgentKind::Cursor, next).await.unwrap();
    assert!(bed
        .target("cursor")
        .starts_with(&format!("../cursor/{next}-")));
    assert_eq!(bed.previous("cursor"), Some(old));
}

#[tokio::test]
async fn agy_installs_from_its_manifest() {
    let bed = Bed::new("agy").await;
    let binary = program("1.5.20");
    bed.serve_agy("1.5.20", &binary, None);
    bed.install(AgentKind::Antigravity).await.unwrap();
    let installed = bed.root.join("agy/1.5.20/bin").join(exe("agy"));
    assert_eq!(std::fs::read(&installed).unwrap(), binary);
    assert!(bed.resolve("agy").is_some());
    assert!(bed.said().contains("codex-cli 1.5.20"));
    let chat = bed.root.join("bin/agy-acp");
    if cfg!(windows) || bed.platform.musl {
        // No separate chat runtime there; the install says so.
        assert!(std::fs::symlink_metadata(&chat).is_err());
        assert!(bed.said().contains("chat r"), "{}", bed.said());
    } else {
        // The chat runtime, whole, activated beside the binary's package.
        let server = chat.canonicalize().unwrap();
        assert!(server.ends_with("agy_acp_server.par"));
        assert!(server.with_file_name("localharness_external").is_file());
        assert!(chimaera_core::paths::is_executable(&server));
        assert!(bed.target("agy-acp").starts_with("../agy/1.5.20/chat/"));
        // Checked against its pin, so nothing says it was not.
        assert!(
            !bed.said().contains("no checksum is published"),
            "{}",
            bed.said()
        );
    }
    bed.assert_nothing_staged(AgentKind::Antigravity);
    // Cleanup keeps what both pointers name.
    prune_locked(&bed.root, AgentKind::Antigravity).unwrap();
    assert_eq!(bed.packages(AgentKind::Antigravity), ["1.5.20"]);
    assert!(bed.resolve("agy").is_some());
}

/// The chat runtime zip is held to its pinned sha256; one with no pin is
/// installed with the same notice an unchecked Cursor or Grok gets.
#[tokio::test]
async fn the_agy_chat_runtime_is_checked_against_its_pin() {
    let bed = Bed::new("agy-chat-pin").await;
    if cfg!(windows) || bed.platform.musl {
        // No separate chat runtime is installed there.
        return;
    }
    bed.serve_agy("1.5.20", &program("1.5.20"), None);
    let (path, name) = bed.agy_chat_path();
    bed.server.put(
        &path,
        Served::Whole(zip_of(&[
            ("agy_acp_server.par", b"#!/bin/sh\necho other\n", 0o755),
            ("localharness_external", b"#!/bin/sh\n", 0o755),
        ])),
    );
    let err = bed.install(AgentKind::Antigravity).await.unwrap_err();
    assert!(err.contains("sha256 mismatch"), "{err}");
    assert_eq!(bed.resolve("agy"), None);
    assert!(std::fs::symlink_metadata(bed.root.join("bin/agy-acp")).is_err());
    bed.assert_nothing_staged(AgentKind::Antigravity);

    crate::lock(&bed.agy_chat_sha256).remove(&name);
    bed.install(AgentKind::Antigravity).await.unwrap();
    assert!(
        bed.said().contains("no checksum is published"),
        "{}",
        bed.said()
    );
    assert!(bed.target("agy-acp").starts_with("../agy/1.5.20/chat/"));
}

/// The pins name the zips of the chat runtime version Chimaera tested, one
/// per platform it is installed on, each a sha256: a version bump without
/// new hashes fails here rather than installing unchecked.
#[test]
fn the_agy_chat_pins_name_the_tested_version() {
    let version = chimaera_agent::acp::TESTED_AGY_VERSION;
    let names: Vec<String> = [
        ("darwin", "arm64"),
        ("darwin", "x86_64"),
        ("linux", "arm64"),
        ("linux", "x86_64"),
    ]
    .into_iter()
    .map(|(os, arch)| agy_chat_zip(version, os, arch))
    .collect();
    let pinned: Vec<String> = AGY_CHAT_SHA256
        .iter()
        .map(|(name, _)| name.to_string())
        .collect();
    assert_eq!(pinned, names);
    for (name, sha) in AGY_CHAT_SHA256 {
        assert!(hex_of(sha, 64), "{name} has no sha256 pinned");
    }
    assert_eq!(Sources::default().agy_chat_sha256.len(), names.len());
}

#[tokio::test]
async fn cursor_lands_as_its_own_installer_lays_it_out() {
    let bed = Bed::new("cursor").await;
    let release = "2026.12.04-3564be9";
    bed.serve_cursor(release, bed.cursor_package(release, &[]));
    bed.install(AgentKind::Cursor).await.unwrap();

    let packages = bed.packages(AgentKind::Cursor);
    let [package] = packages.as_slice() else {
        panic!("one package expected, got {packages:?}");
    };
    assert!(package.starts_with(&format!("{release}-")), "{package}");
    let dir = bed.root.join("cursor").join(package);
    if cfg!(windows) {
        // `versions\<release>\` with the launchers above it, as install.ps1
        // leaves `%LOCALAPPDATA%\cursor-agent`.
        let tree = dir.join("versions").join(release);
        for part in ["node.exe", "index.js", "node_modules/native.node"] {
            assert!(tree.join(part).is_file(), "{part}");
        }
        for launcher in ["cursor-agent.cmd", "cursor-agent.ps1"] {
            assert!(dir.join(launcher).is_file(), "{launcher}");
        }
        assert_eq!(bed.resolve("cursor"), Some(dir.join("cursor-agent.cmd")));
        assert_eq!(
            bed.target("cursor"),
            format!("../cursor/{package}/cursor-agent.cmd")
        );
        // What a spawn of that launcher runs: the release's own node, so
        // the install's version check above went through no cmd.exe.
        let launch =
            chimaera_agent::cursor_launcher::redirect(dir.join("cursor-agent.cmd").as_os_str())
                .expect("the launcher runs its node");
        assert_eq!(launch.program, tree.join("node.exe"));
        assert_eq!(launch.args, [tree.join("index.js").into_os_string()]);
    } else {
        for part in ["cursor-agent", "index.js", "node_modules/native.node"] {
            assert!(dir.join(part).is_file(), "{part}");
        }
        assert_eq!(
            std::fs::read_link(dir.join("bin/cursor")).unwrap(),
            PathBuf::from("../cursor-agent")
        );
        assert_eq!(
            bed.target("cursor"),
            format!("../cursor/{package}/bin/cursor")
        );
    }
    assert!(bed.said().contains(&format!("codex-cli {release}")));
    assert!(bed.said().contains("no checksum is published"));
    bed.assert_nothing_staged(AgentKind::Cursor);
    prune_locked(&bed.root, AgentKind::Cursor).unwrap();
    assert_eq!(bed.packages(AgentKind::Cursor).len(), 1);
    assert!(bed.resolve("cursor").is_some());
}

#[tokio::test]
async fn grok_installs_the_named_release() {
    let bed = Bed::new("grok").await;
    let binary = program("0.9.3");
    bed.server.put("/grok/stable", text("0.9.3\n"));
    let artifact = bed.platform.grok("0.9.3");
    let body = if artifact.ends_with(".gz") {
        gzip(&binary)
    } else {
        binary.clone()
    };
    bed.server
        .put(&format!("/grok/{artifact}"), Served::Whole(body));
    let result = bed.install(AgentKind::Grok).await;
    if bed.platform.musl {
        assert!(result.unwrap_err().contains("requires glibc"));
        return;
    }
    result.unwrap();
    let installed = bed.root.join("grok/0.9.3/bin").join(exe("grok"));
    assert_eq!(std::fs::read(&installed).unwrap(), binary);
    assert!(bed.said().contains("codex-cli 0.9.3"));
    assert!(bed.said().contains("no checksum is published"));
    bed.assert_nothing_staged(AgentKind::Grok);

    // A gzip stream that ends early is not a build.
    if artifact.ends_with(".gz") {
        bed.server.put("/grok/stable", text("0.9.4\n"));
        let packed = gzip(&program("0.9.4"));
        bed.server.put(
            &format!("/grok/{}", bed.platform.grok("0.9.4")),
            Served::Whole(packed[..packed.len() / 2].to_vec()),
        );
        let err = bed.install(AgentKind::Grok).await.unwrap_err();
        assert!(err.contains("gzip"), "{err}");
        assert_eq!(bed.packages(AgentKind::Grok), ["0.9.3"]);
        bed.assert_nothing_staged(AgentKind::Grok);
    }
}

#[tokio::test]
async fn a_stop_mid_download_ends_the_install_and_leaves_nothing() {
    let bed = Bed::new("stop").await;
    let binary = program("1.0.0");
    bed.serve_claude("1.0.0", &binary, None);
    let path = bed.claude_binary_path("1.0.0");
    bed.server.put(&path, Served::Hangs(binary));
    let stopper = async {
        while !bed.server.asked(&path) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        bed.stop.cancel();
    };
    let started = std::time::Instant::now();
    let (result, ()) = tokio::join!(bed.install(AgentKind::Claude), stopper);
    assert_eq!(result.unwrap_err(), STOPPED);
    assert!(started.elapsed() < Duration::from_secs(30));
    bed.assert_not_installed(AgentKind::Claude);

    // Stopped before it began: nothing is fetched at all.
    let err = bed.install(AgentKind::Codex).await.unwrap_err();
    assert_eq!(err, STOPPED);
    assert!(!bed.server.asked(&format!(
        "/codex/codex-package-{}.tar.gz",
        bed.platform.codex()
    )));
    bed.assert_not_installed(AgentKind::Codex);
}

/// The Windows default staging folder (no `scratch` given) is under the
/// managed root, and is gone afterwards. Unix stages under the system temp
/// folder, which a test must not write to.
#[cfg(windows)]
#[tokio::test]
async fn the_default_staging_folder_is_removed() {
    let bed = Bed::new("staging").await;
    bed.serve_claude("1.0.0", &program("1.0.0"), None);
    let ctx = Ctx {
        scratch: None,
        ..bed.ctx()
    };
    install(AgentKind::Claude, &ctx).await.unwrap();
    assert!(!bed.root.join(".downloads").join("claude").exists());
    bed.server.put(
        &bed.claude_binary_path("1.0.0"),
        Served::Cut(program("1.0.0")),
    );
    assert!(install(AgentKind::Claude, &ctx).await.is_err());
    assert!(!bed.root.join(".downloads").join("claude").exists());
}

/// DELETE /agents/{id}/install over a running build: Unix removes it (the
/// program keeps its inode; a session's lease is what refuses there), and
/// Windows answers 409 with the installation untouched.
#[tokio::test]
async fn uninstall_leaves_a_running_build_whole_on_windows() {
    use axum::extract::Path as UrlPath;
    let bed = Bed::new("uninstall").await;
    let state = Arc::new(crate::AppState::new(
        "token".into(),
        "test".into(),
        1,
        0,
        bed.dir.join("data"),
        bed.dir.join("config"),
    ));
    assert_eq!(state.managed_root, bed.root);
    bed.serve_claude("1.0.0", &program("1.0.0"), None);
    bed.install(AgentKind::Claude).await.unwrap();
    let installed = bed.root.join("claude/1.0.0/bin").join(exe("claude"));
    let running = Running::start(&bed.resolve("claude").unwrap(), &bed.dir);

    let uninstall = || {
        crate::runtimes::uninstall_agent(
            axum::extract::State(state.clone()),
            UrlPath("claude".to_string()),
        )
    };
    let response = uninstall().await;
    if cfg!(windows) {
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert!(installed.is_file());
        assert!(bed.resolve("claude").is_some());
        running.stop();
        assert_eq!(uninstall().await.status(), StatusCode::OK);
    } else {
        assert_eq!(response.status(), StatusCode::OK);
        running.stop();
    }
    assert_eq!(bed.resolve("claude"), None);
    assert!(!bed.root.join("claude").exists());
    assert!(std::fs::symlink_metadata(bed.root.join("bin/claude")).is_err());
    assert_eq!(names_under(&bed.root.join("bin")), Vec::<String>::new());
}

/// With a legacy root beside the shared one, a refusal in either leaves
/// both installations whole: every tree is taken out of use before any is
/// removed, and the ones already taken go back.
#[cfg(windows)]
#[tokio::test]
async fn an_uninstall_one_root_refuses_removes_nothing_from_the_other() {
    use axum::extract::Path as UrlPath;
    use std::os::windows::fs::OpenOptionsExt;
    let bed = Bed::new("uninstall-roots").await;
    bed.serve_claude("1.0.0", &program("1.0.0"), None);
    bed.install(AgentKind::Claude).await.unwrap();
    let installed = bed.root.join("claude/1.0.0/bin/claude.exe");
    let legacy = bed.dir.join("legacy").join("agents");
    let old = legacy.join("claude/0.9.0/bin/claude.exe");
    std::fs::create_dir_all(old.parent().unwrap()).unwrap();
    std::fs::write(&old, program("0.9.0")).unwrap();
    activation::point(&legacy, "claude", "../claude/0.9.0/bin/claude.exe").unwrap();
    let mut state = crate::AppState::new(
        "token".into(),
        "test".into(),
        1,
        0,
        bed.dir.join("data"),
        bed.dir.join("config"),
    );
    assert_eq!(state.managed_root, bed.root);
    state.legacy_managed_root = Some(legacy.clone());
    let state = Arc::new(state);
    let uninstall = || {
        crate::runtimes::uninstall_agent(
            axum::extract::State(state.clone()),
            UrlPath("claude".to_string()),
        )
    };
    let aside = |root: &Path| {
        std::fs::read_dir(root)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with(".gone-"))
    };

    // The shared root comes first and is free; the legacy one is in use.
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&old)
        .unwrap();
    assert_eq!(uninstall().await.status(), StatusCode::CONFLICT);
    assert!(installed.is_file() && old.is_file());
    assert_eq!(bed.resolve("claude"), Some(installed.clone()));
    assert_eq!(
        activation::resolve(&legacy.join("bin"), "claude"),
        Some(old.clone())
    );
    assert!(!aside(&bed.root) && !aside(&legacy));

    drop(held);
    assert_eq!(uninstall().await.status(), StatusCode::OK);
    assert_eq!(bed.resolve("claude"), None);
    assert_eq!(activation::resolve(&legacy.join("bin"), "claude"), None);
    assert!(!bed.root.join("claude").exists() && !legacy.join("claude").exists());
}

/// The copy a download takes when its destination is on another filesystem
/// keeps the bytes and the mode, and a stop ends it without finishing.
#[test]
fn a_copy_across_filesystems_can_be_stopped() {
    let dir = chimaera_core::test_support::temp_path(format!(
        "chimaera-install-copy-{}",
        &chimaera_core::generate_token()[..8]
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let from = dir.join("from");
    // More than one slice.
    let bytes: Vec<u8> = (0..(3 << 20) + 17).map(|i| (i % 251) as u8).collect();
    std::fs::write(&from, &bytes).unwrap();
    add_exec(&from).unwrap();
    let stop = CancellationToken::new();
    let to = dir.join("to");
    assert!(copy_file(&from, &to, &stop).unwrap());
    assert_eq!(std::fs::read(&to).unwrap(), bytes);
    assert!(chimaera_core::paths::is_executable(&to) || cfg!(windows));

    stop.cancel();
    let partial = dir.join("partial");
    assert!(!copy_file(&from, &partial, &stop).unwrap());
    assert_eq!(std::fs::metadata(&partial).unwrap().len(), 0);
}

/// A daemon killed mid-install leaves its scratch folder under the temp
/// folder; the next install of that agent removes it once it is old enough
/// to be nobody's running install, and nothing else.
#[test]
fn an_old_scratch_folder_of_the_same_agent_is_swept() {
    let parent = chimaera_core::test_support::temp_path(format!(
        "chimaera-install-sweep-{}",
        &chimaera_core::generate_token()[..8]
    ));
    let made = |name: &str| {
        let dir = parent.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("claude.download"), b"half").unwrap();
        dir
    };
    let fresh = made("chimaera-claude.aaaaaa");
    let left = made("chimaera-claude.bbbbbb");
    let others = [
        made("chimaera-codex.cccccc"),
        made("chimaera-claude.dddddd-kept"),
        made("chimaera-claude"),
    ];
    let file = parent.join("chimaera-claude.eeeeee");
    std::fs::write(&file, b"not a folder").unwrap();

    let now = std::time::SystemTime::now();
    // Young: it may be another daemon's install, still running.
    sweep_scratch(&fresh, AgentKind::Claude, now + STALE_SCRATCH / 2);
    assert!(left.is_dir());
    sweep_scratch(&fresh, AgentKind::Claude, now + STALE_SCRATCH * 2);
    assert!(!left.exists());
    assert!(fresh.is_dir() && file.is_file());
    assert!(others.iter().all(|dir| dir.is_dir()));
}

// --- real vendor archives (by hand) -----------------------------------------------------

/// What one real archive holds, as far as the unpacker's rules care.
#[derive(Default, Debug)]
struct Census {
    entries: usize,
    folders: usize,
    files: usize,
    links: usize,
    links_leaving: usize,
    hard_links: usize,
    /// Hard links naming a regular file the archive listed before them: the
    /// only ones a package may hold.
    hard_links_to_own_files: usize,
    repeated_files: usize,
    root_entries: usize,
    /// Any other kind (sparse, device, FIFO): the first few, by name.
    other: Vec<String>,
}

fn tar_census(archive: &Path) -> Census {
    let mut census = Census::default();
    let file = std::fs::File::open(archive).unwrap();
    let mut tar = tar::Archive::new(flate2::read::MultiGzDecoder::new(io::BufReader::new(file)));
    let mut files = std::collections::HashSet::new();
    for entry in tar.entries().unwrap() {
        let entry = entry.unwrap();
        let kind = entry.header().entry_type();
        if matches!(
            kind,
            tar::EntryType::XGlobalHeader | tar::EntryType::XHeader
        ) {
            continue;
        }
        census.entries += 1;
        let name = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
        let plain = name
            .trim_start_matches("./")
            .trim_end_matches('/')
            .to_string();
        if plain.is_empty() || plain == "." {
            census.root_entries += 1;
            continue;
        }
        let target = entry
            .link_name_bytes()
            .map(|t| String::from_utf8_lossy(&t).into_owned())
            .unwrap_or_default();
        match kind {
            tar::EntryType::Directory => census.folders += 1,
            tar::EntryType::Regular | tar::EntryType::Continuous => {
                census.files += 1;
                if !files.insert(plain) {
                    census.repeated_files += 1;
                }
            }
            tar::EntryType::Symlink => {
                census.links += 1;
                let depth = plain.split('/').count() as i64 - 1;
                let mut at = depth;
                let leaves = target.starts_with('/')
                    || target.split('/').any(|part| {
                        match part {
                            ".." => at -= 1,
                            "" | "." => {}
                            _ => at += 1,
                        }
                        at < 0
                    });
                if leaves {
                    census.links_leaving += 1;
                }
            }
            tar::EntryType::Link => {
                census.hard_links += 1;
                let target = target.trim_start_matches("./").trim_end_matches('/');
                if files.contains(target) {
                    census.hard_links_to_own_files += 1;
                }
            }
            other => {
                if census.other.len() < 8 {
                    census.other.push(format!("{plain} ({other:?})"));
                }
            }
        }
    }
    census
}

fn zip_census(archive: &Path) -> Census {
    let mut census = Census::default();
    let file = std::fs::File::open(archive).unwrap();
    let mut zip = zip::ZipArchive::new(io::BufReader::new(file)).unwrap();
    let mut files = std::collections::HashSet::new();
    for i in 0..zip.len() {
        let entry = zip.by_index(i).unwrap();
        census.entries += 1;
        let name = String::from_utf8_lossy(entry.name_raw()).into_owned();
        let plain = name
            .trim_start_matches("./")
            .trim_end_matches('/')
            .to_string();
        let mode = entry.unix_mode().unwrap_or(0o644);
        if plain.is_empty() || plain == "." {
            census.root_entries += 1;
        } else if entry.is_dir() {
            census.folders += 1;
        } else if mode & 0o170000 == 0o120000 {
            census.links += 1;
        } else if mode & 0o170000 == 0o100000 || mode & 0o170000 == 0 {
            census.files += 1;
            if !files.insert(plain) {
                census.repeated_files += 1;
            }
        } else if census.other.len() < 8 {
            census.other.push(format!("{plain} (mode {mode:o})"));
        }
    }
    census
}

/// Lists real vendor archives and feeds each through the installer's own
/// unpacker. Never part of an automatic run, and it downloads nothing:
/// someone who has agreed to the downloads puts the archives in a folder and
/// runs
/// `CHIMAERA_REAL_ARCHIVES=<folder> cargo test -p chimaera-server --lib -- --ignored --nocapture real_vendor_archives`.
/// `*.tar.gz` and `*.zip` are unpacked with `toolchain::unpack_package` (a
/// file whose name starts with `agy-cli` as the installer takes it: its
/// `antigravity` member alone), any other `*.gz` through [`gunzip`].
/// Nothing in an archive is run, and what is unpacked is removed again.
///
/// On Windows the unpacker checks a symbolic link and never makes it, so a
/// pass here says the archive's names, kinds and hard links are ones the
/// rules take; the census beside each result is what the Unix path meets.
#[test]
#[ignore = "by hand: needs CHIMAERA_REAL_ARCHIVES, a folder of vendor archives"]
fn real_vendor_archives_go_through_the_unpacker() {
    let folder = PathBuf::from(
        std::env::var_os("CHIMAERA_REAL_ARCHIVES").expect("set CHIMAERA_REAL_ARCHIVES to a folder"),
    );
    let out = chimaera_core::test_support::temp_path(format!(
        "chimaera-install-real-{}",
        &chimaera_core::generate_token()[..8]
    ));
    std::fs::create_dir_all(&out).unwrap();
    let mut archives: Vec<PathBuf> = std::fs::read_dir(&folder)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    archives.sort();
    let mut refused = Vec::new();
    for archive in archives {
        let name = archive.file_name().unwrap().to_string_lossy().into_owned();
        let size = std::fs::metadata(&archive).unwrap().len();
        let dest = out.join("unpacked");
        let never: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(|| false);
        let (census, result) = if name.ends_with(".tar.gz") || name.ends_with(".zip") {
            let (kind, census) = if name.ends_with(".zip") {
                ("zip", zip_census(&archive))
            } else {
                ("tar.gz", tar_census(&archive))
            };
            let only = name
                .starts_with("agy-cli")
                .then(|| Path::new("antigravity"));
            let result = toolchain::unpack_package(
                &archive,
                kind,
                &dest,
                toolchain::UNPACKED_MAX,
                toolchain::ENTRIES_MAX,
                only,
                never,
            )
            .map(|bytes| format!("unpacked, {bytes} bytes in {} files", files_under(&dest)));
            (Some(census), result)
        } else if name.ends_with(".gz") {
            let to = out.join("gunzipped");
            let result = gunzip(&archive, &to, &CancellationToken::new(), ARTIFACT_MAX).map(|()| {
                let bytes = std::fs::metadata(&to).unwrap().len();
                let _ = std::fs::remove_file(&to);
                format!("gunzipped, one file of {bytes} bytes")
            });
            (None, result)
        } else {
            continue;
        };
        let _ = std::fs::remove_dir_all(&dest);
        println!("ARCHIVE {name} ({size} bytes)");
        if let Some(census) = census {
            println!("  holds: {census:?}");
        }
        match result {
            Ok(done) => println!("  result: {done}"),
            Err(why) => {
                println!("  result: REFUSED: {why}");
                refused.push(name);
            }
        }
    }
    assert!(refused.is_empty(), "refused: {refused:?}");
}

fn files_under(dir: &Path) -> usize {
    let mut pending = vec![dir.to_path_buf()];
    let mut files = 0;
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => pending.push(entry.path()),
                Ok(_) => files += 1,
                Err(_) => {}
            }
        }
    }
    files
}

// --- pure parts -----------------------------------------------------------------------

#[test]
fn every_platform_names_its_vendor_artifacts() {
    let on = |os, arch, musl| Platform { os, arch, musl };

    let p = on(Os::Windows, Arch::X86_64, false);
    assert_eq!(p.claude(), "win32-x64");
    assert_eq!(p.codex(), "x86_64-pc-windows-msvc");
    assert_eq!(p.agy(), "windows_amd64");
    assert_eq!(p.cursor(), "windows/x64/agent-cli-package.zip");
    assert_eq!(p.grok("1.2.3"), "grok-1.2.3-windows-x86_64.exe");

    let p = on(Os::Windows, Arch::Aarch64, false);
    assert_eq!(p.claude(), "win32-arm64");
    assert_eq!(p.codex(), "aarch64-pc-windows-msvc");
    assert_eq!(p.agy(), "windows_arm64");
    assert_eq!(p.cursor(), "windows/arm64/agent-cli-package.zip");
    assert_eq!(p.grok("1.2.3"), "grok-1.2.3-windows-aarch64.exe");

    // What the scripts built from `uname`, name for name.
    let p = on(Os::Darwin, Arch::Aarch64, false);
    assert_eq!(p.claude(), "darwin-arm64");
    assert_eq!(p.codex(), "aarch64-apple-darwin");
    assert_eq!(p.agy(), "darwin_arm64");
    assert_eq!(p.cursor(), "darwin/arm64/agent-cli-package.tar.gz");
    assert_eq!(p.grok("1.2.3"), "grok-1.2.3-macos-aarch64.gz");

    let p = on(Os::Darwin, Arch::X86_64, false);
    assert_eq!(p.claude(), "darwin-x64");
    assert_eq!(p.codex(), "x86_64-apple-darwin");
    assert_eq!(p.agy(), "darwin_amd64");

    let p = on(Os::Linux, Arch::X86_64, false);
    assert_eq!(p.claude(), "linux-x64");
    assert_eq!(p.codex(), "x86_64-unknown-linux-musl");
    assert_eq!(p.agy(), "linux_amd64");
    assert_eq!(p.cursor(), "linux/x64/agent-cli-package.tar.gz");
    assert_eq!(p.grok("1.2.3"), "grok-1.2.3-linux-x86_64.gz");

    let p = on(Os::Linux, Arch::Aarch64, true);
    assert_eq!(p.claude(), "linux-arm64-musl");
    assert_eq!(p.codex(), "aarch64-unknown-linux-musl");
    assert_eq!(p.agy(), "linux_arm64_musl");
}

#[test]
fn versions_and_checksums_are_read_strictly() {
    for good in ["1.0.0", "2.1.331", "0.174.0-alpha.2", "2026.12.04-3564be9"] {
        assert!(plain_version(good) && dotted_version(good), "{good}");
    }
    for bad in [
        "",
        "1/2",
        "1.0 0",
        "1.0.0\n",
        "a$b",
        "..",
        "é1.0",
        &"1".repeat(97),
    ] {
        assert!(!(plain_version(bad) && dotted_version(bad)), "{bad:?}");
    }
    assert!(plain_version("v1") && !dotted_version("v1"));
    assert!(!dotted_version("1.") && !dotted_version("1.x"));

    let sum = "a".repeat(64);
    let sums = format!(
        "{}  other.tar.gz\n{sum}  pkg.tar.gz\n{sum} *star.tar.gz\n",
        "b".repeat(64)
    );
    assert_eq!(sums_line(&sums, "pkg.tar.gz"), Some(sum.clone()));
    assert_eq!(sums_line(&sums, "kg.tar.gz"), None);
    assert_eq!(sums_line(&sums, "star.tar.gz"), None);
    assert_eq!(sums_line("zz  pkg.tar.gz\n", "pkg.tar.gz"), None);
    assert_eq!(sums_line(&format!("{sum}pkg.tar.gz\n"), "pkg.tar.gz"), None);

    let manifest = format!(r#"{{"platforms":{{"win32-x64":{{"checksum":"{sum}"}}}}}}"#);
    assert_eq!(claude_checksum(&manifest, "win32-x64"), Some(sum));
    assert_eq!(claude_checksum(&manifest, "win32-arm64"), None);
    assert_eq!(
        claude_checksum(
            r#"{"platforms":{"win32-x64":{"checksum":"abc"}}}"#,
            "win32-x64"
        ),
        None
    );
    assert_eq!(claude_checksum("not json", "win32-x64"), None);

    // The release, from the bash installer's line and the PowerShell one's.
    assert_eq!(
        cursor_release("x\nDOWNLOAD_URL=\"https://downloads.cursor.com/lab/2026.12.04-3564be9/${OS}/${ARCH}/agent-cli-package.tar.gz\"\n"),
        Some("2026.12.04-3564be9")
    );
    assert_eq!(
        cursor_release("$url = \"https://downloads.cursor.com/lab/2026.12.04-3564be9/windows/$arch/agent-cli-package.zip\""),
        Some("2026.12.04-3564be9")
    );
    assert_eq!(cursor_release("no release here"), None);
}

#[test]
fn only_https_is_fetched_from_the_pins() {
    let sources = Sources::default();
    assert!(!sources.insecure);
    for pin in [
        &sources.claude,
        &sources.codex,
        &sources.agy,
        &sources.agy_chat,
        &sources.cursor_installer,
        &sources.cursor_downloads,
        &sources.grok,
    ] {
        assert!(pin.starts_with("https://"), "{pin}");
    }
    let ctx = |insecure| Ctx {
        root: PathBuf::from("root"),
        sources: Sources {
            insecure,
            ..Sources::default()
        },
        platform: Platform {
            os: Os::Linux,
            arch: Arch::X86_64,
            musl: false,
        },
        out: Arc::new(|_: &str| {}),
        stop: CancellationToken::new(),
        scratch: None,
        artifact_max: ARTIFACT_MAX,
        expected: None,
    };
    let strict = ctx(false);
    assert!(checked_url(&strict, "https://example.test/a").is_ok());
    for refused in [
        "http://example.test/a",
        "file:///etc/passwd",
        "-o out",
        "https://example.test/a b",
        "https://example.test/a\n-o out",
        "",
    ] {
        assert!(checked_url(&strict, refused).is_err(), "{refused:?}");
    }
    // A fixture server's plain http, and nothing looser than that.
    let loose = ctx(true);
    assert!(checked_url(&loose, "http://127.0.0.1:9/a").is_ok());
    assert!(checked_url(&loose, "file:///etc/passwd").is_err());

    // A debug sources file names known sources only.
    assert!(serde_json::from_str::<Sources>(r#"{"claude":"http://127.0.0.1:9/c"}"#).is_ok());
    assert!(serde_json::from_str::<Sources>(r#"{"claude":"x","elsewhere":"y"}"#).is_err());
    assert!(serde_json::from_str::<Sources>(r#"{"insecure":true}"#).is_err());
}
