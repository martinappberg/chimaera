//! Managed agent runtimes + theming shims (docs/design/README.md "Managed agent
//! runtimes" / "Agent theming + shell shims").
//!
//! Chimaera installs and updates the agent CLIs itself — credentials stay
//! entirely the user's (every CLI keeps auth in the user's HOME, and managed
//! binaries run as the user with their HOME + login-shell env). The install
//! is the daemon's own code ([`install`]: official artifact sources only,
//! checksums verified where the source publishes them, never elevated), the
//! same on macOS, Linux and Windows, run as a bounded job whose lines the
//! setup dialog shows (`agent_setup.rs`): no silent execution. Until
//! 2026-12 it was a `/bin/bash` script per agent in a terminal session; the
//! notes below still say "the script" where they record what that script
//! was checked against.
//!
//! Layout: `~/.chimaera/agents/<agent>/<package>/bin/<agent>` with one
//! pointer per agent in `~/.chimaera/agents/bin/`, moved in one rename
//! ([`activation`]: a relative symlink on Unix, a small pointer file on
//! Windows, which needs a privilege to make a symlink). Running sessions keep
//! their binary across updates; new spawns resolve the new pointer. A package
//! dir is not always just that one binary: codex ships a package whose
//! entrypoint needs its siblings, so the whole tree lands around its `bin/`
//! — and it is the TREE, not just the exec'd inode, that a running session
//! still needs (it spawns its code-mode host and bundled rg/zsh by path).
//! Cleanup keeps the activated package and defers while sessions hold shared
//! usage locks; older workspace daemons also prevent reclamation until closed.
//! Windows cannot replace or remove a running program's file, so an install
//! there never writes into a package folder twice, and a folder goes only
//! once it can be renamed.
//!
//! Windows artifacts, read from each vendor's own `install.ps1` on
//! 2026-12-05 (the scripts as text; no build was fetched): claude
//! `win32-<x64|arm64>/claude.exe` under the same base and manifest; codex
//! `codex-package-<arch>-pc-windows-msvc.tar.gz` in the same release and
//! SUMS file; agy the `windows_<amd64|arm64>` manifest, whose url is the
//! bare `agy.exe`; cursor `windows/<x64|arm64>/agent-cli-package.zip`,
//! laid out as its installer leaves it (`versions\<release>\` with the
//! `cursor-agent` launchers above; the real 2026.12.04-3564be9 zip, fetched
//! 2026-12-06, holds `cursor-agent.cmd` and `.ps1` around a bundled
//! `node.exe` + `index.js` and no `.exe`, so a spawn runs that node
//! directly: `chimaera_agent::cursor_launcher`); grok
//! `grok-<version>-windows-<arch>.exe`. Not installed on Windows: agy's
//! separate chat runtime (an agy this new chats through `agy acp`) and
//! grok's optional hook helpers and bundled Git.
//!
//! Artifact sources, each verified against the real endpoint on 2026-07-06:
//! - claude: `https://downloads.claude.ai/claude-code-releases` — the exact
//!   base URL the official `https://claude.ai/install.sh` uses (`latest` →
//!   version, `manifest.json` → per-platform sha256, `$version/$platform/
//!   claude` → self-contained binary). The installer script itself cannot
//!   target a custom prefix (it ends in `claude install`, which owns
//!   `~/.local`), so the curated script replicates its download + checksum
//!   steps and installs under the chimaera prefix instead.
//! - codex: GitHub release artifacts of `openai/codex` — the
//!   `codex-package-<triple>.tar.gz` variant, because the release publishes
//!   `codex-package_SHA256SUMS` covering it (the bare `codex-<triple>.tar.gz`
//!   has no published checksum). Verified against the live release at
//!   rust-v0.142.5 (2026-07-07): the package tarball's sha256 matches its
//!   SUMS line and its `bin/codex` is byte-identical to the bare tarball's
//!   binary. Re-verified at 0.152.0 (2026-09-01), where the tarball is a
//!   self-describing package — `codex-package.json` names `bin/codex` the
//!   entrypoint alongside a `codex-path/` (rg) and a `codex-resources/`
//!   (zsh, and bwrap on linux) — and `bin/` gained a second binary,
//!   `codex-code-mode-host`, which codex spawns from beside its own
//!   executable. The install extracts the package whole (~270 MB
//!   unpacked): with only the entrypoint on disk, code mode fails closed
//!   at runtime ("host executable was not found").
//! - agy: the manifest endpoint pinned inside the official
//!   `https://antigravity.google/cli/install.sh` (version/url/sha512;
//!   the tarball's one member is named `antigravity`). The official
//!   installer's final `agy install` step ("Configure environment paths and
//!   shell settings") is deliberately NOT run: user dotfiles stay the
//!   user's. The installer's own `--dir` flag can't help here because the
//!   script still hands off to `agy install` afterwards.
//! - cursor: the package URL pinned inside the official
//!   `https://cursor.com/install` (`downloads.cursor.com/lab/<version>/
//!   <os>/<arch>/agent-cli-package.tar.gz`, read 2026-10-14 at
//!   2026.10.14-941492e). Cursor publishes no checksum, so the package is
//!   trusted exactly as far as the official installer trusts it: HTTPS from
//!   Cursor's own host. The tarball is a ~600 MB tree (a bundled node, its
//!   `index.js` chunks and native modules) whose `cursor-agent` script finds
//!   its siblings through `realpath "$0"`; the whole tree lands as the
//!   version dir and `bin/cursor` links its entrypoint. The installer's
//!   `~/.local/bin/{agent,cursor-agent}` links are deliberately not made,
//!   and Cursor's own updater is kept from making them
//!   ([`CURSOR_NO_SELF_UPDATE`]).
//! - gemini: no curated install — gemini-cli genuinely needs a node
//!   runtime (DESIGN: phase 2), and the catalog retired it for Antigravity.
//!
//! Shims: `~/.chimaera/shims/{claude,codex,gemini,agy}` — tiny sh wrappers
//! prepended to a chimaera session's PATH via spawn env only (on Windows a
//! small `.exe` and its `.shim` config per agent, [`windows_shims`]). Agent spawns
//! are guaranteed to resolve them (the login-shell wrap re-prepends the dir
//! via `$CHIMAERA_SHIMS` after profile init), and so are zsh and bash
//! terminals: shell integration moves the dir back to the front after the
//! startup files (`chimaera_core::shellint`), where rc-file PATH prepends
//! used to demote it (measured on this machine — a typed `claude` resolved
//! ~/.local/bin, bypassing the shim). A fish terminal, or one without shell
//! integration, is still best-effort. Each shim resolves the real binary
//! (the user's own install first, managed fallback) and injects the
//! scheme-matched theme, gated on
//! `CHIMAERA_SESSION` so a copied script can never theme a terminal outside
//! chimaera. Theme levers per CLI, verified against the real binaries on
//! this machine (2026-07-06):
//! - claude 2.1.202: `"theme"` in a `--settings` file (differential PTY
//!   boot: light renders 38;5;241 secondary text, dark 38;5;246 — the flag
//!   file wins over the user's settings.json layer). Injection is skipped
//!   when the user's own `~/.claude/settings.json` sets a theme (respect an
//!   explicit user choice; only fill the gap).
//! - codex 0.142.5: `-c tui.theme=<kebab-name>` (the config schema at tag
//!   rust-v0.142.5 documents `tui.theme` as "overrides automatic light/dark
//!   theme detection"). The injected names are the ones codex itself picks
//!   per scheme (light → catppuccin-latte, dark → catppuccin-mocha), pinned
//!   so a mis-answered OSC-11 background query cannot flip them. Skipped
//!   when `${CODEX_HOME:-~/.codex}/config.toml` sets a theme.
//! - gemini 0.49.0: no theme CLI flag (`--help`) and no theme env var (the
//!   bundle resolves `ui.theme` from its own settings files only). Its
//!   settings.json is the user's — never edited — so gemini spawns
//!   un-themed; its ANSI-16 UI follows the pane palette.
//! - agy 1.0.16: no theme flag (`--help`) or env var (only internal
//!   protobuf editor-theme types). Un-themed, same reasoning.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;
use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

use crate::agents::AgentKind;
use crate::launcher::managed_fallback;
use crate::AppState;

pub(crate) mod activation;
pub(crate) mod install;
pub(crate) mod windows_shims;

/// The managed bin dir: one pointer per installed agent (`activation`), moved
/// in one step on install/update. This is also detection's fallback when the login
/// shell misses.
pub(crate) fn managed_bin_dir(managed_root: &Path) -> PathBuf {
    managed_root.join("bin")
}

/// Prefer the shared install; retain access to an older workspace-only copy
/// until the user installs/updates the shared one. Never move a running package.
pub(crate) fn managed_bin_for(state: &AppState, bin: &str) -> PathBuf {
    managed_bin_in(
        &state.managed_root,
        state.legacy_managed_root.as_deref(),
        bin,
    )
}

/// [`managed_bin_for`] from the two roots themselves, for a caller off the
/// reactor that holds no `AppState`. Blocking: reads the activation.
pub(crate) fn managed_bin_in(
    managed_root: &Path,
    legacy_managed_root: Option<&Path>,
    bin: &str,
) -> PathBuf {
    let shared = managed_bin_dir(managed_root);
    if managed_fallback(bin, &shared).is_none() {
        if let Some(legacy) = legacy_managed_root {
            let legacy = managed_bin_dir(legacy);
            if managed_fallback(bin, &legacy).is_some() {
                return legacy;
            }
        }
    }
    shared
}

pub(crate) fn owns_binary(state: &AppState, path: &Path) -> bool {
    is_managed(path, &state.managed_root)
        || state
            .legacy_managed_root
            .as_ref()
            .is_some_and(|root| is_managed(path, root))
}

/// Whether a resolved binary lives under the managed prefix (the
/// `"managed": true` flag on GET /api/v1/agents rows).
pub(crate) fn is_managed(path: &Path, managed_root: &Path) -> bool {
    path.starts_with(managed_root)
}

