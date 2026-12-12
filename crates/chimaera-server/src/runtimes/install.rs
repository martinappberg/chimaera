//! The managed installs themselves: fetch an agent's official build, check
//! it, unpack it, and point `bin/<agent>` at it. One implementation for
//! macOS, Linux and Windows, in the daemon's own process; it replaced the
//! `/bin/bash` scripts this module's parent used to compose (curl, tar,
//! `uname`, `sha256sum`, `ln -sfn`), with the same sources, the same checks
//! and, on Unix, the same files on disk.
//!
//! - **Sources** are the pins in [`Sources::default`], one per agent (the
//!   parent module's notes say where each comes from). Nothing a client
//!   sends reaches a URL. HTTPS only, redirects included.
//! - **Checks**: Claude's sha256 from its release manifest, Codex's from the
//!   release's `codex-package_SHA256SUMS`, Antigravity's sha512 from its
//!   manifest, the Antigravity chat runtime's sha256 from [`AGY_CHAT_SHA256`]
//!   (Google publishes none; its version is pinned in source, so its hashes
//!   are too). Cursor and Grok publish none for these artifacts, so they are
//!   trusted as far as their own installers trust them: HTTPS from the
//!   vendor's host, and the install says so ([`NO_CHECKSUM`]), as it does for
//!   a chat runtime zip with no pin. A version string builds paths and messages, so anything
//!   outside `[0-9.A-Za-z-]` is refused before it is used or shown.
//! - **Bounds**: a download stops past [`ARTIFACT_MAX`] (text past
//!   [`TEXT_MAX`]) and after [`DOWNLOAD_TIMEOUT_S`]; archives go through the
//!   plugin tools' unpacker by its rules for an agent's package
//!   (`plugins::toolchain::unpack_package`: entries created beneath the
//!   target folder only, no `..`, no absolute path, a link only when it
//!   stays inside, a hard link only to a file the same archive unpacked,
//!   4 GiB and 200,000 entries at most). Downloads stream to disk through a
//!   few 256 KiB slices; a writer on the blocking pool hashes and writes
//!   them, so neither runs on the reactor.
//! - **Stopping**: [`Ctx::stop`] ends a download (curl is killed), an
//!   unpack (between entries), a gunzip, a cross-filesystem copy (between
//!   1 MiB slices), the `chmod` pass and a `--version` run, and the
//!   install then ends by itself, removing what it staged. It is never
//!   dropped mid-way, so a retry never meets a half-written staging folder
//!   that something is still writing. What does not watch it is short or
//!   must finish: `ldd` (5 s at most), one rename, and removing the
//!   staging and scratch folders, which is the stop's own cleanup (a tree
//!   of at most 200,000 entries; slow on a network home).
//! - **Activation** is `activation::point`, last, after everything is on
//!   disk. Windows differences (the pointer file, a folder per install) are
//!   that module's.
//! - **An automatic update** (`Ctx::expected`, from
//!   `agent_updates::after_launch` through `agent_setup::auto_update`)
//!   installs exactly the release its background check saw: a vendor release
//!   that moved since fails the install where the version is read
//!   ([`check_release`]), and the staged build must report that version
//!   itself before anything is activated ([`check_candidate`]). Each pointer
//!   it moves first keeps what it named as `bin/.<name>.previous`
//!   (`activation::remember_previous`), whose package `runtime_retention`
//!   keeps, so a person can go back by setting that build's path. A person's
//!   install has no expected version and keeps no previous.
//!
//! What differs from the scripts on Unix, on purpose: an archive's files
//! land 0755 or 0644 (the unpacker's rule) with the time of the install,
//! where `tar` kept the archive's own modes and times; a hard link to a
//! file of the same archive lands as a copy of it, and a hard link to
//! anything else, a link that leaves the folder, a device, a FIFO or a
//! sparse file refuses the archive, where `tar` made them; the Antigravity
//! chat runtime is unpacked here, so the host no longer needs `unzip`; a
//! download that crosses filesystems is copied beside its destination and
//! renamed, where `mv` wrote it in place.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sha2::{Digest, Sha256, Sha512};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

use super::activation;
use crate::agents::AgentKind;
use crate::plugins::toolchain;

/// A version, a manifest, a checksum list or an installer script.
const TEXT_MAX: u64 = 4 << 20;
/// One downloaded artifact. The largest today is Cursor's package, about
/// 200 MiB.
pub(crate) const ARTIFACT_MAX: u64 = 2 << 30;
/// One download's wall clock; the whole install has the operation's.
const DOWNLOAD_TIMEOUT_S: u64 = 900;
/// `<agent> --version`: a node-backed CLI's first start unpacks a cache.
const VERSION_TIMEOUT: Duration = Duration::from_secs(60);
/// How much of a program's output an install shows.
const PROGRAM_OUTPUT_MAX: usize = 16 << 10;

/// Where each agent's build comes from. The defaults are the pins; a debug
/// build can be pointed at a fixture server ([`Sources::current`]).
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Sources {
    pub(crate) claude: String,
    pub(crate) codex: String,
    pub(crate) agy: String,
    pub(crate) agy_chat: String,
    pub(crate) cursor_installer: String,
    pub(crate) cursor_downloads: String,
    pub(crate) grok: String,
    /// The sha256 of each Antigravity chat runtime zip, by file name
    /// ([`AGY_CHAT_SHA256`] unless a fixture names its own).
    pub(crate) agy_chat_sha256: std::collections::BTreeMap<String, String>,
    /// Plain http allowed: a fixture server on the loopback, never a pin.
    #[serde(skip)]
    pub(crate) insecure: bool,
}

impl Default for Sources {
    fn default() -> Self {
        Self {
            claude: super::CLAUDE_DOWNLOAD_BASE.into(),
            codex: super::CODEX_RELEASE_BASE.into(),
            agy: super::AGY_MANIFEST_BASE.into(),
            agy_chat: "https://dl.google.com/agy-extensions/releases".into(),
            cursor_installer: super::CURSOR_INSTALLER.into(),
            cursor_downloads: "https://downloads.cursor.com/lab".into(),
            grok: "https://x.ai/cli".into(),
            agy_chat_sha256: AGY_CHAT_SHA256
                .iter()
                .filter(|(_, sha)| !sha.is_empty())
                .map(|(name, sha)| (name.to_string(), sha.to_string()))
                .collect(),
            insecure: false,
        }
    }
}

/// The sha256 of each Antigravity chat runtime zip at
/// `chimaera_agent::acp::TESTED_AGY_VERSION`, by the file name under
/// `<agy_chat>/<macos|linux>/`. Google publishes no checksum for these, but
/// the version is pinned, so the bytes are too: these were taken from the
/// vendor's files when the version was pinned, and change with it (a test
/// holds the names to the version). An empty value is not pinned: the
/// install says the download is unchecked, as Cursor's and Grok's do.
const AGY_CHAT_SHA256: [(&str, &str); 4] = [
    (
        "agy-acp-server-1.4.5-darwin-arm64.zip",
        "886fff7767d08994ca39eb02c3d01a7532c7325a94aa33aaf52d52068733284f",
    ),
    (
        "agy-acp-server-1.4.5-darwin-x86_64.zip",
        "b39f3573c03b9acb9df028853f647527f1f3133f32bd77e78b796e48a205114a",
    ),
    (
        "agy-acp-server-1.4.5-linux-arm64.zip",
        "7d64246633ae094f67e3bbcd2d679e89048f91346d5339313336e7483f40f056",
    ),
    (
        "agy-acp-server-1.4.5-linux-x86_64.zip",
        "923923a0d7dc8073f66cc6f78647a3107e3a7ee2b7e1a24df8b3927b5188013b",
    ),
];

/// The variable a DEBUG build reads a fixture server's addresses from.
#[cfg(debug_assertions)]
const SOURCES_ENV: &str = "CHIMAERA_AGENT_INSTALL_SOURCES";