/// agy's built-in updater (1.3.4+, a background process spawned by a print
/// or interactive run) overwrites the very path agy was started from with a
/// regular file. For a managed agy that is `bin/agy`, the activation
/// symlink (seen 2026-11-03: a 1.5.0 file where the 1.3.4 link was), so the
/// version layout, retention and per-version leases stop describing what
/// runs. Chimaera updates its own installs; this switch (live: logged
/// "Auto-update disabled via environment variable"; `1` is ignored, only
/// `true` counts) leaves the update to it.
pub(crate) const AGY_NO_SELF_UPDATE: (&str, &str) = ("AGY_CLI_DISABLE_AUTO_UPDATE", "true");

/// [`AGY_NO_SELF_UPDATE`] as an owned environment pair.
pub(crate) fn agy_no_self_update() -> (String, String) {
    let (name, value) = AGY_NO_SELF_UPDATE;
    (name.to_string(), value.to_string())
}

/// Cursor's updater never updates the copy it runs from: it installs the
/// vendor's own layout (read from the 2026.12.04-3564be9 bundles for Windows,
/// Linux and macOS, and run against a managed copy on Windows, 2026-12-06).
/// On macOS and Linux that is `~/.local/share/cursor-agent/versions/<release>`,
/// links `~/.local/bin/{agent,cursor-agent}` and a `~/.local/bin/cursor`
/// script that hands on to the Cursor editor. On Windows it is
/// `%LOCALAPPDATA%\cursor-agent` plus a user PATH entry, written even when
/// nothing is newer. Detection ranks that second copy above the managed
/// one, so after one update the agent silently stops being Chimaera's, and
/// its pin no longer holds. The CLI reads its update check from this
/// variable and refuses, before any network call or write, a URL whose
/// host is not Cursor's, naming the host in its error ("…not
/// chimaera-updates-this-cursor."). So a managed copy's `update` and its
/// TUI's `/update` fail with that hint and change nothing; Chimaera's own
/// Update replaces the package. [`CURSOR_NO_AUTO_UPDATE`] switches the
/// TUI's background run off outright.
pub(crate) const CURSOR_NO_SELF_UPDATE: (&str, &str) = (
    "AGENT_CLI_UPDATE_CHECK_URL",
    "https://chimaera-updates-this-cursor/",
);

/// The Cursor CLI's own (hidden) root option that skips the background work
/// an interactive or print run starts 2 s in. That work is the update above
/// ([`CURSOR_NO_SELF_UPDATE`]), and on macOS and Linux, ahead of it, the
/// Grok Build host switch, which the update-check pin does not reach.
/// Without it every terminal view of a managed Cursor on Windows wrote the
/// user PATH entry, and on any platform would install the vendor's copy
/// once a release is out.
pub(crate) const CURSOR_NO_AUTO_UPDATE: &str = "--disable-auto-update";

/// The environment a spawn needs because Chimaera manages the binary it
/// runs. `managed` is detection's verdict (`AgentDetection::managed`), read
/// on the activation path: a leased, canonicalized path may not start with
/// a managed root that has a symlinked component. A user's own agy or
/// Cursor keeps its updater: that install is theirs.
pub(crate) fn managed_agent_env(kind: AgentKind, managed: bool) -> Option<(String, String)> {
    if !managed {
        return None;
    }
    match kind {
        AgentKind::Antigravity => Some(agy_no_self_update()),
        AgentKind::Cursor => {
            let (name, value) = CURSOR_NO_SELF_UPDATE;
            Some((name.to_string(), value.to_string()))
        }
        _ => None,
    }
}

/// The arguments a terminal view (the agent's own TUI) or a typed command
/// adds because Chimaera manages the binary it runs; `managed` as for
/// [`managed_agent_env`], `no_auto_update` what [`cursor_no_auto_update`]
/// learned of that Cursor (`None`: not yet). Appended after the launcher's
/// argv: Cursor's TUI takes no subcommand there, so a root option may come
/// last.
///
/// [`CURSOR_NO_AUTO_UPDATE`] is hidden from Cursor's `--help` and was
/// checked against one build, and a release that dropped it would refuse to
/// start with it. So it goes only on a package known to take it; until then
/// the update-check pin ([`CURSOR_NO_SELF_UPDATE`]) still refuses the update
/// itself.
pub(crate) fn managed_tui_args(
    kind: AgentKind,
    managed: bool,
    no_auto_update: Option<bool>,
) -> Vec<String> {
    if managed && kind == AgentKind::Cursor && no_auto_update == Some(true) {
        vec![CURSOR_NO_AUTO_UPDATE.to_string()]
    } else {
        Vec::new()
    }
}

/// [`managed_tui_args`] for `program`, asking a managed Cursor first
/// ([`cursor_no_auto_update_for_open`]: a known answer costs nothing, and an
/// open waits on the question at most once per package).
pub(crate) async fn managed_tui_args_for(
    kind: AgentKind,
    managed: bool,
    program: &Path,
) -> Vec<String> {
    let no_auto_update = if managed && kind == AgentKind::Cursor {
        cursor_no_auto_update_for_open(program).await
    } else {
        None
    };
    managed_tui_args(kind, managed, no_auto_update)
}

/// What is known of one Cursor package's answer.
#[derive(Default)]
struct CursorAnswer {
    /// Whether it takes [`CURSOR_NO_AUTO_UPDATE`], once it said.
    takes: tokio::sync::OnceCell<bool>,
    /// An open has already waited on the question: later ones don't.
    waited: std::sync::atomic::AtomicBool,
    /// When it last gave no answer in time; it is not asked again before
    /// [`CURSOR_NO_ANSWER_KEPT`] has passed.
    no_answer: std::sync::Mutex<Option<std::time::Instant>>,
}

/// Per Cursor package (its program, canonicalized). Asked once per package
/// and process; callers that arrive while it is being asked share the answer.
type CursorAnswers = HashMap<PathBuf, Arc<CursorAnswer>>;
static CURSOR_NO_AUTO_UPDATE_ANSWERS: std::sync::LazyLock<std::sync::Mutex<CursorAnswers>> =
    std::sync::LazyLock::new(Default::default);

/// How long the question may take: a first start of Cursor's bundled node
/// takes seconds on Windows, more on a busy machine.
const CURSOR_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// How long a question that went unanswered keeps the package from being
/// asked again: each try may cost [`CURSOR_PROBE_TIMEOUT`] of a busy host.
const CURSOR_NO_ANSWER_KEPT: std::time::Duration = std::time::Duration::from_secs(10 * 60);

fn cursor_package_key(program: &Path) -> PathBuf {
    chimaera_core::paths::canonicalize(program).unwrap_or_else(|_| program.to_path_buf())
}

/// What is already known of the Cursor at `program`, without asking
/// (blocking: a canonicalize).
pub(crate) fn cursor_no_auto_update_known(program: &Path) -> Option<bool> {
    let key = cursor_package_key(program);
    crate::lock(&CURSOR_NO_AUTO_UPDATE_ANSWERS)
        .get(&key)
        .and_then(|answer| answer.takes.get().copied())
}

/// Tests: set what is known of the Cursor at `program`.
#[cfg(test)]
pub(crate) fn remember_cursor_no_auto_update(program: &Path, takes: bool) {
    let answer = CursorAnswer {
        takes: tokio::sync::OnceCell::new_with(Some(takes)),
        ..Default::default()
    };
    crate::lock(&CURSOR_NO_AUTO_UPDATE_ANSWERS)
        .insert(cursor_package_key(program), Arc::new(answer));
}

/// The record of the Cursor at `program`, made on first use.
async fn cursor_answer(program: &Path) -> Option<Arc<CursorAnswer>> {
    let key = {
        let program = program.to_path_buf();
        tokio::task::spawn_blocking(move || cursor_package_key(&program))
            .await
            .ok()?
    };
    Some(Arc::clone(
        crate::lock(&CURSOR_NO_AUTO_UPDATE_ANSWERS)
            .entry(key)
            .or_default(),
    ))
}

/// Whether the Cursor at `program` takes [`CURSOR_NO_AUTO_UPDATE`]:
/// `<program> --disable-auto-update --version` prints the version only when
/// it does, since Cursor's option parser refuses an unknown root option
/// before it acts on `--version`. Run with the update-check pin, like every
/// managed start. `None` when it gave no answer in time, or did so less than
/// [`CURSOR_NO_ANSWER_KEPT`] ago (then it is not asked).
pub(crate) async fn cursor_no_auto_update(program: &Path) -> Option<bool> {
    let answer = cursor_answer(program).await?;
    ask_cursor(program, &answer, CURSOR_PROBE_TIMEOUT).await
}

/// [`cursor_no_auto_update`] for a terminal about to open: the first open of
/// a package waits for the answer; any later one while there is still none
/// starts without the option at once, and the question goes on in the
/// background, so no open waits on it twice.
async fn cursor_no_auto_update_for_open(program: &Path) -> Option<bool> {
    let answer = cursor_answer(program).await?;
    if let Some(takes) = answer.takes.get() {
        return Some(*takes);
    }
    if !answer
        .waited
        .swap(true, std::sync::atomic::Ordering::SeqCst)
    {
        return ask_cursor(program, &answer, CURSOR_PROBE_TIMEOUT).await;
    }
    if !cursor_unanswered_lately(&answer) {
        let program = program.to_path_buf();
        tokio::spawn(async move {
            ask_cursor(&program, &answer, CURSOR_PROBE_TIMEOUT).await;
        });
    }
    None
}

fn cursor_unanswered_lately(answer: &CursorAnswer) -> bool {
    crate::lock(&answer.no_answer).is_some_and(|at| at.elapsed() < CURSOR_NO_ANSWER_KEPT)
}

/// Ask the Cursor at `program` once, sharing a question in flight; a miss is
/// remembered, and while it is recent every caller (those that were waiting
/// on the miss included) answers `None` without asking.
async fn ask_cursor(
    program: &Path,
    answer: &CursorAnswer,
    timeout: std::time::Duration,
) -> Option<bool> {
    let ask = || async {
        if cursor_unanswered_lately(answer) {
            return Err(());
        }
        let mut cmd = tokio::process::Command::from(chimaera_core::proc::command(program));
        let (name, value) = CURSOR_NO_SELF_UPDATE;
        cmd.args([CURSOR_NO_AUTO_UPDATE, "--version"])
            .env(name, value)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        let out = match tokio::time::timeout(timeout, cmd.output()).await {
            Ok(Ok(out)) => out,
            Ok(Err(_)) | Err(_) => {
                *crate::lock(&answer.no_answer) = Some(std::time::Instant::now());
                tracing::info!(
                    program = %program.display(),
                    "this Cursor CLI gave no answer about {CURSOR_NO_AUTO_UPDATE} in time; it starts without it"
                );
                return Err(());
            }
        };
        let takes = out.status.success() && !String::from_utf8_lossy(&out.stdout).trim().is_empty();
        if !takes {
            tracing::warn!(
                program = %program.display(),
                "this Cursor CLI does not take {CURSOR_NO_AUTO_UPDATE}; it starts without it"
            );
        }
        Ok::<bool, ()>(takes)
    };
    answer.takes.get_or_try_init(ask).await.ok().copied()
}

// --- install sources, locks and cleanup ----------------------------------------

/// Official artifact base URLs (see module docs for verification notes).
/// `agent_updates` probes the same endpoints for latest-version awareness.
pub(crate) const CLAUDE_DOWNLOAD_BASE: &str = "https://downloads.claude.ai/claude-code-releases";
pub(crate) const CODEX_RELEASE_BASE: &str =
    "https://github.com/openai/codex/releases/latest/download";
/// Pinned inside https://antigravity.google/cli/install.sh (fetched
/// 2026-07-06); serves `manifests/<platform>.json` with version/url/sha512.
pub(crate) const AGY_MANIFEST_BASE: &str =
    "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app";
/// The official Cursor CLI installer; its download URL names the release.
pub(crate) const CURSOR_INSTALLER: &str = "https://cursor.com/install";

/// Single-quote `s` for sh (`'` becomes `'\''`): every path interpolated
/// into a generated shim lands inside one of these — a quote in
/// the prefix must not terminate the quoting context.
#[cfg(any(not(windows), test))]
pub(crate) fn sq(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

pub(crate) async fn prune_install_versions(root: PathBuf, kind: AgentKind) {
    // Cleanup is best-effort; a read-only/stale manifest must not turn a
    // working install into a failure. The caller retains the install lock.
    match tokio::task::spawn_blocking(move || crate::runtime_retention::prune_locked(&root, kind))
        .await
    {
        Ok(Ok(())) => {}
        error => tracing::warn!(?error, "agent package cleanup deferred"),
    }
}

/// All workspace daemons share this advisory lock; process death releases it
/// without a stale lockdir. It unlocks explicitly on drop (see `LeaseLock`):
/// a child forked in the meantime shares the open file description until it
/// execs, and closing only our descriptor would leave the lock held by it.
pub(crate) use crate::runtime_retention::LeaseLock as InstallLock;

pub(crate) async fn lock_install(
    root: &Path,
    kind: AgentKind,
) -> Result<InstallLock, Box<Response>> {
    let lock_root = root.to_path_buf();
    let result = tokio::task::spawn_blocking(move || -> std::io::Result<InstallLock> {
        std::fs::create_dir_all(&lock_root)?;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(lock_root.join(format!(".{}.lock", kind.as_str())))?;
        file.try_lock().map_err(std::io::Error::from)?;
        Ok(InstallLock(file))
    })
    .await;
    match result {
        Ok(Ok(file)) => Ok(file),
        Ok(Err(error)) => Err(install_lock_error(root, kind, error)),
        Err(error) => Err(Box::new((StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": format!("Could not prepare the {} installation: {error}. Try again.", kind.product_name())})),
        ).into_response())),
    }
}

fn install_lock_error(root: &Path, kind: AgentKind, error: std::io::Error) -> Box<Response> {
    use std::io::ErrorKind;
    let (status, message) = match error.kind() {
        ErrorKind::WouldBlock => (
            StatusCode::CONFLICT,
            format!("{} is being installed or changed in another workspace. Try again when it finishes.", kind.product_name()),
        ),
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => (
            StatusCode::INSUFFICIENT_STORAGE,
            format!("Not enough storage to change the {} installation at {}. Free space or check your storage quota on this host, then try again.", kind.product_name(), root.display()),
        ),
        ErrorKind::PermissionDenied => (
            StatusCode::FORBIDDEN,
            format!("Chimaera cannot write to {}. Check this folder's permissions, then try again.", root.display()),
        ),
        _ => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Could not prepare the {} installation at {}: {error}", kind.product_name(), root.display()),
        ),
    };
    Box::new((status, Json(json!({"error": message}))).into_response())
}

// --- DELETE /api/v1/agents/{id}/install --------------------------------------

/// An agent's whole tree, on its way out of one root.
enum AgentTree {
    /// Unused, and taken out of use (`activation::take_unused_tree`).
    Taken(activation::Taken),
    /// Already gone: only the pointer is left to remove.
    Gone,
    /// Something still runs from it (Windows can tell, and refuses to remove
    /// a running program); nothing was touched.
    InUse,
}

fn take_agent_tree(path: &Path) -> anyhow::Result<AgentTree> {
    // Patient: the answer goes to the user, and a refusal tells them to
    // close their sessions.
    match activation::take_unused_tree(path, activation::IN_USE_SETTLE) {
        Ok(Some(taken)) => Ok(AgentTree::Taken(taken)),
        Ok(None) => Ok(AgentTree::InUse),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(AgentTree::Gone),
        Err(e) => Err(e).with_context(|| format!("failed to remove {}", path.display())),
    }
}

/// DELETE /api/v1/agents/{id}/install — uninstall a chimaera-MANAGED agent: the
/// active pointer plus its package tree under `~/.chimaera/agents`. Only ever
/// touches chimaera's own prefix — the user's own install (and its auth in
/// `$HOME`) is never touched. Usage leases protect companions a running agent
/// resolves by path later, including sessions in other workspace daemons.
/// 404 unknown id; 409 while an install (it holds the install lock) or a
/// session using the package is in flight; 200 `{"removed": bool}` otherwise (`false` = nothing
/// chimaera-managed to remove).
pub(crate) async fn uninstall_agent(
    State(state): State<Arc<AppState>>,
    UrlPath(id): UrlPath<String>,
) -> Response {
    let Some(kind) = AgentKind::parse(&id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": format!("unknown agent {id:?}")})),
        )
            .into_response();
    };
    let mut roots = vec![state.managed_root.clone()];
    if let Some(legacy) = &state.legacy_managed_root {
        if legacy.join("bin").exists() {
            roots.push(legacy.clone());
        }
    }
    let mut locks = Vec::new();
    for root in &roots {
        match lock_install(root, kind).await {
            Ok(lock) => locks.push(lock),
            // A background update holds only the managed root's lock.
            Err(response) if *root == state.managed_root => {
                return crate::agent_setup::lock_refused(&state, kind, *response)
            }
            Err(response) => return *response,
        }
    }
    let removed = match tokio::task::spawn_blocking(move || -> anyhow::Result<Option<bool>> {
        let _locks = locks;
        // Check every root before removing anything: a lease in the legacy
        // tree must not leave the shared installation partially uninstalled.
        let mut _usage = Vec::new();
        for root in &roots {
            let Some(leases) = crate::runtime_retention::lock_removal(root, kind)? else {
                return Ok(None);
            };
            _usage.extend(leases);
        }
        // Every root's tree is taken out of use before any is removed:
        // where a running program stops one (Windows), the ones already
        // taken go back, so a refusal leaves every pointer naming a whole
        // installation, in the shared root and the legacy one alike.
        let mut taken = Vec::new();
        let mut refusal = None;
        for root in &roots {
            let bin = managed_bin_dir(root);
            if managed_fallback(kind.as_str(), &bin).is_none() {
                continue;
            }
            match take_agent_tree(&root.join(kind.as_str())) {
                Ok(AgentTree::InUse) => refusal = Some(Ok(None)),
                Ok(tree) => taken.push((root, bin, tree)),
                Err(e) => refusal = Some(Err(e)),
            }
            if refusal.is_some() {
                break;
            }
        }
        if let Some(refusal) = refusal {
            for (_, _, tree) in taken {
                if let AgentTree::Taken(tree) = tree {
                    if let Err(e) = tree.put_back() {
                        tracing::warn!(
                            agent = kind.as_str(),
                            "an agent's folder could not be put back: {e}"
                        );
                    }
                }
            }
            return refusal;
        }
        let removed = !taken.is_empty();
        for (root, bin, tree) in taken {
            // The tree first, then what points at it.
            if let AgentTree::Taken(tree) = tree {
                tree.remove()
                    .with_context(|| format!("failed to remove {}", kind.as_str()))?;
            }
            remove_if_exists(&bin.join(kind.as_str()))?;
            remove_if_exists(&bin.join(format!(".{}.previous", kind.as_str())))?;
            if kind == AgentKind::Antigravity {
                remove_if_exists(&bin.join(".agy-acp.previous"))?;
                remove_if_exists(&bin.join("agy-acp"))?;
            }
            activation::sweep_gone_root(root, Some(kind));
        }
        Ok(Some(removed))
    })
    .await
    {
        Ok(Ok(Some(removed))) => removed,
        Ok(Ok(None)) => {
            return (
                StatusCode::CONFLICT,
                Json(json!({"error": format!(
                    "{} is still in use. Close sessions and terminals using this installation, then try again.",
                    kind.product_name()
                )})),
            )
                .into_response();
        }
        error => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"error": format!("failed to uninstall managed agent: {error:?}")})),
            )
                .into_response()
        }
    };
    // The shim for it now disappears (unless an explicit path keeps it), and the
    // detection cache must forget the managed binary.
    regenerate_shims(&state);
    crate::lock(&state.agent_bins).remove(&kind);
    state.changes.notify_waiters();
    Json(json!({"removed": removed})).into_response()
}

// --- theming shims ------------------------------------------------------------