impl Sources {
    /// The pins. A debug build started with `CHIMAERA_AGENT_INSTALL_SOURCES`
    /// naming a JSON file of this struct's fields uses those instead, plain
    /// http allowed: how the install flow is driven end to end against a
    /// local fixture server. A file that cannot be read fails the install
    /// rather than falling back to the pins: whoever set the variable did not
    /// ask for a vendor download. A release build has no such switch.
    pub(crate) async fn current() -> Result<Sources, String> {
        #[cfg(debug_assertions)]
        if let Some(path) = std::env::var_os(SOURCES_ENV).filter(|p| !p.is_empty()) {
            let read = async {
                let bytes = tokio::fs::read(&path).await.map_err(|e| e.to_string())?;
                if bytes.len() as u64 > TEXT_MAX {
                    return Err("too large".to_string());
                }
                serde_json::from_slice::<Sources>(&bytes).map_err(|e| e.to_string())
            };
            let file = Path::new(&path).display().to_string();
            let mut sources = read
                .await
                .map_err(|e| format!("the debug agent sources file {file} is unusable: {e}"))?;
            sources.insecure = true;
            tracing::warn!(
                %file,
                "agent installs use the debug sources file, not the official sources"
            );
            return Ok(sources);
        }
        Ok(Sources::default())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Os {
    Darwin,
    Linux,
    Windows,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Arch {
    X86_64,
    Aarch64,
}

/// What the scripts read from `uname` and the host's libc.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Platform {
    pub(crate) os: Os,
    pub(crate) arch: Arch,
    /// A musl host (Alpine): the daemon itself is a static musl binary on
    /// every Linux, so this is read from the host, never from the build.
    pub(crate) musl: bool,
}

impl Platform {
    pub(crate) async fn detect() -> Result<Platform, String> {
        let os = match std::env::consts::OS {
            "macos" => Os::Darwin,
            "linux" => Os::Linux,
            "windows" => Os::Windows,
            other => return Err(format!("unsupported OS {other}")),
        };
        let arch = match std::env::consts::ARCH {
            "x86_64" => Arch::X86_64,
            "aarch64" => Arch::Aarch64,
            other => return Err(format!("unsupported architecture {other}")),
        };
        let musl = os == Os::Linux && host_is_musl().await;
        Ok(Platform { os, arch, musl })
    }

    fn arch_name(self) -> &'static str {
        match self.arch {
            Arch::X86_64 => "x86_64",
            Arch::Aarch64 => "aarch64",
        }
    }

    /// `x64` / `arm64`, as Claude and Cursor spell it.
    fn x64_name(self) -> &'static str {
        match self.arch {
            Arch::X86_64 => "x64",
            Arch::Aarch64 => "arm64",
        }
    }

    fn os_name(self) -> &'static str {
        match self.os {
            Os::Darwin => "darwin",
            Os::Linux => "linux",
            Os::Windows => "windows",
        }
    }

    /// Claude's release platform: `darwin-arm64`, `linux-x64-musl`,
    /// `win32-x64` (the name its own `install.ps1` uses).
    pub(crate) fn claude(self) -> String {
        let os = match self.os {
            Os::Windows => "win32",
            _ => self.os_name(),
        };
        let musl = if self.musl { "-musl" } else { "" };
        format!("{os}-{}{musl}", self.x64_name())
    }

    /// Codex's release triple. Linux is always the static musl build.
    pub(crate) fn codex(self) -> String {
        let rest = match self.os {
            Os::Darwin => "apple-darwin",
            Os::Linux => "unknown-linux-musl",
            Os::Windows => "pc-windows-msvc",
        };
        format!("{}-{rest}", self.arch_name())
    }

    /// Antigravity's manifest platform: `darwin_arm64`, `linux_amd64_musl`,
    /// `windows_amd64` (its own `install.ps1`).
    pub(crate) fn agy(self) -> String {
        let arch = match self.arch {
            Arch::X86_64 => "amd64",
            Arch::Aarch64 => "arm64",
        };
        let musl = if self.musl { "_musl" } else { "" };
        format!("{}_{arch}{musl}", self.os_name())
    }

    /// Cursor's package path under a release: the Windows installer names a
    /// zip, the Unix one a tarball.
    pub(crate) fn cursor(self) -> String {
        let ext = if self.os == Os::Windows {
            "zip"
        } else {
            "tar.gz"
        };
        format!(
            "{}/{}/agent-cli-package.{ext}",
            self.os_name(),
            self.x64_name()
        )
    }

    /// Grok's artifact for `version`: a gzipped binary on Unix, the bare
    /// `.exe` its own `install.ps1` fetches on Windows.
    pub(crate) fn grok(self, version: &str) -> String {
        let arch = self.arch_name();
        match self.os {
            Os::Darwin => format!("grok-{version}-macos-{arch}.gz"),
            Os::Linux => format!("grok-{version}-linux-{arch}.gz"),
            Os::Windows => format!("grok-{version}-windows-{arch}.exe"),
        }
    }
}

/// The scripts' musl test: the loader's well-known names, else what `ldd`
/// says of a system binary.
async fn host_is_musl() -> bool {
    let known = tokio::task::spawn_blocking(|| {
        ["/lib/libc.musl-x86_64.so.1", "/lib/libc.musl-aarch64.so.1"]
            .iter()
            .any(|p| Path::new(p).is_file())
    })
    .await
    .unwrap_or(false);
    if known {
        return true;
    }
    let mut cmd = tokio::process::Command::from(chimaera_core::proc::command("ldd"));
    cmd.arg("/bin/ls")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    match tokio::time::timeout(Duration::from_secs(5), cmd.output()).await {
        Ok(Ok(out)) => {
            String::from_utf8_lossy(&out.stdout).contains("musl")
                || String::from_utf8_lossy(&out.stderr).contains("musl")
        }
        _ => false,
    }
}

/// A line for whoever is watching the install.
pub(crate) type Out = Arc<dyn Fn(&str) + Send + Sync>;

/// One install's surroundings.
pub(crate) struct Ctx {
    /// The managed root, `~/.chimaera/agents`.
    pub(crate) root: PathBuf,
    pub(crate) sources: Sources,
    pub(crate) platform: Platform,
    pub(crate) out: Out,
    /// Cancel or the deadline: the install ends by itself soon after.
    pub(crate) stop: CancellationToken,
    /// Where downloads are staged, when not the default (`Scratch::make`).
    pub(crate) scratch: Option<PathBuf>,
    /// One artifact's ceiling: [`ARTIFACT_MAX`] outside tests.
    pub(crate) artifact_max: u64,
    /// An automatic update's release, as its background check read it:
    /// [`check_release`] and [`check_candidate`] hold the install to it,
    /// and each pointer it moves remembers its previous target. `None` for
    /// a person's install.
    pub(crate) expected: Option<String>,
}

impl Ctx {
    fn say(&self, line: impl AsRef<str>) {
        (self.out)(&format!("chimaera: {}", line.as_ref()));
    }
    fn stopped(&self) -> Result<(), String> {
        if self.stop.is_cancelled() {
            return Err(STOPPED.into());
        }
        Ok(())
    }
    fn agent_dir(&self, kind: AgentKind) -> PathBuf {
        self.root.join(kind.as_str())
    }
}

/// Said by an install whose vendor publishes nothing to check the download
/// against (Cursor, Grok, an Antigravity chat runtime with no pin): the
/// progress must not read as if it was checked.
const NO_CHECKSUM: &str =
    "no checksum is published for this download; it is trusted as the vendor's own installer trusts it (HTTPS from the vendor's host)";

/// The error of an install that was told to stop; whoever stopped it knows
/// why and says so.
pub(crate) const STOPPED: &str = "the installation was stopped";

/// Whether Chimaera installs this agent itself. Gemini is retired from the
/// catalog and needs a node runtime.
pub(crate) fn supported(kind: AgentKind) -> bool {
    kind != AgentKind::Gemini
}

/// Install or update `kind` under `ctx.root`. The caller holds the agent's
/// install lock. An `Err` is a line for the user; nothing staged is left
/// behind either way.
pub(crate) async fn install(kind: AgentKind, ctx: &Ctx) -> Result<(), String> {
    let scratch = Scratch::make(ctx, kind).await?;
    let result = match kind {
        AgentKind::Claude => claude(ctx, &scratch).await,
        AgentKind::Codex => codex(ctx, &scratch).await,
        AgentKind::Antigravity => agy(ctx, &scratch).await,
        AgentKind::Cursor => cursor(ctx, &scratch).await,
        AgentKind::Grok => grok(ctx, &scratch).await,
        AgentKind::Gemini => Err("this agent has no managed installer".into()),
    };
    // The scripts' EXIT trap: what was staged goes, however it ended.
    scratch.remove().await;
    result
}

// --- the five installs --------------------------------------------------------

async fn claude(ctx: &Ctx, scratch: &Scratch) -> Result<(), String> {
    let kind = AgentKind::Claude;
    let base = &ctx.sources.claude;
    ctx.say(format!(
        "installing Claude Code from {base} into {}",
        ctx.agent_dir(kind).display()
    ));
    let platform = ctx.platform.claude();
    let version = fetch_text(ctx, &format!("{base}/latest")).await?;
    let version = version.trim_end_matches('\n');
    if !plain_version(version) {
        return Err(format!("unexpected version string from {base}/latest"));
    }
    if !dotted_version(version) {
        return Err(format!("unexpected version '{version}' from {base}/latest"));
    }
    check_release(ctx, version)?;
    let manifest = fetch_text(ctx, &format!("{base}/{version}/manifest.json")).await?;
    let checksum = claude_checksum(&manifest, &platform)
        .ok_or_else(|| format!("no checksum for {platform} in the release manifest"))?;
    ctx.say(format!("fetching claude {version} ({platform})"));
    let file = scratch.dir.join(activation::exe_name("claude"));
    let name = activation::exe_name("claude");
    let url = format!("{base}/{version}/{platform}/{name}");
    let actual = fetch_file(ctx, &url, &file, Hash::Sha256).await?;
    if !actual.eq_ignore_ascii_case(&checksum) {
        return Err(format!(
            "sha256 mismatch (expected {checksum}, got {actual})"
        ));
    }
    let package = single_binary_package(ctx, kind, version).await?;
    let placed = place_binary(ctx, kind, &package, file).await?;
    check_candidate(ctx, kind, &placed).await?;
    activate(ctx, kind, &package).await?;
    ctx.say(format!(
        "installed claude -> {}",
        ctx.root.join("bin").join("claude").display()
    ));
    print_version(ctx, kind, version).await
}

/// `platforms.<platform>.checksum` of Claude's release manifest: 64 hex
/// digits, or nothing.
fn claude_checksum(manifest: &str, platform: &str) -> Option<String> {
    let manifest: serde_json::Value = serde_json::from_str(manifest).ok()?;
    let checksum = manifest
        .get("platforms")?
        .get(platform)?
        .get("checksum")?
        .as_str()?;
    hex_of(checksum, 64).then(|| checksum.to_string())
}

/// The `codex-package-<triple>.tar.gz` variant, not the bare
/// `codex-<triple>.tar.gz`: only the package variant is covered by the
/// release's `codex-package_SHA256SUMS`. The WHOLE tree lands as the
/// package folder: codex resolves its code-mode host and its bundled rg and
/// shell from beside its own executable (field failure on 0.152.0 with the
/// entrypoint alone: "host executable was not found").
async fn codex(ctx: &Ctx, scratch: &Scratch) -> Result<(), String> {
    let kind = AgentKind::Codex;
    let base = &ctx.sources.codex;
    let triple = ctx.platform.codex();
    ctx.say(format!(
        "installing Codex from {base} into {}",
        ctx.agent_dir(kind).display()
    ));
    // The package unpacks beside its destination, so activation is a rename
    // on one filesystem instead of a copy of ~270 MB off a temp folder.
    // Nothing can resolve the staging tree: no pointer names it.
    let stage = ctx.agent_dir(kind).join(".staging");
    scratch.also(&stage);
    scratch.also(&ctx.agent_dir(kind).join(".staging.old"));
    let name = format!("codex-package-{triple}.tar.gz");
    let archive = scratch.dir.join("codex.tar.gz");
    let actual = fetch_file(ctx, &format!("{base}/{name}"), &archive, Hash::Sha256).await?;
    let sums = fetch_text(ctx, &format!("{base}/codex-package_SHA256SUMS")).await?;
    let checksum = sums_line(&sums, &name)
        .ok_or_else(|| format!("no checksum for {name} in codex-package_SHA256SUMS"))?;
    if !actual.eq_ignore_ascii_case(&checksum) {
        return Err(format!(
            "sha256 mismatch (expected {checksum}, got {actual})"
        ));
    }
    // One install per agent (the install lock), so the fixed staging names
    // are unshared: reclaim whatever a killed run stranded.
    scratch.remove_extra().await;
    unpack(ctx, &archive, "tar.gz", &stage, None).await?;
    let bin = stage.join("bin");
    let stop = ctx.stop.clone();
    blocking(move || add_exec_tree(&bin, &stop)).await?;
    let staged = stage.join("bin").join(activation::exe_name("codex"));
    let ran = run_program(ctx, &staged, &["--version"], &[]).await?;
    let version = ran
        .stdout
        .lines()
        .find_map(|line| line.strip_prefix("codex-cli "))
        .map(str::trim_end)
        .unwrap_or_default()
        .to_string();
    if version.is_empty() {
        ctx.show(&ran);
        return Err("could not read the codex version".into());
    }
    if !plain_version(&version) {
        return Err("unexpected codex version string".into());
    }
    // Read from the staged build itself: this is its candidate check too.
    check_release(ctx, &version)?;
    // Every activation has its own tree, a same-version repair included: a
    // running session still opens companions relative to its own binary.
    let package = stamped(&version);
    let dest = ctx.agent_dir(kind).join(&package);
    blocking(move || activation::rename_settled(&stage, &dest).map_err(|e| e.to_string())).await?;
    activate(ctx, kind, &package).await?;
    ctx.say(format!(
        "installed codex -> {}",
        ctx.root.join("bin").join("codex").display()
    ));
    print_version(ctx, kind, &version).await
}

/// The sha256 a `SHA256SUMS` file gives for exactly `name`.
fn sums_line(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (hash, rest) = line.split_at_checked(64)?;
        let file = rest
            .strip_prefix([' ', '\t'])?
            .trim_start_matches([' ', '\t']);
        (hex_of(hash, 64) && file == name).then(|| hash.to_string())
    })
}