/// Codex's own per-scheme defaults (tui/src/render/highlight.rs at
/// rust-v0.142.5), pinned via `-c tui.theme=` so the scheme cannot be
/// mis-detected inside a web pane.
pub(crate) fn codex_theme_name(theme: &str) -> &'static str {
    if theme == "light" {
        "catppuccin-latte"
    } else {
        "catppuccin-mocha"
    }
}

/// The user's own `statusLine` config from their claude settings file, if
/// any — the generated per-session settings wrap it (pipe the same stdin
/// through, print its output) so injecting the telemetry statusline never
/// changes what the user's TUI renders. User-level settings only: the same
/// file the theme gate reads.
pub(crate) fn claude_user_statusline(settings_path: &Path) -> Option<serde_json::Value> {
    let contents = std::fs::read_to_string(settings_path).ok()?;
    serde_json::from_str::<serde_json::Value>(&contents)
        .ok()?
        .get("statusLine")
        .filter(|v| !v.is_null())
        .cloned()
}

/// The user's own agy `statusLine`, from agy's settings file
/// (`~/.gemini/antigravity-cli/settings.json`, where agy keeps its
/// `trustedWorkspaces`). A session's `--settings` statusLine replaces it,
/// so the wrapper runs it in turn (`agents::write_agy_settings`). Blocking.
pub(crate) fn agy_user_statusline(settings: &Path) -> Option<serde_json::Value> {
    claude_user_statusline(settings)
}

/// The statusLine claude itself would resolve for a session at
/// `workspace_root` — highest-precedence first across the levels our
/// injected `--settings` outranks: project-local, project, then user. The
/// gate must see all three, or a project-configured statusline is silently
/// replaced by the wrapper (which renders nothing without a passthrough).
pub(crate) fn claude_statusline_config(
    user_settings_path: &Path,
    workspace_root: &Path,
) -> Option<serde_json::Value> {
    claude_settings_files(user_settings_path, workspace_root)
        .iter()
        .find_map(|p| claude_user_statusline(p))
}

/// The claude settings files of a session at `workspace_root`,
/// highest precedence first: project-local, project, then user.
pub(crate) fn claude_settings_files(
    user_settings_path: &Path,
    workspace_root: &Path,
) -> [PathBuf; 3] {
    [
        workspace_root.join(".claude/settings.local.json"),
        workspace_root.join(".claude/settings.json"),
        user_settings_path.to_path_buf(),
    ]
}

/// What a claude chat/TUI spawn reads of the settings files before writing
/// its own (`agents::write_settings`).
#[derive(Debug, Default)]
pub(crate) struct ClaudeGates {
    /// The user's own settings pick a theme: none is injected.
    pub(crate) theme_set: bool,
    /// The statusline claude would resolve (`claude_statusline_config`).
    pub(crate) statusline: Option<serde_json::Value>,
    /// The `"shell"` for Chimaera's own commands (`git_bash::hook_shell`).
    pub(crate) hook_shell: Option<&'static str>,
}

/// The claude settings gates a chat/TUI spawn needs — theme-set, the
/// resolved statusline and the hook shell — batched under ONE
/// `spawn_blocking` hop off the async reactor. Each gate does small
/// synchronous reads or stats, and the spawn paths that call them run on
/// Tokio workers; on an NFS/Lustre home a slow or dead mount would otherwise
/// pin a worker mid-spawn (daemon rule: no blocking fs on the reactor). A
/// join failure during runtime shutdown degrades to the default — no theme
/// injection, no statusline passthrough, claude's own shell — rather than
/// panicking.
pub(crate) async fn claude_settings_gates(
    user_settings_path: &Path,
    workspace_root: &Path,
) -> ClaudeGates {
    let user = user_settings_path.to_path_buf();
    let root = workspace_root.to_path_buf();
    tokio::task::spawn_blocking(move || ClaudeGates {
        theme_set: claude_user_theme_set(&user),
        statusline: claude_statusline_config(&user, &root),
        hook_shell: crate::git_bash::hook_shell(&claude_settings_files(&user, &root)),
    })
    .await
    .unwrap_or_default()
}

/// Whether the user's own claude settings file sets a theme — if so,
/// chimaera respects it and skips injection (fill the gap, never fight an
/// explicit choice).
pub(crate) fn claude_user_theme_set(settings_path: &Path) -> bool {
    let Ok(contents) = std::fs::read_to_string(settings_path) else {
        return false;
    };
    serde_json::from_str::<serde_json::Value>(&contents)
        .ok()
        .is_some_and(|v| v.get("theme").is_some_and(|t| !t.is_null()))
}

/// Whether the user's codex config sets a theme — any of the TOML
/// spellings codex 0.142.5 accepts: `theme = ...` under `[tui]`, the
/// dotted-key `tui.theme = ...`, or the inline-table `tui = { theme = ...
/// }`. Line-based on purpose: no toml dependency for a yes/no gate.
pub(crate) fn codex_user_theme_set(config_path: &Path) -> bool {
    let Ok(contents) = std::fs::read_to_string(config_path) else {
        return false;
    };
    contents.lines().any(|line| {
        let line = line.trim_start();
        if line.starts_with("theme") && line[5..].trim_start().starts_with('=') {
            return true;
        }
        if let Some(rest) = line.strip_prefix("tui.theme") {
            if rest.trim_start().starts_with('=') {
                return true;
            }
        }
        // Inline table: coarse on purpose (a `tui = { ... }` line naming
        // `theme` anywhere) — over-matching skips injection, never fights.
        if let Some(rest) = line.strip_prefix("tui") {
            let rest = rest.trim_start();
            if let Some(value) = rest.strip_prefix('=') {
                let value = value.trim_start();
                if value.starts_with('{') && value.contains("theme") {
                    return true;
                }
            }
        }
        false
    })
}

/// The explicit `agents.<kind>.path` overrides from settings, as a map.
pub(crate) fn explicit_agent_paths(state: &AppState) -> HashMap<AgentKind, String> {
    let settings = crate::lock(&state.settings);
    let mut map = HashMap::new();
    for kind in AgentKind::ALL {
        if let Some(path) = settings.agent_path(kind) {
            map.insert(kind, path);
        }
    }
    map
}

/// Regenerate the shims from current settings + managed installs. Called at
/// daemon start and after anything that changes resolution: an install, an
/// uninstall, or a settings edit to `agents.*.path`. It leaves the detection
/// cache alone: each caller forgets exactly what it changed (an install's own
/// check re-detects its agent), because a dropped hit is re-probed through the
/// login shell — on a slow host, every installed agent would read "couldn't
/// check" after any one install.
///
/// On Windows each shim is a small program and its config
/// ([`windows_shims`]), since cmd and PowerShell run no `#!/bin/sh` script.
pub(crate) fn regenerate_shims(state: &AppState) {
    let explicit = explicit_agent_paths(state);
    if let Err(err) = write_shims_for(
        &state.shims_dir,
        |kind| managed_bin_for(state, kind.as_str()),
        &explicit,
    ) {
        tracing::warn!(%err, "failed to regenerate shims");
    }
    ask_managed_cursor_then_regenerate(state, explicit);
}

/// A managed Cursor whose package has not been asked whether it takes
/// [`CURSOR_NO_AUTO_UPDATE`] got a shim without it: ask in the background,
/// and write the shims again once it says it does.
fn ask_managed_cursor_then_regenerate(state: &AppState, explicit: HashMap<AgentKind, String>) {
    let kind = AgentKind::Cursor;
    let Some(program) = managed_fallback(kind.as_str(), &managed_bin_for(state, kind.as_str()))
    else {
        return;
    };
    if cursor_no_auto_update_known(&program).is_some() {
        return;
    }
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let shims_dir = state.shims_dir.clone();
    let bins: HashMap<AgentKind, PathBuf> = AgentKind::ALL
        .into_iter()
        .map(|kind| (kind, managed_bin_for(state, kind.as_str())))
        .collect();
    runtime.spawn(async move {
        if cursor_no_auto_update(&program).await != Some(true) {
            return;
        }
        let wrote = tokio::task::spawn_blocking(move || {
            write_shims_for(&shims_dir, |kind| bins[&kind].clone(), &explicit)
        })
        .await;
        if let Ok(Err(err)) = wrote {
            tracing::warn!(%err, "failed to regenerate shims");
        }
    });
}

/// Generate `~/.chimaera/shims/*`: called at daemon start and after every
/// install/uninstall/settings change (via [`regenerate_shims`]). The shims are
/// daemon-owned, but live sessions exec them, so every file goes in via tmp +
/// rename — never truncated in place.
///
/// A shim is written for a kind ONLY when chimaera has something to contribute:
/// a managed install of it exists, or the user pinned an explicit
/// `agents.<kind>.path`. Otherwise the shim is REMOVED (or never created), so
/// typing `<bin>` resolves through the user's own PATH exactly like a plain
/// terminal — chimaera never shadows an install it doesn't own and then fails.
#[cfg(all(test, unix))]
pub(crate) fn write_shims(
    shim_dir: &Path,
    managed_bin: &Path,
    explicit: &HashMap<AgentKind, String>,
) -> anyhow::Result<()> {
    write_shims_for(shim_dir, |_| managed_bin.to_path_buf(), explicit)
}

fn write_shims_for(
    shim_dir: &Path,
    managed_bin: impl Fn(AgentKind) -> PathBuf,
    explicit: &HashMap<AgentKind, String>,
) -> anyhow::Result<()> {
    std::fs::create_dir_all(shim_dir)
        .with_context(|| format!("failed to create {}", shim_dir.display()))?;
    // The minimal theme settings files the claude shim points --settings at
    // (typed spawns; launcher spawns merge the theme into the hook settings).
    for theme in ["light", "dark"] {
        let path = shim_dir.join(format!("claude-theme-{theme}.json"));
        write_atomic(
            &path,
            format!("{{\"theme\":\"{theme}\"}}\n").as_bytes(),
            0o644,
        )?;
    }
    #[cfg(windows)]
    return windows_shims::write_all(shim_dir, managed_bin, explicit);
    #[cfg(not(windows))]
    for kind in AgentKind::ALL {
        // Named for what a user types: a `cursor` shim would shadow the
        // Cursor editor's own launcher.
        let path = shim_dir.join(kind.path_bin());
        let explicit_path = explicit.get(&kind).map(String::as_str);
        let managed_bin = managed_bin(kind);
        let managed = managed_fallback(kind.as_str(), &managed_bin).is_some();
        if explicit_path.is_some() || managed {
            write_atomic(
                &path,
                shim_script(kind, shim_dir, &managed_bin, explicit_path).as_bytes(),
                0o755,
            )?;
        } else {
            // A prior managed install now uninstalled, or a cleared explicit
            // path: drop the stale shim so it stops shadowing the user's own.
            remove_if_exists(&path)?;
        }
    }
    #[cfg(not(windows))]
    Ok(())
}