async fn agy(ctx: &Ctx, scratch: &Scratch) -> Result<(), String> {
    let kind = AgentKind::Antigravity;
    let base = &ctx.sources.agy;
    ctx.say(format!(
        "installing the Antigravity CLI from {base} into {}",
        ctx.agent_dir(kind).display()
    ));
    let platform = ctx.platform.agy();
    let manifest = fetch_text(ctx, &format!("{base}/manifests/{platform}.json")).await?;
    let manifest: serde_json::Value = serde_json::from_str(&manifest)
        .map_err(|_| "could not parse the release manifest".to_string())?;
    let field = |name: &str| {
        manifest
            .get(name)
            .and_then(|v| v.as_str())
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    let (Some(version), Some(url), Some(sha)) = (field("version"), field("url"), field("sha512"))
    else {
        return Err("could not parse the release manifest".into());
    };
    if !plain_version(&version) {
        return Err("unexpected version string in the release manifest".into());
    }
    check_release(ctx, &version)?;
    if !hex_of(&sha, 128) {
        return Err("the release manifest's sha512 is not a sha512".into());
    }
    ctx.say(format!("fetching agy {version}"));
    let pkg = scratch.dir.join("agy.pkg");
    let actual = fetch_file(ctx, &url, &pkg, Hash::Sha512).await?;
    if !actual.eq_ignore_ascii_case(&sha) {
        return Err(format!("sha512 mismatch (expected {sha}, got {actual})"));
    }
    // The tarball's one member is the binary, named `antigravity`; a
    // manifest can also name the bare binary (Windows' does).
    let file = if url.contains(".tar.gz") {
        let unpacked = scratch.dir.join("agy");
        // Only that member, as the script's `tar -x … antigravity` took:
        // whatever else the tarball holds is neither made nor judged.
        unpack(ctx, &pkg, "tar.gz", &unpacked, Some("antigravity")).await?;
        let member = unpacked.join("antigravity");
        if !is_file(&member).await {
            return Err("the Antigravity package has no antigravity binary".into());
        }
        member
    } else {
        pkg
    };
    let package = single_binary_package(ctx, kind, &version).await?;
    let placed = place_binary(ctx, kind, &package, file).await?;
    if ctx.platform.os == Os::Darwin {
        // As the script did: a quarantine flag would stop the first run.
        let mut xattr = tokio::process::Command::from(chimaera_core::proc::command("xattr"));
        xattr
            .args(["-d", "com.apple.quarantine"])
            .arg(&placed)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        let _ = tokio::time::timeout(Duration::from_secs(10), xattr.status()).await;
    }
    check_candidate(ctx, kind, &placed).await?;
    // Google distributes chat as a separate runtime. Its companion harness
    // stays beside the server, and it is activated only once the whole
    // package is there.
    if ctx.platform.musl {
        ctx.say("Google's chat runtime requires glibc; terminal remains available");
    } else if ctx.platform.os == Os::Windows {
        // An agy this new chats through `agy acp` itself
        // (`launcher::agy_chat_choice`); the separate runtime's Windows
        // package is not one this install has been checked against.
        ctx.say(
            "chat runs through agy itself on Windows; the separate chat runtime is not installed",
        );
    } else {
        agy_chat(ctx, scratch, &package).await?;
    }
    activate(ctx, kind, &package).await?;
    ctx.say(format!(
        "installed agy -> {}",
        ctx.root.join("bin").join("agy").display()
    ));
    ctx.say("(the official installer would now run 'agy install' to edit your shell config; chimaera skips that on purpose)");
    print_version(ctx, kind, &version).await
}

/// The Antigravity chat runtime's zip for a version, OS (`darwin`, `linux`)
/// and architecture (`arm64`, `x86_64`).
fn agy_chat_zip(version: &str, os: &str, arch: &str) -> String {
    format!("agy-acp-server-{version}-{os}-{arch}.zip")
}

/// The standalone chat server an agy older than `agy acp` needs.
async fn agy_chat(ctx: &Ctx, scratch: &Scratch, package: &str) -> Result<(), String> {
    let (acp_os, os) = match ctx.platform.os {
        Os::Darwin => ("macos", "darwin"),
        _ => ("linux", "linux"),
    };
    let acp_arch = match ctx.platform.arch {
        Arch::Aarch64 => "arm64",
        Arch::X86_64 => "x86_64",
    };
    let acp_version = chimaera_agent::acp::TESTED_AGY_VERSION;
    let name = agy_chat_zip(acp_version, os, acp_arch);
    let url = format!("{}/{acp_os}/{name}", ctx.sources.agy_chat);
    let pinned = ctx
        .sources
        .agy_chat_sha256
        .get(&name)
        .filter(|sha| hex_of(sha, 64));
    ctx.say(format!(
        "fetching the Antigravity chat runtime {acp_version}"
    ));
    if pinned.is_none() {
        ctx.say(NO_CHECKSUM);
    }
    let zip = scratch.dir.join("chat.zip");
    let hash = if pinned.is_some() {
        Hash::Sha256
    } else {
        Hash::None
    };
    let actual = fetch_file(ctx, &url, &zip, hash).await?;
    if let Some(expected) = pinned {
        if !actual.eq_ignore_ascii_case(expected) {
            return Err(format!(
                "sha256 mismatch for {name} (expected {expected}, got {actual})"
            ));
        }
    }
    let chat = ctx
        .agent_dir(AgentKind::Antigravity)
        .join(package)
        .join("chat");
    let stage = chat.join(".staging");
    scratch.also(&stage);
    let (make, clear) = (chat.clone(), stage.clone());
    blocking(move || {
        std::fs::create_dir_all(&make).map_err(|e| format!("{}: {e}", make.display()))?;
        remove_tree(&clear)
    })
    .await?;
    unpack(ctx, &zip, "zip", &stage, None).await?;
    let parts = ["agy_acp_server.par", "localharness_external"];
    let release = stamped(acp_version);
    let (from, to) = (stage.clone(), chat.join(&release));
    blocking(move || {
        for part in parts {
            let path = from.join(part);
            if !path.is_file() {
                return Err(format!("the Antigravity chat package has no {part}"));
            }
            add_exec(&path)?;
        }
        activation::rename_settled(&from, &to).map_err(|e| e.to_string())
    })
    .await?;
    // A pointer moves only for an install still wanted, as in `activate`.
    ctx.stopped()?;
    let (root, automatic) = (ctx.root.clone(), ctx.expected.is_some());
    let target = format!("../agy/{package}/chat/{release}/agy_acp_server.par");
    blocking(move || {
        if automatic {
            activation::remember_previous(&root, "agy-acp", &target).map_err(|e| e.to_string())?;
        }
        activation::point(&root, "agy-acp", &target).map_err(|e| e.to_string())
    })
    .await
}

/// The release the official installer names, the whole package (a bundled
/// node, its modules and the launcher) as the package folder. Cursor
/// publishes no checksum. The installer's links into the user's home are
/// deliberately not made.
async fn cursor(ctx: &Ctx, scratch: &Scratch) -> Result<(), String> {
    let kind = AgentKind::Cursor;
    let installer = &ctx.sources.cursor_installer;
    ctx.say(format!(
        "reading the current Cursor CLI release from {installer}"
    ));
    let script = fetch_text(ctx, installer).await?;
    let version = cursor_release(&script).unwrap_or_default();
    if !plain_version(version) {
        return Err("unexpected Cursor CLI version in the installer".into());
    }
    if !dotted_version(version) {
        return Err("invalid Cursor CLI release version".into());
    }
    check_release(ctx, version)?;
    let package_path = ctx.platform.cursor();
    let url = format!("{}/{version}/{package_path}", ctx.sources.cursor_downloads);
    let dir = ctx.agent_dir(kind);
    // Unpacked beside the destination so activation is one rename, as codex.
    let (raw, stage) = (dir.join(".unpack"), dir.join(".staging"));
    scratch.also(&raw);
    scratch.also(&stage);
    ctx.say(format!(
        "fetching Cursor CLI {version} ({}/{})",
        ctx.platform.os_name(),
        ctx.platform.x64_name()
    ));
    ctx.say(NO_CHECKSUM);
    let windows = ctx.platform.os == Os::Windows;
    let (archive, format) = if windows {
        (scratch.dir.join("cursor.zip"), "zip")
    } else {
        (scratch.dir.join("cursor.tar.gz"), "tar.gz")
    };
    fetch_file(ctx, &url, &archive, Hash::None).await?;
    scratch.remove_extra().await;
    unpack(ctx, &archive, format, &raw, None).await?;
    let (from, to, release) = (raw.clone(), stage.clone(), version.to_string());
    blocking(move || cursor_layout(&from, &to, &release)).await?;
    // A same-version repair gets its own tree: a running session keeps
    // opening the package's node and native modules by path.
    let package = stamped(version);
    let dest = dir.join(&package);
    let moved = dest.clone();
    blocking(move || activation::rename_settled(&stage, &moved).map_err(|e| e.to_string())).await?;
    if ctx.expected.is_some() {
        let look = dest.clone();
        let entry = blocking(move || Ok(activation::package_entry(kind, &look)))
            .await?
            .ok_or("the Cursor CLI package has no cursor-agent entrypoint")?;
        check_candidate(ctx, kind, &dest.join(entry)).await?;
    }
    activate(ctx, kind, &package).await?;
    ctx.say(format!(
        "installed the Cursor CLI -> {}",
        ctx.root.join("bin").join("cursor").display()
    ));
    ctx.say("(the official installer would also link agent and cursor-agent into your home; chimaera skips that on purpose)");
    print_version(ctx, kind, version).await
}

/// The release the installer script downloads: what follows
/// `downloads.cursor.com/lab/` on the first line that names it.
fn cursor_release(script: &str) -> Option<&str> {
    const MARK: &str = "downloads.cursor.com/lab/";
    script.lines().find_map(|line| {
        let rest = &line[line.rfind(MARK)? + MARK.len()..];
        let version = &rest[..rest.find('/')?];
        (!version.contains('"')).then_some(version)
    })
}

/// Turn the unpacked archive in `raw` into the package tree at `stage`
/// (blocking); `activation::package_entry` names its entrypoint.
///
/// Unix, as `tar --strip-components=1` left it: the package's own tree, its
/// `cursor-agent` launcher (which finds its siblings through its real path)
/// reached through `bin/cursor`.
///
/// Windows has no link to make, and the package's launchers are written for
/// the folder the official installer leaves: `versions\<release>\` beneath
/// them. So the tree goes to `versions\<release>\` and the `cursor-agent*`
/// launchers are copied up beside `versions`, exactly as `install.ps1` does
/// under `%LOCALAPPDATA%\cursor-agent`, and the pointer names the launcher.
fn cursor_layout(raw: &Path, stage: &Path, release: &str) -> Result<(), String> {
    let io = |path: &Path, e: io::Error| format!("{}: {e}", path.display());
    let tree = if cfg!(windows) {
        stage.join("versions").join(release)
    } else {
        stage.to_path_buf()
    };
    std::fs::create_dir_all(&tree).map_err(|e| io(&tree, e))?;
    // Every top-level folder's contents, one level up.
    for top in std::fs::read_dir(raw).map_err(|e| io(raw, e))? {
        let top = top.map_err(|e| io(raw, e))?;
        if !top.file_type().map_err(|e| io(&top.path(), e))?.is_dir() {
            continue;
        }
        for child in std::fs::read_dir(top.path()).map_err(|e| io(&top.path(), e))? {
            let child = child.map_err(|e| io(&top.path(), e))?;
            let to = tree.join(child.file_name());
            activation::rename_settled(&child.path(), &to).map_err(|e| io(&to, e))?;
        }
    }
    if cfg!(windows) {
        for file in std::fs::read_dir(&tree).map_err(|e| io(&tree, e))? {
            let file = file.map_err(|e| io(&tree, e))?;
            let name = file.file_name();
            let Some(text) = name.to_str() else { continue };
            if !text.starts_with("cursor-agent") || !file.path().is_file() {
                continue;
            }
            std::fs::copy(file.path(), stage.join(&name)).map_err(|e| io(&file.path(), e))?;
        }
        if activation::package_entry(AgentKind::Cursor, stage).is_none() {
            return Err("the Cursor CLI package has no cursor-agent entrypoint".into());
        }
        Ok(())
    } else {
        if !chimaera_core::paths::is_executable(&stage.join("cursor-agent")) {
            return Err("the Cursor CLI package has no cursor-agent entrypoint".into());
        }
        let bin = stage.join("bin");
        std::fs::create_dir_all(&bin).map_err(|e| io(&bin, e))?;
        let link = bin.join("cursor");
        let _ = std::fs::remove_file(&link);
        #[cfg(unix)]
        std::os::unix::fs::symlink("../cursor-agent", &link).map_err(|e| io(&link, e))?;
        Ok(())
    }
}

async fn grok(ctx: &Ctx, scratch: &Scratch) -> Result<(), String> {
    let kind = AgentKind::Grok;
    let base = &ctx.sources.grok;
    let version = fetch_text(ctx, &format!("{base}/stable")).await?;
    let version = version.trim_end_matches('\n');
    if !plain_version(version) {
        return Err("unexpected Grok version".into());
    }
    if !dotted_version(version) {
        return Err("invalid Grok release version".into());
    }
    check_release(ctx, version)?;
    if ctx.platform.musl {
        return Err("Grok requires glibc on Linux".into());
    }
    ctx.say(format!("installing Grok Build {version} from {base}"));
    ctx.say(NO_CHECKSUM);
    let artifact = ctx.platform.grok(version);
    let url = format!("{base}/{artifact}");
    let file = scratch.dir.join(activation::exe_name("grok"));
    if artifact.ends_with(".gz") {
        let packed = scratch.dir.join("grok.gz");
        fetch_file(ctx, &url, &packed, Hash::None).await?;
        let (to, stop, cap) = (file.clone(), ctx.stop.clone(), ctx.artifact_max);
        blocking(move || gunzip(&packed, &to, &stop, cap)).await?;
    } else {
        fetch_file(ctx, &url, &file, Hash::None).await?;
    }
    let package = single_binary_package(ctx, kind, version).await?;
    let placed = place_binary(ctx, kind, &package, file).await?;
    check_candidate(ctx, kind, &placed).await?;
    activate(ctx, kind, &package).await?;
    print_version(ctx, kind, version).await
}

/// `gzip -dc`, bounded like a download (blocking).
fn gunzip(from: &Path, to: &Path, stop: &CancellationToken, cap: u64) -> Result<(), String> {
    let source = std::fs::File::open(from).map_err(|e| e.to_string())?;
    let mut decoder = flate2::read::MultiGzDecoder::new(io::BufReader::new(source));
    let mut out = io::BufWriter::new(std::fs::File::create(to).map_err(|e| e.to_string())?);
    let mut buf = vec![0u8; 256 << 10];
    let mut total: u64 = 0;
    loop {
        if stop.is_cancelled() {
            return Err(STOPPED.into());
        }
        let n = decoder
            .read(&mut buf)
            .map_err(|e| format!("the download is not a complete gzip file: {e}"))?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > cap {
            return Err(over_limit(cap));
        }
        out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
    }
    out.flush().map_err(|e| e.to_string())
}

// --- versions and package folders ---------------------------------------------

/// The scripts' charset gate: a version builds paths and messages. Stricter
/// than theirs at the ends: a letter or digit first and last, so `.` and
/// `..` never name a folder and no name ends in a dot (Windows drops it).
fn plain_version(version: &str) -> bool {
    let bytes = version.as_bytes();
    version.len() <= 96
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || *c == b'.' || *c == b'-')
}

/// The scripts' `[0-9]*.[0-9]*`: a digit first, and a dot before a digit.
fn dotted_version(version: &str) -> bool {
    let bytes = version.as_bytes();
    bytes.first().is_some_and(u8::is_ascii_digit)
        && bytes
            .windows(2)
            .skip(1)
            .any(|pair| pair[0] == b'.' && pair[1].is_ascii_digit())
}

fn hex_of(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|c| c.is_ascii_hexdigit())
}

/// `<version>-<unix seconds>-<random>`: a folder no earlier install made.
/// The scripts ended it with their own process id; every install here runs
/// in the one daemon process, so the last part is random instead.
fn stamped(version: &str) -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    format!("{version}-{secs}-{}", &chimaera_core::generate_token()[..6])
}

/// The folder a one-binary agent's install lands in. Unix: `<version>`, the
/// binary replaced by rename when it is already there, which leaves a
/// running one alone. Windows cannot replace a running program's file, so a
/// version folder is never written twice: an install of a version already on
/// disk gets a stamped folder of its own, and the old one goes when nothing
/// runs from it (`runtime_retention`).
async fn single_binary_package(
    ctx: &Ctx,
    kind: AgentKind,
    version: &str,
) -> Result<String, String> {
    if !cfg!(windows) {
        return Ok(version.to_string());
    }
    let dir = ctx.agent_dir(kind).join(version);
    let taken = blocking(move || Ok(std::fs::symlink_metadata(&dir).is_ok())).await?;
    Ok(if taken {
        stamped(version)
    } else {
        version.to_string()
    })
}