/// Remove a file, treating "already gone" as success (idempotent shim cleanup).
fn remove_if_exists(path: &Path) -> anyhow::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("failed to remove {}", path.display())),
    }
}

/// Put a file in place via `<path>.tmp` + rename(2): the targets are live
/// files (0755 shims mid-exec, theme JSONs mid-read), and an in-place
/// truncate hands a racing reader a partial file — measured as real exec
/// failures. Permissions land on the tmp, so the target never transitions
/// through a wrong mode.
fn write_atomic(path: &Path, contents: &[u8], mode: u32) -> anyhow::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, contents).with_context(|| format!("failed to write {}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode))
            .with_context(|| format!("failed to chmod {}", tmp.display()))?;
    }
    #[cfg(not(unix))]
    let _ = mode;
    std::fs::rename(&tmp, path)
        .with_context(|| format!("failed to move {} into place", tmp.display()))?;
    Ok(())
}

/// One shim: resolve the real binary (an explicit `agents.<kind>.path` wins,
/// then the user's own install — with the shim dir stripped from PATH so the
/// shim never finds itself — then a chimaera-managed install), then exec with
/// the scheme-matched theme when inside a chimaera session.
#[cfg(not(windows))]
fn shim_script(
    kind: AgentKind,
    shim_dir: &Path,
    managed_bin: &Path,
    explicit: Option<&str>,
) -> String {
    let bin = kind.path_bin();
    let resolve = format!(
        r#"#!/bin/sh
# generated by chimaera — do not edit (rewritten at daemon start and after installs)
# Resolves the real {bin} (an explicit path you set, else your own install, else
# a chimaera-managed one) and themes it to match the chimaera pane. Applies ONLY
# inside chimaera sessions (CHIMAERA_SESSION); elsewhere this dir is not on PATH.
shims={shims}
real=''
# An explicit agents.{bin}.path setting wins outright when it is runnable.
explicit={explicit}
if [ -n "$explicit" ] && [ -x "$explicit" ]; then
  real="$explicit"
else
  clean=''
  old_ifs="${{IFS-}}"; IFS=:
  for d in $PATH; do
    [ "$d" = "$shims" ] && continue
    clean="${{clean:+$clean:}}$d"
  done
  IFS="$old_ifs"
  # An empty $clean (PATH held only the shim dir) never reaches command -v:
  # some shells search the cwd through an empty PATH.
  if [ -n "$clean" ]; then
    real="$(PATH="$clean" command -v {bin} 2>/dev/null || true)"
  fi
fi
"#,
        shims = sq(&shim_dir.display().to_string()),
        explicit = explicit.map(sq).unwrap_or_else(|| "''".to_string()),
    );
    // The Antigravity IDE ships an `agy` symlink to its own app launcher
    // (opens the GUI, exits 0) — same guard as server-side detection.
    let agy_guard = r#"if [ -n "$real" ]; then
  target="$(readlink -f "$real" 2>/dev/null || readlink "$real" 2>/dev/null || printf '%s' "$real")"
  case "$target" in
    *Antigravity.app*|*/antigravity) real='' ;; # the IDE's launcher, not the CLI
  esac
fi
"#;
    let fallback = format!(
        r#"[ -n "$real" ] || real={managed}
if [ ! -x "$real" ]; then
  echo "chimaera: {bin} is not installed." >&2
  echo "  add your own {bin} to your PATH, or install one from the agent launcher (+ new agent)." >&2
  exit 127
fi
# A managed install is a bare checksum-verified binary behind a symlink in
# ~/.chimaera/agents/bin — {bin}'s own updater has no package manager to
# detect there (field failure: a confusing "could not detect the
# installation method"), or worse, would install a second copy elsewhere
# and leave the managed one stale. Point at the real updater instead.
if [ "$real" = {managed} ] && [ "${{1:-}}" = update ]; then
  echo "chimaera: this {bin} is managed by chimaera — its own updater cannot update it." >&2
  echo "  update it in chimaera instead: the agent launcher (+ new agent) or Settings > Agents." >&2
  exit 1
fi
"#,
        managed = sq(&format!("{}/{}", managed_bin.display(), kind.as_str())),
    );
    // agy's own updater would overwrite the managed activation link with a
    // regular file (`AGY_NO_SELF_UPDATE`), Cursor's would install a second
    // copy that outranks it (`CURSOR_NO_SELF_UPDATE`); a user's own keeps it.
    let fallback = if let Some((name, value)) = managed_agent_env(kind, true) {
        let value = sq(&value);
        format!(
            "{fallback}if [ \"$real\" = {managed} ]; then {name}={value}; export {name}; fi\n",
            managed = sq(&format!("{}/{}", managed_bin.display(), kind.as_str())),
        )
    } else {
        fallback
    };
    let exec = match kind {
        // Theme via a minimal --settings file; the user's own flags come
        // after ours, so an explicit `--settings` they typed still wins.
        // Skipped when their ~/.claude/settings.json sets a theme. The
        // settings paths expand from the sq-quoted $shims above.
        AgentKind::Claude => r#"if [ -n "${CHIMAERA_SESSION:-}" ] && ! grep -qs '"theme"' "$HOME/.claude/settings.json"; then
  case "${CHIMAERA_THEME:-dark}" in
    light) exec "$real" --settings "$shims/claude-theme-light.json" "$@" ;;
    *)     exec "$real" --settings "$shims/claude-theme-dark.json" "$@" ;;
  esac
fi
exec "$real" "$@"
"#
        .to_string(),
        // -c CLI overrides outrank config.toml, so skip when the user's own
        // config already picks a theme — under [tui] or as the dotted
        // tui.theme spelling (the inline-table form is caught server-side).
        AgentKind::Codex => r#"if [ -n "${CHIMAERA_SESSION:-}" ] \
  && ! grep -Eqs '^[[:space:]]*(tui\.)?theme[[:space:]]*=' "${CODEX_HOME:-$HOME/.codex}/config.toml"; then
  case "${CHIMAERA_THEME:-dark}" in
    light) exec "$real" -c tui.theme=catppuccin-latte "$@" ;;
    *)     exec "$real" -c tui.theme=catppuccin-mocha "$@" ;;
  esac
fi
exec "$real" "$@"
"#
        .to_string(),
        // No theme mechanism (verified: no flag in --help, no env; the
        // settings.json theme is the user's own file). ANSI-16 UIs follow
        // the pane palette.
        // Cursor CLI 2026.10.14: no theme flag in `--help`.
        AgentKind::Gemini | AgentKind::Antigravity | AgentKind::Grok => {
            "exec \"$real\" \"$@\"\n".to_string()
        }
        // A managed Cursor's TUI would start its background update, and
        // on macOS and Linux the Grok Build switch ahead of it, which the
        // update-check pin does not reach (`CURSOR_NO_AUTO_UPDATE`), once
        // that package is known to take it (`managed_tui_args`). A root
        // option, so it goes ahead of whatever subcommand was typed.
        AgentKind::Cursor => {
            let program = managed_bin.join(kind.as_str());
            let args = managed_tui_args(kind, true, cursor_no_auto_update_known(&program));
            if args.is_empty() {
                "exec \"$real\" \"$@\"\n".to_string()
            } else {
                format!(
                    "if [ \"$real\" = {managed} ]; then exec \"$real\" {flag} \"$@\"; fi\nexec \"$real\" \"$@\"\n",
                    managed = sq(&format!("{}/{}", managed_bin.display(), kind.as_str())),
                    flag = args.join(" "),
                )
            }
        }
    };
    match kind {
        AgentKind::Antigravity => format!("{resolve}{agy_guard}{fallback}{exec}"),
        _ => format!("{resolve}{fallback}{exec}"),
    }
}

/// What a spawn of a managed agent adds, on every platform.
#[cfg(test)]
mod updater_tests {
    use super::*;

    /// A managed Cursor's update is refused before it writes; its terminal
    /// view skips the background update. A user's own Cursor keeps both.
    #[test]
    fn only_a_managed_cursor_spawn_turns_off_its_updater() {
        let pin = Some((
            CURSOR_NO_SELF_UPDATE.0.to_string(),
            CURSOR_NO_SELF_UPDATE.1.to_string(),
        ));
        assert_eq!(managed_agent_env(AgentKind::Cursor, true), pin);
        assert_eq!(managed_agent_env(AgentKind::Cursor, false), None);
        let none: Vec<String> = Vec::new();
        assert_eq!(managed_tui_args(AgentKind::Cursor, false, Some(true)), none);
        assert_eq!(
            managed_tui_args(AgentKind::Antigravity, true, Some(true)),
            none
        );
        assert_eq!(
            managed_tui_args(AgentKind::Cursor, true, Some(true)),
            [CURSOR_NO_AUTO_UPDATE]
        );
        // A build that refused the option, or one not asked yet, starts
        // without it: the update-check pin still refuses the update.
        assert_eq!(managed_tui_args(AgentKind::Cursor, true, Some(false)), none);
        assert_eq!(managed_tui_args(AgentKind::Cursor, true, None), none);
    }