/// `chmod +x`, then `mv -f` into `<agent>/<package>/bin/<agent>`.
async fn place_binary(
    ctx: &Ctx,
    kind: AgentKind,
    package: &str,
    file: PathBuf,
) -> Result<PathBuf, String> {
    ctx.stopped()?;
    let dest = ctx.agent_dir(kind).join(package).join("bin");
    let to = dest.join(activation::exe_name(kind.as_str()));
    let (placed, stop) = (to.clone(), ctx.stop.clone());
    blocking(move || {
        add_exec(&file)?;
        std::fs::create_dir_all(&dest).map_err(|e| format!("{}: {e}", dest.display()))?;
        move_file(&file, &to, &stop)
    })
    .await?;
    Ok(placed)
}

/// Point `bin/<agent>` at `package`'s entrypoint.
async fn activate(ctx: &Ctx, kind: AgentKind, package: &str) -> Result<(), String> {
    ctx.stopped()?;
    let (root, dir, package, automatic) = (
        ctx.root.clone(),
        ctx.agent_dir(kind).join(package),
        package.to_string(),
        ctx.expected.is_some(),
    );
    blocking(move || {
        let entry = activation::package_entry(kind, &dir)
            .ok_or_else(|| format!("the {} package has no entrypoint", kind.product_name()))?;
        let target = activation::target(kind, &package, &entry);
        let name = kind.as_str();
        if automatic {
            activation::remember_previous(&root, name, &target)
                .map_err(|e| format!("{}: {e}", root.join("bin").display()))?;
        }
        activation::point(&root, name, &target)
            .map_err(|e| format!("{}: {e}", root.join("bin").display()))
    })
    .await
}

/// The error of an automatic update whose release moved after its check.
pub(crate) const RELEASE_CHANGED: &str = "release changed since the update check";

/// An automatic update installs the release its check saw, or nothing: a
/// vendor release that moved meanwhile is not silently activated in its
/// place. Called where each install reads the version it is about to fetch
/// (Codex: from the staged build itself).
fn check_release(ctx: &Ctx, version: &str) -> Result<(), String> {
    match &ctx.expected {
        Some(expected) if expected != version => Err(format!(
            "{RELEASE_CHANGED} (expected {expected}, the vendor now offers {version}); nothing was changed"
        )),
        _ => Ok(()),
    }
}

/// The version a build reports: the first numeric word of the first line of
/// its `--version`, as the catalog reads it (`agent_updates::bare_version`).
fn reported_version(stdout: &str) -> Option<&str> {
    stdout
        .lines()
        .find(|line| !line.trim().is_empty())
        .and_then(crate::agent_updates::bare_version)
}

/// An automatic update's staged build must report the expected version
/// before anything points at it. Its `--version` runs with the managed
/// agent's updater pins (agy, Cursor), as every managed run does, and within
/// the same bound as [`print_version`]; a build that does not answer in
/// time is not one this update can vouch for.
async fn check_candidate(ctx: &Ctx, kind: AgentKind, exe: &Path) -> Result<(), String> {
    let Some(expected) = &ctx.expected else {
        return Ok(());
    };
    let env: Vec<(String, String)> = super::managed_agent_env(kind, true).into_iter().collect();
    let ran = run_program(ctx, exe, &["--version"], &env).await?;
    let reported = reported_version(&ran.stdout).filter(|_| ran.success);
    if reported == Some(expected.as_str()) {
        return Ok(());
    }
    ctx.show(&ran);
    Err(format!(
        "the downloaded {} did not report the expected version {expected} ({}); nothing was activated",
        kind.product_name(),
        reported.map_or_else(|| "no version".to_string(), |v| format!("it reported {v}")),
    ))
}

/// The scripts' last line: the installed version, through the pointer. A
/// build that cannot say its version fails the install, as `set -e` did.
///
/// One that has not said it within [`VERSION_TIMEOUT`] does not: by then
/// the package is on disk, checked and activated, and the catalog reads the
/// version from its folder when `--version` is slow
/// (`activation::package_version`). On Windows a first start of agy (a
/// 280 MB Go program) was measured at 50 s to almost 6 minutes while the
/// machine's CPUs were saturated, against half a second idle; failing the
/// install there left a working agy reported as broken, and its retry
/// failed the same way.
async fn print_version(ctx: &Ctx, kind: AgentKind, version: &str) -> Result<(), String> {
    let bin = ctx.root.join("bin");
    let name = kind.as_str();
    let exe = blocking(move || Ok(activation::resolve(&bin, name)))
        .await?
        .ok_or_else(|| format!("{} was installed but is not runnable", kind.product_name()))?;
    // A managed agy never updates itself (`AGY_NO_SELF_UPDATE`).
    let env: Vec<(String, String)> = super::managed_agent_env(kind, true).into_iter().collect();
    let ran = match run_program_bounded(ctx, &exe, &["--version"], &env).await? {
        Ended::Ran(ran) => ran,
        Ended::TimedOut => {
            ctx.say(format!(
                "`{} --version` did not answer within {} seconds; {} {version} is installed. \
                 A first start can take this long while the computer is busy.",
                kind.path_bin(),
                VERSION_TIMEOUT.as_secs(),
                kind.product_name(),
            ));
            return Ok(());
        }
    };
    ctx.show(&ran);
    if ran.success {
        Ok(())
    } else {
        Err(format!(
            "`{} --version` failed{}",
            kind.path_bin(),
            ran.code.map(|c| format!(" (exit {c})")).unwrap_or_default()
        ))
    }
}

// --- files ----------------------------------------------------------------------

/// A blocking step, off the reactor.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| format!("an install step did not finish: {e}"))?
}

async fn is_file(path: &Path) -> bool {
    tokio::fs::metadata(path).await.is_ok_and(|m| m.is_file())
}

/// `rm -rf`, with "already gone" a success (blocking).
fn remove_tree(path: &Path) -> Result<(), String> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// `chmod +x` on one file: an execute bit wherever a read bit is, which is
/// what `chmod +x` gives under any umask that masks the two alike. Nothing
/// to do on Windows, where the extension decides.
fn add_exec(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let io = |e: io::Error| format!("{}: {e}", path.display());
        let mode = std::fs::metadata(path).map_err(io)?.permissions().mode();
        let with = mode | ((mode & 0o444) >> 2);
        if with != mode {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(with)).map_err(io)?;
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// `chmod -R +x` (blocking; a stop ends it between folders). A missing
/// folder is the caller's next error.
fn add_exec_tree(dir: &Path, stop: &CancellationToken) -> Result<(), String> {
    let mut pending = vec![dir.to_path_buf()];
    let mut seen = 0usize;
    while let Some(dir) = pending.pop() {
        if stop.is_cancelled() {
            return Err(STOPPED.into());
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > toolchain::ENTRIES_MAX {
                return Ok(());
            }
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => pending.push(entry.path()),
                Ok(kind) if kind.is_file() => add_exec(&entry.path())?,
                _ => {}
            }
        }
    }
    Ok(())
}

/// `mv -f`: a rename; across filesystems, a copy beside the destination and
/// a rename, so the destination is never half-written (blocking). The copy
/// is the one slow part (a 380 MiB program from a node-local temp folder to
/// a network home), so a stop ends it and removes what it wrote.
fn move_file(from: &Path, to: &Path, stop: &CancellationToken) -> Result<(), String> {
    let io = |path: &Path, e: io::Error| format!("{}: {e}", path.display());
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
            let mut name = std::ffi::OsString::from(".");
            name.push(to.file_name().unwrap_or_default());
            name.push(".new");
            let beside = to.with_file_name(name);
            match copy_file(from, &beside, stop) {
                Ok(true) => {}
                Ok(false) => {
                    let _ = std::fs::remove_file(&beside);
                    return Err(STOPPED.into());
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&beside);
                    return Err(io(&beside, e));
                }
            }
            std::fs::rename(&beside, to).map_err(|e| {
                let _ = std::fs::remove_file(&beside);
                io(to, e)
            })?;
            let _ = std::fs::remove_file(from);
            Ok(())
        }
        Err(e) => Err(io(to, e)),
    }
}

/// `cp -p`'s bytes and mode, in 1 MiB slices with a look at `stop` between
/// them (blocking). `Ok(false)`: stopped, `to` is partial and the caller's
/// to remove.
pub(super) fn copy_file(from: &Path, to: &Path, stop: &CancellationToken) -> io::Result<bool> {
    let mut source = std::fs::File::open(from)?;
    let mut copy = std::fs::File::create(to)?;
    let mut buf = vec![0u8; 1 << 20];
    loop {
        if stop.is_cancelled() {
            return Ok(false);
        }
        let n = source.read(&mut buf)?;
        if n == 0 {
            break;
        }
        copy.write_all(&buf[..n])?;
    }
    copy.set_permissions(source.metadata()?.permissions())?;
    Ok(true)
}

/// Unpack `archive` into `dest` (which must not exist) with the plugin
/// tools' unpacker, by its rules for an agent's package
/// (`toolchain::unpack_package`); `only` takes that one member.
async fn unpack(
    ctx: &Ctx,
    archive: &Path,
    format: &'static str,
    dest: &Path,
    only: Option<&'static str>,
) -> Result<(), String> {
    ctx.stopped()?;
    let (archive, dest, stop) = (archive.to_path_buf(), dest.to_path_buf(), ctx.stop.clone());
    blocking(move || {
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        toolchain::unpack_package(
            &archive,
            format,
            &dest,
            toolchain::UNPACKED_MAX,
            toolchain::ENTRIES_MAX,
            only.map(Path::new),
            Arc::new(move || stop.is_cancelled()),
        )
        .map(|_| ())
        .map_err(|e| {
            if stop_error(&e) {
                STOPPED.to_string()
            } else {
                format!("the download could not be unpacked: {e}")
            }
        })
    })
    .await
}

fn stop_error(message: &str) -> bool {
    message == toolchain::UNPACK_STOPPED
}

/// How old a scratch folder under the temp folder is before a later install
/// of the same agent removes it. An install ends within the operation's 15
/// minutes and removes its own, so one this old is what a killed daemon left
/// (up to a whole download).
const STALE_SCRATCH: Duration = Duration::from_secs(3600);
/// The most names one sweep reads in the temp folder.
const SCRATCH_LOOK_MAX: usize = 20_000;

/// Remove the scratch folders killed installs of `kind` left beside
/// `fresh`, this install's own (blocking, best effort): the same name
/// pattern, a real folder, this user's (as `fresh` is), last changed
/// [`STALE_SCRATCH`] ago or longer. Another daemon's running install is
/// younger than that.
pub(super) fn sweep_scratch(fresh: &Path, kind: AgentKind, now: std::time::SystemTime) {
    let Some(parent) = fresh.parent() else {
        return;
    };
    #[cfg(unix)]
    let Ok(owner) =
        std::fs::symlink_metadata(fresh).map(|m| std::os::unix::fs::MetadataExt::uid(&m))
    else {
        return;
    };
    let prefix = format!("chimaera-{}.", kind.as_str());
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten().take(SCRATCH_LOOK_MAX) {
        let name = entry.file_name();
        let ours = name
            .to_str()
            .and_then(|name| name.strip_prefix(&prefix))
            .is_some_and(|token| {
                token.len() == 6 && token.bytes().all(|b| b.is_ascii_alphanumeric())
            });
        if !ours || entry.path() == fresh {
            continue;
        }
        // `DirEntry::metadata` does not follow a link.
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        #[cfg(unix)]
        if std::os::unix::fs::MetadataExt::uid(&meta) != owner {
            continue;
        }
        let stale = meta
            .modified()
            .ok()
            .and_then(|changed| now.duration_since(changed).ok())
            .is_some_and(|age| age >= STALE_SCRATCH);
        if meta.is_dir() && stale {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Where one install keeps its downloads, and what else it staged.
struct Scratch {
    dir: PathBuf,
    extra: Mutex<Vec<PathBuf>>,
}

impl Scratch {
    /// A fresh private folder. Unix: under the temp folder (often node-local,
    /// and outside a home quota), as `mktemp -d` made it; a killed daemon's
    /// install leaves its own there, which the next install of that agent
    /// sweeps ([`sweep_scratch`]). Windows: under the managed root,
    /// `.downloads\<agent>`: nothing scrubs `%TEMP%` there, and under the
    /// install lock a leftover from a killed run is this agent's own to
    /// remove.
    async fn make(ctx: &Ctx, kind: AgentKind) -> Result<Scratch, String> {
        let fresh = format!(
            "chimaera-{}.{}",
            kind.as_str(),
            &chimaera_core::generate_token()[..6]
        );
        let (dir, clear) = match &ctx.scratch {
            Some(parent) => (parent.join(fresh), false),
            None if cfg!(windows) => (ctx.root.join(".downloads").join(kind.as_str()), true),
            // temp-ok: production installer scratch, swept by the next install
            None => (std::env::temp_dir().join(fresh), false),
        };
        let make = dir.clone();
        blocking(move || {
            if clear {
                remove_tree(&make)?;
            }
            if let Some(parent) = make.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            #[cfg_attr(not(unix), allow(unused_mut))]
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
            builder
                .create(&make)
                .map_err(|e| format!("{}: {e}", make.display()))?;
            if !clear {
                sweep_scratch(&make, kind, std::time::SystemTime::now());
            }
            Ok(())
        })
        .await?;
        Ok(Scratch {
            dir,
            extra: Mutex::new(Vec::new()),
        })
    }

    /// A staging folder this install owns: removed when it ends.
    fn also(&self, path: &Path) {
        crate::lock(&self.extra).push(path.to_path_buf());
    }

    /// Clear the staging folders now (what an earlier, killed run left).
    async fn remove_extra(&self) {
        let extra = crate::lock(&self.extra).clone();
        let _ = blocking(move || {
            for path in extra {
                let _ = remove_tree(&path);
            }
            Ok(())
        })
        .await;
    }

    async fn remove(&self) {
        self.remove_extra().await;
        let dir = self.dir.clone();
        let _ = blocking(move || remove_tree(&dir)).await;
    }
}

// --- downloads ------------------------------------------------------------------

#[derive(Clone, Copy)]
enum Hash {
    None,
    Sha256,
    Sha512,
}

enum Hasher {
    None,
    Sha256(Sha256),
    Sha512(Sha512),
}

impl Hasher {
    fn update(&mut self, bytes: &[u8]) {
        match self {
            Hasher::None => {}
            Hasher::Sha256(h) => h.update(bytes),
            Hasher::Sha512(h) => h.update(bytes),
        }
    }
    fn hex(self) -> String {
        let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect();
        match self {
            Hasher::None => String::new(),
            Hasher::Sha256(h) => hex(&h.finalize()),
            Hasher::Sha512(h) => hex(&h.finalize()),
        }
    }
}

fn over_limit(cap: u64) -> String {
    format!("the download is larger than the {} MiB limit", cap >> 20)
}

/// `url`, if it is one an install may fetch: https, or http for a fixture
/// server, and nothing a command line could read as anything else.
fn checked_url<'a>(ctx: &Ctx, url: &'a str) -> Result<&'a str, String> {
    let scheme =
        url.starts_with("https://") || (ctx.sources.insecure && url.starts_with("http://"));
    if !scheme || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("a download address that is not an https address".into());
    }
    Ok(url)
}

/// The `curl` of every install fetch: the daemon's one command line
/// (`agent_updates::curl_command`; Windows 10 and later ship `curl.exe`),
/// held to https for the address and its redirects unless a fixture server
/// is the source, with this module's wall clock and the caller's size cap.
fn curl(ctx: &Ctx, url: &str, cap: u64) -> Result<tokio::process::Command, String> {
    use crate::agent_updates::Schemes;
    let url = checked_url(ctx, url)?;
    let schemes = if ctx.sources.insecure {
        Schemes::Any
    } else {
        Schemes::HttpsOnly
    };
    Ok(crate::agent_updates::curl_command(
        url,
        &[],
        cap,
        DOWNLOAD_TIMEOUT_S,
        schemes,
    ))
}

/// How many slices of a download wait for the writer at most (each up to
/// the read buffer's 256 KiB): what a slow disk lets pile up in memory.
const WRITER_QUEUE: usize = 4;