    /// The option is asked about once per package: a build that takes it
    /// answers `--version` behind it, one that does not exits non-zero, as
    /// Cursor's parser does for an unknown root option.
    #[tokio::test]
    async fn a_cursor_is_asked_once_whether_it_takes_the_option() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-cursor-flag-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let count = dir.join("count");
        let fake = |name: &str, takes: bool| -> PathBuf {
            let log = count.display();
            #[cfg(unix)]
            let (path, body) = (
                dir.join(name),
                format!(
                    "#!/bin/sh\necho x >> '{log}'\n[ \"$1\" = {CURSOR_NO_AUTO_UPDATE} ] && {}\n",
                    if takes {
                        "echo 2026.12.04 && exit 0"
                    } else {
                        "echo 'error: unknown option' >&2 && exit 1"
                    }
                ),
            );
            #[cfg(windows)]
            let (path, body) = (
                dir.join(format!("{name}.cmd")),
                format!(
                    "@echo off\r\necho x>>\"{log}\"\r\nif \"%1\"==\"{CURSOR_NO_AUTO_UPDATE}\" ({})\r\n",
                    if takes { "echo 2026.12.04& exit /b 0" } else { "echo error: unknown option 1>&2& exit /b 1" }
                ),
            );
            std::fs::write(&path, body).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            path
        };
        let takes = fake("takes", true);
        let refuses = fake("refuses", false);
        assert_eq!(cursor_no_auto_update_known(&takes), None);
        assert_eq!(cursor_no_auto_update(&takes).await, Some(true));
        assert_eq!(cursor_no_auto_update(&takes).await, Some(true));
        assert_eq!(cursor_no_auto_update_known(&takes), Some(true));
        assert_eq!(cursor_no_auto_update(&refuses).await, Some(false));
        let asked = std::fs::read_to_string(&count).unwrap();
        assert_eq!(asked.lines().count(), 2, "one question per package");
    }

    /// A Cursor that gives no answer in time is not asked again for a
    /// while, and a terminal opening meanwhile does not wait on it.
    #[tokio::test]
    async fn a_cursor_that_did_not_answer_is_not_waited_on_again() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-cursor-slow-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let count = dir.join("count");
        let log = count.display();
        #[cfg(unix)]
        let slow = {
            use std::os::unix::fs::PermissionsExt;
            let path = dir.join("slow");
            std::fs::write(&path, format!("#!/bin/sh\necho x >> '{log}'\nsleep 5\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path
        };
        #[cfg(windows)]
        let slow = {
            let path = dir.join("slow.cmd");
            std::fs::write(
                &path,
                format!("@echo off\r\necho x>>\"{log}\"\r\nping -n 6 127.0.0.1 >nul\r\n"),
            )
            .unwrap();
            path
        };
        let asked = || {
            std::fs::read_to_string(&count)
                .map(|s| s.lines().count())
                .unwrap_or(0)
        };
        let answer = cursor_answer(&slow).await.unwrap();
        let timeout = std::time::Duration::from_millis(300);
        assert_eq!(ask_cursor(&slow, &answer, timeout).await, None);
        let after_miss = asked();
        assert!(after_miss <= 1);
        let start = std::time::Instant::now();
        // The first open would wait, but the miss is recent: no question.
        assert_eq!(cursor_no_auto_update_for_open(&slow).await, None);
        // A later open neither waits nor asks in the background.
        assert_eq!(cursor_no_auto_update_for_open(&slow).await, None);
        assert_eq!(cursor_no_auto_update(&slow).await, None);
        assert!(start.elapsed() < std::time::Duration::from_secs(3));
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(asked(), after_miss, "a recent miss was asked again");
        assert_eq!(cursor_no_auto_update_known(&slow), None);
    }
}

/// unix-only: the managed installs and shims are POSIX programs these tests
/// run.
#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn cluster_workspaces_share_installs_and_retain_legacy_fallbacks() {
        let dir = test_dir("shared-installs");
        let shared = dir.join("agents");
        let make_state = |name: &str| {
            let data = dir.join(name);
            let mut state = AppState::new(
                "token".into(),
                "host".into(),
                1,
                0,
                data.clone(),
                dir.join("config"),
            );
            state.legacy_managed_root = Some(data.join("agents"));
            state.managed_root = shared.clone();
            state
        };
        let first = make_state("workspace-a");
        let second = make_state("workspace-b");
        let legacy = first.legacy_managed_root.as_ref().unwrap().join("bin");
        std::fs::create_dir_all(&legacy).unwrap();
        write_exec(&legacy.join("codex"), "#!/bin/sh\n");
        assert_eq!(managed_bin_for(&first, "codex"), legacy);
        assert_eq!(managed_bin_for(&second, "codex"), shared.join("bin"));
        std::fs::create_dir_all(shared.join("bin")).unwrap();
        write_exec(&shared.join("bin/codex"), "#!/bin/sh\n");
        assert_eq!(
            managed_bin_for(&first, "codex"),
            managed_bin_for(&second, "codex")
        );
        assert!(owns_binary(&first, &legacy.join("codex")));
        assert!(!owns_binary(&first, &dir.join("personal/codex")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn shared_install_lock_excludes_other_workspace_daemons_and_releases() {
        let dir = test_dir("install-lock");
        let first = lock_install(&dir, AgentKind::Codex).await.unwrap();
        let second = lock_install(&dir, AgentKind::Codex).await.unwrap_err();
        assert_eq!(second.status(), StatusCode::CONFLICT);
        let other = lock_install(&dir, AgentKind::Claude).await.unwrap();
        drop(first);
        let next = lock_install(&dir, AgentKind::Codex).await.unwrap();
        drop((other, next));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn install_lock_release_does_not_wait_for_inherited_descriptor() {
        let dir = test_dir("inherited-install-lock");
        let first = lock_install(&dir, AgentKind::Codex).await.unwrap();
        // Like a pre-exec fork, try_clone retains the same open file description.
        let inherited = first.0.try_clone().unwrap();
        assert_eq!(
            lock_install(&dir, AgentKind::Codex)
                .await
                .unwrap_err()
                .status(),
            StatusCode::CONFLICT
        );
        drop(first);
        let successor = lock_install(&dir, AgentKind::Codex).await.unwrap();
        drop(inherited);
        // Closing the old description must not unlock the successor's lock.
        assert_eq!(
            lock_install(&dir, AgentKind::Codex)
                .await
                .unwrap_err()
                .status(),
            StatusCode::CONFLICT
        );
        drop(successor);
        drop(lock_install(&dir, AgentKind::Codex).await.unwrap());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn install_storage_errors_explain_the_location_and_recovery() {
        for error in [
            std::io::ErrorKind::StorageFull,
            std::io::ErrorKind::QuotaExceeded,
        ] {
            let response = install_lock_error(
                Path::new("/home/user/.chimaera/agents"),
                AgentKind::Antigravity,
                error.into(),
            );
            assert_eq!(response.status(), StatusCode::INSUFFICIENT_STORAGE);
            let bytes = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let message = body["error"].as_str().unwrap();
            assert!(message.contains("/home/user/.chimaera/agents"));
            assert!(message.contains("storage quota"));
            assert!(message.contains("try again"));
            assert!(!message.contains("Ok(Err"));
        }
    }

    fn test_dir(label: &str) -> PathBuf {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-runtimes-{label}-{}-{}",
            std::process::id(),
            &chimaera_core::generate_token()[..8]
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Write an executable stub at `path` (parent dirs must exist).
    fn write_exec(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, body).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A managed bin dir holding an executable stub for every agent, so
    /// `write_shims` writes a shim for each (a shim only exists when chimaera
    /// manages the binary or an explicit path is set).
    fn managed_with_all(dir: &Path) -> PathBuf {
        let managed = dir.join("agents").join("bin");
        std::fs::create_dir_all(&managed).unwrap();
        for kind in AgentKind::ALL {
            write_exec(&managed.join(kind.as_str()), "#!/bin/sh\n");
        }
        managed
    }

    #[test]
    fn shims_resolve_user_first_then_managed_and_gate_on_session() {
        let dir = test_dir("shims");
        let shim_dir = dir.join("shims");
        // Every agent managed, so a shim is written for each.
        let managed = managed_with_all(&dir);
        write_shims(&shim_dir, &managed, &HashMap::new()).unwrap();

        for kind in AgentKind::ALL {
            let path = shim_dir.join(kind.path_bin());
            let script = std::fs::read_to_string(&path).unwrap();
            assert!(script.starts_with("#!/bin/sh"), "{kind:?}");
            // The shim strips its own dir before resolving, so it can never
            // exec itself; managed is the fallback, user PATH wins.
            assert!(script.contains(&format!("shims='{}'", shim_dir.display())));
            assert!(script.contains(&format!("command -v {} 2>/dev/null", kind.path_bin())));
            assert!(script.contains(&format!("real='{}/{}'", managed.display(), kind.as_str())));
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o755, "{kind:?}");
        }

        // Theme injection exists exactly where a mechanism was verified,
        // and is always gated on CHIMAERA_SESSION.
        let claude = std::fs::read_to_string(shim_dir.join("claude")).unwrap();
        assert!(claude.contains("CHIMAERA_SESSION"));
        assert!(claude.contains("claude-theme-light.json"));
        assert!(claude.contains("claude-theme-dark.json"));
        assert!(claude.contains(r#"grep -qs '"theme"' "$HOME/.claude/settings.json""#));
        let codex = std::fs::read_to_string(shim_dir.join("codex")).unwrap();
        assert!(codex.contains("CHIMAERA_SESSION"));
        assert!(codex.contains("tui.theme=catppuccin-latte"));
        assert!(codex.contains("tui.theme=catppuccin-mocha"));
        // The user-theme grep covers both the [tui] `theme =` and the
        // dotted `tui.theme =` spellings.
        assert!(codex.contains(r#"(tui\.)?theme[[:space:]]*="#), "{codex}");
        // Retired identities do not get new shims; new providers stay plain.
        assert!(!shim_dir.join("gemini").exists());
        let grok = std::fs::read_to_string(shim_dir.join("grok")).unwrap();
        assert!(!grok.contains("CHIMAERA_THEME"));
        let agy = std::fs::read_to_string(shim_dir.join("agy")).unwrap();
        assert!(!agy.contains("CHIMAERA_THEME"));
        // The editor's `cursor` launcher is never shadowed.
        assert!(!shim_dir.join("cursor").exists());
        let cursor = std::fs::read_to_string(shim_dir.join("cursor-agent")).unwrap();
        assert!(!cursor.contains("CHIMAERA_THEME"));
        // A managed Cursor's updater is refused (`CURSOR_NO_SELF_UPDATE`).
        assert!(cursor.contains(&format!(
            "{}='{}'; export {}",
            CURSOR_NO_SELF_UPDATE.0, CURSOR_NO_SELF_UPDATE.1, CURSOR_NO_SELF_UPDATE.0
        )));
        // Its background update is skipped only once this package is known
        // to take the option (`managed_tui_args`).
        let skip = format!("exec \"$real\" {CURSOR_NO_AUTO_UPDATE} \"$@\"; fi");
        assert!(!cursor.contains(&skip), "{cursor}");
        remember_cursor_no_auto_update(&managed.join("cursor"), true);
        write_shims(&shim_dir, &managed, &HashMap::new()).unwrap();
        let cursor = std::fs::read_to_string(shim_dir.join("cursor-agent")).unwrap();
        assert!(cursor.contains(&skip), "{cursor}");
        // The IDE-launcher trap guard rides in the agy shim.
        assert!(agy.contains("Antigravity.app"));

        // The theme settings files the claude shim points at.
        let light: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(shim_dir.join("claude-theme-light.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(light, json!({"theme": "light"}));

        std::fs::remove_dir_all(&dir).ok();
    }

    /// The generated shims are real sh programs: run one against a fake
    /// user-installed binary and assert resolution order, theme injection,
    /// argument passthrough, and the outside-chimaera gate.
    #[test]
    fn claude_shim_execs_real_binary_with_scheme_theme() {
        use std::os::unix::fs::PermissionsExt;

        let dir = test_dir("shim-exec");
        let shim_dir = dir.join("shims");
        // A managed claude makes the shim exist; the user's own (on PATH) still
        // wins the resolution below.
        let managed = dir.join("agents").join("bin");
        std::fs::create_dir_all(&managed).unwrap();
        write_exec(&managed.join("claude"), "#!/bin/sh\necho managed-claude\n");
        write_shims(&shim_dir, &managed, &HashMap::new()).unwrap();

        // A fake "user install" of claude that prints its argv.
        let user_bin = dir.join("user-bin");
        std::fs::create_dir_all(&user_bin).unwrap();
        let fake = user_bin.join("claude");
        std::fs::write(&fake, "#!/bin/sh\necho \"fake-claude $*\"\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        // An empty HOME so no real user settings can suppress injection.
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();

        let run = |envs: &[(&str, &str)]| -> String {
            let mut cmd = std::process::Command::new(shim_dir.join("claude"));
            cmd.arg("--resume").arg("abc");
            cmd.env_clear();
            cmd.env(
                "PATH",
                format!(
                    "{}:{}:/usr/bin:/bin",
                    shim_dir.display(),
                    user_bin.display()
                ),
            );
            cmd.env("HOME", &home);
            for (k, v) in envs {
                cmd.env(k, v);
            }
            let out = cmd.output().expect("shim ran");
            assert!(out.status.success(), "{out:?}");
            String::from_utf8_lossy(&out.stdout).into_owned()
        };

        // Inside a chimaera session: theme injected per scheme, user args kept.
        let out = run(&[("CHIMAERA_SESSION", "s-1"), ("CHIMAERA_THEME", "light")]);
        assert!(out.starts_with("fake-claude --settings "), "{out}");
        assert!(out.contains("claude-theme-light.json"), "{out}");
        assert!(out.contains("--resume abc"), "{out}");
        // Theme defaults to dark when unset.
        let out = run(&[("CHIMAERA_SESSION", "s-1")]);
        assert!(out.contains("claude-theme-dark.json"), "{out}");
        // Outside chimaera (no CHIMAERA_SESSION): exec untouched.
        let out = run(&[]);
        assert_eq!(out.trim(), "fake-claude --resume abc");
        // An explicit theme in the user's own settings.json suppresses
        // injection (fill the gap, never fight a choice).
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::write(home.join(".claude/settings.json"), r#"{"theme":"dark"}"#).unwrap();
        let out = run(&[("CHIMAERA_SESSION", "s-1"), ("CHIMAERA_THEME", "light")]);
        assert_eq!(out.trim(), "fake-claude --resume abc");

        std::fs::remove_dir_all(&dir).ok();
    }

    /// With a managed install present and no user install on PATH, the shim
    /// resolves the managed binary under ~/.chimaera/agents/bin and themes it.
    #[test]
    fn shim_execs_managed_binary_when_user_has_none() {
        let dir = test_dir("shim-managed");
        let shim_dir = dir.join("shims");
        let managed = dir.join("agents").join("bin");
        std::fs::create_dir_all(&managed).unwrap();
        // A managed codex → the shim exists and, with no user codex on PATH,
        // falls to the managed one.
        write_exec(
            &managed.join("codex"),
            "#!/bin/sh\necho \"managed-codex $*\"\n",
        );
        write_shims(&shim_dir, &managed, &HashMap::new()).unwrap();
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();

        let run = || -> std::process::Output {
            let mut cmd = std::process::Command::new(shim_dir.join("codex"));
            cmd.env_clear();
            // No user codex anywhere on this PATH.
            cmd.env("PATH", format!("{}:/usr/bin:/bin", shim_dir.display()));
            cmd.env("HOME", &home);
            cmd.env("CHIMAERA_SESSION", "s-1");
            cmd.env("CHIMAERA_THEME", "light");
            cmd.output().expect("shim ran")
        };

        let out = run();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "managed-codex -c tui.theme=catppuccin-latte"
        );

        // A dotted-key theme in the user's own config suppresses injection
        // just like the [tui] spelling.
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        std::fs::write(home.join(".codex/config.toml"), "tui.theme = \"zenburn\"\n").unwrap();
        let out = run();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "managed-codex");

        std::fs::remove_dir_all(&dir).ok();
    }

    /// `<agent> update` against a MANAGED binary is intercepted with a pointer
    /// at chimaera's own updater (field failure: codex's self-updater cannot
    /// detect an install method for a bare binary behind our symlink, and
    /// claude's would install a second copy elsewhere). A user's own binary
    /// is never intercepted — their updater is theirs.
    #[test]
    fn shim_intercepts_update_only_for_the_managed_binary() {
        let dir = test_dir("shim-update");
        let shim_dir = dir.join("shims");
        let managed = dir.join("agents").join("bin");
        std::fs::create_dir_all(&managed).unwrap();
        write_exec(
            &managed.join("codex"),
            "#!/bin/sh\necho \"managed-codex $*\"\n",
        );
        write_shims(&shim_dir, &managed, &HashMap::new()).unwrap();
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();

        let run = |extra_path: Option<&Path>, args: &[&str]| -> std::process::Output {
            let mut cmd = std::process::Command::new(shim_dir.join("codex"));
            cmd.args(args);
            cmd.env_clear();
            let user = extra_path
                .map(|p| format!("{}:", p.display()))
                .unwrap_or_default();
            cmd.env(
                "PATH",
                format!("{}:{user}/usr/bin:/bin", shim_dir.display()),
            );
            cmd.env("HOME", &home);
            cmd.output().expect("shim ran")
        };

        // Managed resolution + `update`: intercepted, pointed at chimaera.
        let out = run(None, &["update"]);
        assert!(!out.status.success(), "{out:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("managed by chimaera"), "{err}");
        assert!(err.contains("agent launcher"), "{err}");
        // Any other invocation of the managed binary passes through.
        let out = run(None, &["--version"]);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "managed-codex --version"
        );

        // The user's own codex on PATH: `update` is their updater's business.
        let user_bin = dir.join("user-bin");
        std::fs::create_dir_all(&user_bin).unwrap();
        write_exec(
            &user_bin.join("codex"),
            "#!/bin/sh\necho \"user-codex $*\"\n",
        );
        let out = run(Some(&user_bin), &["update"]);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "user-codex update"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Never shadow the user's own binary: a shim is written ONLY when chimaera
    /// manages the binary or an explicit path is set, and a stale shim is
    /// removed the moment neither holds (an uninstall).
    #[test]
    fn shim_written_only_when_managed_or_explicit() {
        let dir = test_dir("shim-active");
        let shim_dir = dir.join("shims");
        let managed = dir.join("agents").join("bin");
        std::fs::create_dir_all(&managed).unwrap();

        // Nothing managed, no explicit path → no shim, so `codex` resolves
        // through the user's own PATH instead of being shadowed.
        write_shims(&shim_dir, &managed, &HashMap::new()).unwrap();
        assert!(!shim_dir.join("codex").exists());

        // A managed codex lands → a shim appears.
        write_exec(&managed.join("codex"), "#!/bin/sh\n");
        write_shims(&shim_dir, &managed, &HashMap::new()).unwrap();
        assert!(shim_dir.join("codex").exists());

        // It is uninstalled → the stale shim is removed.
        std::fs::remove_file(managed.join("codex")).unwrap();
        write_shims(&shim_dir, &managed, &HashMap::new()).unwrap();
        assert!(!shim_dir.join("codex").exists());

        std::fs::remove_dir_all(&dir).ok();
    }

    /// An explicit `agents.<kind>.path` wins outright — over both a user install
    /// on PATH and a chimaera-managed one — and is still themed.
    #[test]
    fn shim_prefers_explicit_path_over_user_and_managed() {
        let dir = test_dir("shim-explicit");
        let shim_dir = dir.join("shims");
        let managed = dir.join("agents").join("bin");
        std::fs::create_dir_all(&managed).unwrap();
        write_exec(&managed.join("codex"), "#!/bin/sh\necho managed-codex\n");
        let user_bin = dir.join("user-bin");
        std::fs::create_dir_all(&user_bin).unwrap();
        write_exec(&user_bin.join("codex"), "#!/bin/sh\necho user-codex\n");
        let explicit_bin = dir.join("elsewhere-codex");
        write_exec(&explicit_bin, "#!/bin/sh\necho \"explicit-codex $*\"\n");

        let mut map = HashMap::new();
        map.insert(AgentKind::Codex, explicit_bin.display().to_string());
        write_shims(&shim_dir, &managed, &map).unwrap();

        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let mut cmd = std::process::Command::new(shim_dir.join("codex"));
        cmd.env_clear();
        cmd.env(
            "PATH",
            format!(
                "{}:{}:/usr/bin:/bin",
                shim_dir.display(),
                user_bin.display()
            ),
        );
        cmd.env("HOME", &home);
        cmd.env("CHIMAERA_SESSION", "s-1");
        cmd.env("CHIMAERA_THEME", "light");
        let out = cmd.output().expect("shim ran");
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "explicit-codex -c tui.theme=catppuccin-latte"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    /// PATH holding only the shim dir strips to an empty $clean — the shim
    /// must not resolve through an empty PATH (some shells search the cwd)
    /// and falls straight to the managed binary.
    #[test]
    fn shim_skips_user_resolution_when_path_strips_to_empty() {
        let dir = test_dir("shim-empty-path");
        let shim_dir = dir.join("shims");
        let managed = dir.join("agents").join("bin");
        std::fs::create_dir_all(&managed).unwrap();
        // Managed codex present so the shim is written.
        write_exec(
            &managed.join("codex"),
            "#!/bin/sh\necho \"managed-codex $*\"\n",
        );
        write_shims(&shim_dir, &managed, &HashMap::new()).unwrap();
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();

        // A booby-trapped ./codex in the cwd: an empty PATH must not run it.
        let cwd = dir.join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();
        write_exec(&cwd.join("codex"), "#!/bin/sh\necho cwd-codex-ran\n");

        let mut cmd = std::process::Command::new(shim_dir.join("codex"));
        cmd.env_clear();
        cmd.current_dir(&cwd);
        cmd.env("PATH", shim_dir.display().to_string());
        cmd.env("HOME", &home);
        let out = cmd.output().expect("shim ran");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(!stdout.contains("cwd-codex-ran"), "{stdout}");
        assert_eq!(stdout.trim(), "managed-codex");

        std::fs::remove_dir_all(&dir).ok();
    }

    /// A quote in the shim/managed prefix survives the generated shim's own
    /// quoting (sq): resolution and fallback still work.
    #[test]
    fn shim_survives_quoted_prefix() {
        let base = test_dir("shim-quoted");
        let dir = base.join("o'brien");
        let shim_dir = dir.join("shims");
        let managed = dir.join("agents").join("bin");
        std::fs::create_dir_all(&managed).unwrap();
        // Managed codex present so the shim is written.
        write_exec(
            &managed.join("codex"),
            "#!/bin/sh\necho \"managed-codex $*\"\n",
        );
        write_shims(&shim_dir, &managed, &HashMap::new()).unwrap();
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();

        let mut cmd = std::process::Command::new(shim_dir.join("codex"));
        cmd.env_clear();
        cmd.env("PATH", format!("{}:/usr/bin:/bin", shim_dir.display()));
        cmd.env("HOME", &home);
        let out = cmd.output().expect("shim ran");
        assert!(out.status.success(), "{out:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "managed-codex");

        std::fs::remove_dir_all(&base).ok();
    }

    /// agy's own updater would overwrite the managed activation link, so a
    /// managed agy runs with it off; a user's own agy keeps its updater.
    #[test]
    fn shim_turns_off_self_update_for_the_managed_agy_only() {
        let dir = test_dir("shim-agy-update");
        let shim_dir = dir.join("shims");
        let managed = dir.join("agents").join("bin");
        let user = dir.join("user-bin");
        std::fs::create_dir_all(&managed).unwrap();
        std::fs::create_dir_all(&user).unwrap();
        let (name, value) = AGY_NO_SELF_UPDATE;
        let report = format!("#!/bin/sh\necho \"$0 [${{{name}:-}}]\"\n");
        write_exec(&managed.join("agy"), &report);
        write_shims(&shim_dir, &managed, &HashMap::new()).unwrap();
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let run = |path: String| {
            let mut cmd = std::process::Command::new(shim_dir.join("agy"));
            cmd.env_clear().env("PATH", path).env("HOME", &home);
            let out = cmd.output().expect("shim ran");
            assert!(out.status.success(), "{out:?}");
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        let path =
            |extra: &Path| format!("{}:{}:/usr/bin:/bin", shim_dir.display(), extra.display());
        assert_eq!(
            run(path(&dir.join("empty"))),
            format!("{} [{value}]", managed.join("agy").display())
        );
        write_exec(&user.join("agy"), &report);
        assert_eq!(
            run(path(&user)),
            format!("{} []", user.join("agy").display())
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn only_a_managed_agy_spawn_turns_off_self_update() {
        let expected = Some((AGY_NO_SELF_UPDATE.0.into(), AGY_NO_SELF_UPDATE.1.into()));
        assert_eq!(agy_no_self_update(), expected.clone().unwrap());
        assert_eq!(managed_agent_env(AgentKind::Antigravity, true), expected);
        assert_eq!(managed_agent_env(AgentKind::Antigravity, false), None);
        assert_eq!(managed_agent_env(AgentKind::Codex, true), None);
    }

    #[test]
    fn user_theme_gates_read_real_files() {
        let dir = test_dir("theme-gates");

        // claude: a "theme" key in settings.json means hands off.
        let settings = dir.join("settings.json");
        assert!(!claude_user_theme_set(&settings)); // absent file
        std::fs::write(&settings, r#"{"model": "opus"}"#).unwrap();
        assert!(!claude_user_theme_set(&settings));
        std::fs::write(&settings, r#"{"theme": "dark", "tui": "fullscreen"}"#).unwrap();
        assert!(claude_user_theme_set(&settings));
        std::fs::write(&settings, r#"{"theme": null}"#).unwrap();
        assert!(!claude_user_theme_set(&settings)); // explicit null = unset
        std::fs::write(&settings, "not json").unwrap();
        assert!(!claude_user_theme_set(&settings));

        // codex: a theme set in config.toml — in any of the TOML spellings
        // codex accepts — means hands off.
        let config = dir.join("config.toml");
        assert!(!codex_user_theme_set(&config)); // absent file
        std::fs::write(&config, "model = \"gpt-5.5\"\n[tui]\nanimations = true\n").unwrap();
        assert!(!codex_user_theme_set(&config));
        std::fs::write(&config, "[tui]\ntheme = \"zenburn\"\n").unwrap();
        assert!(codex_user_theme_set(&config));
        std::fs::write(&config, "[tui]\n  theme=\"nord\"\n").unwrap();
        assert!(codex_user_theme_set(&config));
        // The dotted-key spelling (valid TOML, accepted by codex 0.142.5)...
        std::fs::write(&config, "tui.theme = \"zenburn\"\n").unwrap();
        assert!(codex_user_theme_set(&config));
        std::fs::write(&config, "  tui.theme=\"nord\"\n").unwrap();
        assert!(codex_user_theme_set(&config));
        // ...and the inline-table spelling.
        std::fs::write(&config, "tui = { theme = \"zenburn\" }\n").unwrap();
        assert!(codex_user_theme_set(&config));
        std::fs::write(&config, "tui = { animations = true }\n").unwrap();
        assert!(!codex_user_theme_set(&config));
        // `theme` as a substring of another key is not a theme.
        std::fs::write(&config, "themes_dir = \"x\"\n").unwrap();
        assert!(!codex_user_theme_set(&config));
        std::fs::write(&config, "tui.themes_dir = \"x\"\n").unwrap();
        assert!(!codex_user_theme_set(&config));

        assert_eq!(codex_theme_name("light"), "catppuccin-latte");
        assert_eq!(codex_theme_name("dark"), "catppuccin-mocha");

        std::fs::remove_dir_all(&dir).ok();
    }

    /// The statusline gate reads the same user settings file as the theme
    /// gate: present objects come back whole (the settings writer wraps
    /// them), absent/null/garbage read as "none configured".
    #[test]
    fn claude_user_statusline_reads_real_files() {
        let dir = test_dir("statusline-gate");
        let settings = dir.join("settings.json");
        assert_eq!(claude_user_statusline(&settings), None); // absent file
        std::fs::write(&settings, r#"{"theme": "dark"}"#).unwrap();
        assert_eq!(claude_user_statusline(&settings), None);
        std::fs::write(&settings, r#"{"statusLine": null}"#).unwrap();
        assert_eq!(claude_user_statusline(&settings), None);
        std::fs::write(
            &settings,
            r#"{"statusLine": {"type": "command", "command": "my-status", "padding": 0}}"#,
        )
        .unwrap();
        assert_eq!(
            claude_user_statusline(&settings),
            Some(json!({"type": "command", "command": "my-status", "padding": 0}))
        );
        std::fs::write(&settings, "not json").unwrap();
        assert_eq!(claude_user_statusline(&settings), None);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn managed_paths() {
        let root = PathBuf::from("/home/u/.chimaera/agents");
        assert_eq!(
            managed_bin_dir(&root),
            PathBuf::from("/home/u/.chimaera/agents/bin")
        );
        assert!(is_managed(
            Path::new("/home/u/.chimaera/agents/bin/codex"),
            &root
        ));
        assert!(!is_managed(Path::new("/usr/local/bin/codex"), &root));
        assert!(!is_managed(Path::new("/home/u/.local/bin/claude"), &root));
    }
}

#[cfg(test)]
mod platform_tests {
    use super::*;

    /// Every agent of the catalog but the retired Gemini installs from the
    /// app on every platform, Windows included.
    #[test]
    fn every_catalog_agent_has_a_managed_install() {
        for kind in AgentKind::ALL {
            assert_eq!(
                install::supported(kind),
                kind != AgentKind::Gemini,
                "{kind:?}"
            );
        }
    }

    #[test]
    fn a_quote_in_a_path_never_ends_the_quoting_of_a_shim() {
        assert_eq!(sq("/home/u/.chimaera"), "'/home/u/.chimaera'");
        assert_eq!(sq("/home/o'brien"), r"'/home/o'\''brien'");
    }
}