/// Where a download's bytes go. An enum, not an async closure: a closure
/// taking `&[u8]` makes every future above it one rustc cannot show is
/// `Send`, and the install runs on the daemon's shared workers.
enum Sink<'a> {
    /// A small text answer, into memory.
    Text(&'a mut Vec<u8>),
    /// An artifact: to the blocking writer that hashes and writes it
    /// ([`fetch_file`]), so neither happens on the reactor.
    File(&'a tokio::sync::mpsc::Sender<Vec<u8>>),
}

impl Sink<'_> {
    async fn take(&mut self, chunk: &[u8]) -> Result<(), String> {
        match self {
            Sink::Text(body) => {
                body.extend_from_slice(chunk);
                Ok(())
            }
            // The writer only goes away early over an error of its own,
            // which `fetch_file` reports in place of this one.
            Sink::File(writer) => writer
                .send(chunk.to_vec())
                .await
                .map_err(|_| "the download could not be written".to_string()),
        }
    }
}

/// Stream `url` into `sink` (at most `cap` bytes), then make sure curl
/// itself ended well: a transfer cut short is curl's error, not a short file.
async fn fetch(ctx: &Ctx, url: &str, cap: u64, mut sink: Sink<'_>) -> Result<(), String> {
    ctx.stopped()?;
    let mut child = curl(ctx, url, cap)?
        .spawn()
        .map_err(|e| format!("curl did not start: {e}"))?;
    let mut out = child.stdout.take().ok_or("curl has no stdout")?;
    let mut buf = vec![0u8; 256 << 10];
    let mut total: u64 = 0;
    loop {
        // Returning drops `child`, which kills curl.
        let n = tokio::select! {
            _ = ctx.stop.cancelled() => return Err(STOPPED.into()),
            n = out.read(&mut buf) => n.map_err(|e| format!("reading the download: {e}"))?,
        };
        if n == 0 {
            break;
        }
        total += n as u64;
        // Older curls don't enforce --max-filesize for a chunked body.
        if total > cap {
            return Err(over_limit(cap));
        }
        sink.take(&buf[..n]).await?;
    }
    let output = child
        .wait_with_output()
        .await
        .map_err(|e| format!("waiting for curl: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "the download of {url} failed: {}",
            stderr.lines().last().unwrap_or("curl failed").trim()
        ));
    }
    Ok(())
}

/// A small text resource (a version, a manifest).
async fn fetch_text(ctx: &Ctx, url: &str) -> Result<String, String> {
    let mut body = Vec::new();
    fetch(ctx, url, TEXT_MAX, Sink::Text(&mut body)).await?;
    String::from_utf8(body).map_err(|_| format!("{url} did not answer text"))
}

/// An artifact, streamed to `dest` and hashed on the way; its digest in
/// lower-case hex (empty for [`Hash::None`]).
async fn fetch_file(ctx: &Ctx, url: &str, dest: &Path, hash: Hash) -> Result<String, String> {
    let mut hasher = match hash {
        Hash::None => Hasher::None,
        Hash::Sha256 => Hasher::Sha256(Sha256::new()),
        Hash::Sha512 => Hasher::Sha512(Sha512::new()),
    };
    let (slices, mut waiting) = tokio::sync::mpsc::channel::<Vec<u8>>(WRITER_QUEUE);
    let path = dest.to_path_buf();
    // Hashing 256 KiB is about a millisecond and a write can stall on a
    // network home: both belong on the blocking pool, as one task for the
    // whole file rather than a hop per slice.
    let writer = tokio::task::spawn_blocking(move || -> Result<String, String> {
        let io = |e: io::Error| format!("{}: {e}", path.display());
        let mut file = std::fs::File::create(&path).map_err(io)?;
        while let Some(slice) = waiting.blocking_recv() {
            hasher.update(&slice);
            file.write_all(&slice).map_err(io)?;
        }
        Ok(hasher.hex())
    });
    let fetched = fetch(ctx, url, ctx.artifact_max, Sink::File(&slices)).await;
    // Closing the queue ends the writer; waiting for it means nothing is
    // still writing `dest` when this returns, stopped or not.
    drop(slices);
    let written = writer
        .await
        .map_err(|e| format!("an install step did not finish: {e}"))?;
    match (fetched, written) {
        (_, Err(disk)) => Err(disk),
        (Err(download), _) => Err(download),
        (Ok(()), Ok(digest)) => Ok(digest),
    }
}

// --- running the installed program ------------------------------------------------

/// How a program the install ran ended.
struct Ran {
    success: bool,
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Ctx {
    /// A program's output, as lines of the install's own.
    fn show(&self, ran: &Ran) {
        for text in [&ran.stdout, &ran.stderr] {
            for line in text.lines().filter(|l| !l.trim().is_empty()) {
                (self.out)(line);
            }
        }
    }
}

/// Run `program` to its end, inside its own kill tree (a process group; a
/// Job Object on Windows), for at most [`VERSION_TIMEOUT`]; a stop or the
/// timeout ends the whole tree.
async fn run_program(
    ctx: &Ctx,
    program: &Path,
    args: &[&str],
    env: &[(String, String)],
) -> Result<Ran, String> {
    match run_program_bounded(ctx, program, args, env).await? {
        Ended::Ran(ran) => Ok(ran),
        Ended::TimedOut => Err(format!(
            "{} did not finish within {} seconds",
            program.display(),
            VERSION_TIMEOUT.as_secs()
        )),
    }
}

/// How a bounded program run ended, when it was not stopped.
enum Ended {
    Ran(Ran),
    TimedOut,
}

/// [`run_program`], a timeout told apart from a failure. Every run is a
/// `--version`, so each gets the version probe's one Go scheduler thread
/// (`launcher::VERSION_PROBE_ENV`).
async fn run_program_bounded(
    ctx: &Ctx,
    program: &Path,
    args: &[&str],
    env: &[(String, String)],
) -> Result<Ended, String> {
    ctx.stopped()?;
    let shown = program.display().to_string();
    let mut cmd = tokio::process::Command::from(chimaera_core::proc::command(program));
    let (go_name, go_value) = crate::launcher::VERSION_PROBE_ENV;
    cmd.args(args)
        .env(go_name, go_value)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .current_dir(&ctx.root)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let (mut child, tree) = chimaera_core::proc::spawn_tree_with(
        &mut cmd,
        chimaera_core::proc::TreePolicy::default(),
        tokio::process::Command::as_std_mut,
        tokio::process::Command::spawn,
        tokio::process::Child::id,
    )
    .map_err(|e| format!("could not run {shown}: {e}"))?;
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let work = async { tokio::join!(read_capped(stdout), read_capped(stderr), child.wait()) };
    let ended = tokio::select! {
        ended = work => Some(ended),
        _ = ctx.stop.cancelled() => None,
        _ = tokio::time::sleep(VERSION_TIMEOUT) => None,
    };
    let Some((stdout, stderr, status)) = ended else {
        tree.kill();
        let _ = child.wait().await;
        return if ctx.stop.is_cancelled() {
            Err(STOPPED.into())
        } else {
            Ok(Ended::TimedOut)
        };
    };
    let status = status.map_err(|e| format!("{shown}: {e}"))?;
    Ok(Ended::Ran(Ran {
        success: status.success(),
        code: status.code(),
        stdout,
        stderr,
    }))
}

/// A pipe's text, the first [`PROGRAM_OUTPUT_MAX`] bytes kept and the rest
/// read and dropped, so the program never blocks on a full pipe.
async fn read_capped(pipe: Option<impl tokio::io::AsyncRead + Unpin>) -> String {
    let Some(mut pipe) = pipe else {
        return String::new();
    };
    let mut kept = Vec::new();
    let mut buf = [0u8; 4096];
    while let Ok(n) = pipe.read(&mut buf).await {
        if n == 0 {
            break;
        }
        let room = PROGRAM_OUTPUT_MAX.saturating_sub(kept.len());
        kept.extend_from_slice(&buf[..n.min(room)]);
    }
    crate::operation::strip_controls(&String::from_utf8_lossy(&kept))
}

#[cfg(test)]
#[path = "install_tests.rs"]
mod tests;
