//! Managed agent runtimes + theming shims (docs/design/README.md "Managed agent
//! runtimes" / "Agent theming + shell shims").
//!
//! Chimaera installs and updates the agent CLIs itself — credentials stay
//! entirely the user's (every CLI keeps auth in the user's HOME, and managed
//! binaries run as the user with their HOME + login-shell env). The daemon
//! composes a CURATED install script per agent (official artifact sources
//! only, checksums verified where the source publishes them, never sudo)
//! and spawns it as an ordinary kind-"shell" session, so the installer
//! streams into a visible pane: no silent execution.
//!
//! Layout: `~/.chimaera/agents/<agent>/<version>/bin/<agent>` with an atomic
//! per-agent symlink swap into `~/.chimaera/agents/bin/` (symlink to a fresh
//! name, then `mv -f` = rename(2) over the old link). Running sessions keep
//! their binary across updates; new spawns resolve the new link. A version
//! dir is not always just that one binary: codex ships a package whose
//! entrypoint needs its siblings, so the whole tree lands around its `bin/`
//! — and it is the TREE, not just the exec'd inode, that a running session
//! still needs (it spawns its code-mode host and bundled rg/zsh by path).
//! Cleanup keeps the activated package and defers while sessions hold shared
//! usage locks; older workspace daemons also prevent reclamation until closed.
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
//!   `~/.local/bin/{agent,cursor-agent}` links are deliberately not made.
//! - gemini: no curated install in phase 1 — gemini-cli genuinely needs a
//!   node runtime (DESIGN: phase 2). POST install returns an honest 400.
//!
//! Shims: `~/.chimaera/shims/{claude,codex,gemini,agy}` — tiny sh wrappers
//! prepended to a chimaera session's PATH via spawn env only. Agent spawns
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
use serde::Deserialize;
use serde_json::json;

use crate::agents::AgentKind;
use crate::launcher::managed_fallback;
use crate::AppState;

/// The managed bin dir: one symlink per installed agent, swapped atomically
/// on install/update. This is also detection's fallback when the login
/// shell misses.
pub(crate) fn managed_bin_dir(managed_root: &Path) -> PathBuf {
    managed_root.join("bin")
}

/// Prefer the shared install; retain access to an older workspace-only copy
/// until the user installs/updates the shared one. Never move a running package.
pub(crate) fn managed_bin_for(state: &AppState, bin: &str) -> PathBuf {
    let shared = managed_bin_dir(&state.managed_root);
    if managed_fallback(bin, &shared).is_none() {
        if let Some(legacy) = &state.legacy_managed_root {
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

/// The environment a spawn needs because Chimaera manages the binary it
/// runs. `managed` is detection's verdict (`AgentDetection::managed`), read
/// on the activation path: a leased, canonicalized path may not start with
/// a managed root that has a symlinked component. A user's own agy keeps
/// its updater: that install is theirs.
pub(crate) fn managed_agent_env(kind: AgentKind, managed: bool) -> Option<(String, String)> {
    (kind == AgentKind::Antigravity && managed).then(agy_no_self_update)
}

// --- curated install scripts -------------------------------------------------

/// Official artifact base URLs (see module docs for verification notes).
/// `agent_updates` probes the same endpoints for latest-version awareness.
pub(crate) const CLAUDE_DOWNLOAD_BASE: &str = "https://downloads.claude.ai/claude-code-releases";
const CODEX_RELEASE_BASE: &str = "https://github.com/openai/codex/releases/latest/download";
/// Pinned inside https://antigravity.google/cli/install.sh (fetched
/// 2026-07-06); serves `manifests/<platform>.json` with version/url/sha512.
pub(crate) const AGY_MANIFEST_BASE: &str =
    "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app";
/// The official Cursor CLI installer; its download URL names the release.
pub(crate) const CURSOR_INSTALLER: &str = "https://cursor.com/install";

/// Single-quote `s` for sh (`'` becomes `'\''`): every path interpolated
/// into a generated script or shim lands inside one of these — a quote in
/// the prefix must not terminate the quoting context.
pub(crate) fn sq(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Shared script prelude: strict mode, platform detection, and the helpers
/// every per-agent script uses. `root` is embedded through `sq` (it is the
/// daemon's own `~/.chimaera/agents`; no user input reaches it, but a home
/// directory may still carry a quote).
fn script_prelude(root: &Path, expected: Option<&str>) -> String {
    format!(
        r#"set -euo pipefail
root={root}
expected={expected}
# The release may have moved since the background check. Never silently
# activate a different release (or overwrite an older package in use).
check_release() {{
  if [ -n "$expected" ] && [ "$version" != "$expected" ]; then
    echo "chimaera: release changed since the update check" >&2
    exit 1
  fi
}}
# Use the same first numeric token as agent_updates::bare_version. Codex
# already reads the version from the staged executable itself.
check_candidate() {{
  if [ -n "$expected" ]; then
    reported="$("$1" --version | awk '
      NF && !seen {{
        seen=1
        for (i=1; i<=NF; i++) if ($i ~ /^[0-9]/) {{ print $i; break }}
      }}')"
    if [ "$reported" != "$expected" ]; then
      echo "chimaera: downloaded agent did not report the expected version" >&2
      exit 1
    fi
  fi
}}
# Retain one previous target per entrypoint for recovery. A fresh install
# has no previous link. Manual installs keep their existing cleanup policy.
remember() {{
  if [ -n "$expected" ] && [ -L "$root/bin/$1" ]; then
    ln -sfn "$(readlink "$root/bin/$1")" "$root/bin/.$1.previous"
  fi
}}
case "$(uname -s)" in Darwin) os=darwin ;; Linux) os=linux ;; *) echo "chimaera: unsupported OS $(uname -s)" >&2; exit 1 ;; esac
case "$(uname -m)" in x86_64|amd64) arch=x86_64 ;; arm64|aarch64) arch=aarch64 ;; *) echo "chimaera: unsupported architecture $(uname -m)" >&2; exit 1 ;; esac
musl=no
if [ "$os" = linux ]; then
  if [ -f /lib/libc.musl-x86_64.so.1 ] || [ -f /lib/libc.musl-aarch64.so.1 ] || ldd /bin/ls 2>&1 | grep -q musl; then musl=yes; fi
fi
sha256() {{ if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }}
sha512() {{ if command -v sha512sum >/dev/null 2>&1; then sha512sum "$1"; else shasum -a 512 "$1"; fi | cut -d' ' -f1; }}
# Atomic activation: symlink under a fresh name, then rename(2) over the old
# link — readers see the old or the new target, never a missing one.
swap() {{ # swap <agent> <version>
  mkdir -p "$root/bin"
  remember "$1"
  ln -sfn "../$1/$2/bin/$1" "$root/bin/.$1.new"
  mv -f "$root/bin/.$1.new" "$root/bin/$1"
}}
"#,
        root = sq(&root.display().to_string()),
        expected = sq(expected.unwrap_or_default()),
    )
}

/// The curated install/update script for one agent, or `None` when no
/// phase-1 managed install exists (gemini needs a node runtime). The daemon
/// composes this itself — never from the client — and every script ends by
/// printing the installed version through the swapped symlink.
pub(crate) fn install_script(kind: AgentKind, managed_root: &Path) -> Option<String> {
    update_script(kind, managed_root, None)
}

pub(crate) fn update_script(
    kind: AgentKind,
    managed_root: &Path,
    expected: Option<&str>,
) -> Option<String> {
    let prelude = script_prelude(managed_root, expected);
    let body = match kind {
        AgentKind::Claude => format!(
            r#"base='{base}'
echo "chimaera: installing Claude Code from $base into $root/claude"
case "$arch" in x86_64) carch=x64 ;; *) carch=arm64 ;; esac
platform="$os-$carch"
[ "$musl" = yes ] && platform="$os-$carch-musl"
version="$(curl -fsSL "$base/latest")"
# The version builds filesystem paths and echo lines: anything outside
# [0-9.A-Za-z-] (traversal, control bytes) is refused, unechoed.
case "$version" in
  *[!0-9.A-Za-z-]*|'') echo "chimaera: unexpected version string from $base/latest" >&2; exit 1 ;;
  [0-9]*.[0-9]*) ;;
  *) echo "chimaera: unexpected version '$version' from $base/latest" >&2; exit 1 ;;
esac
check_release
manifest="$(curl -fsSL "$base/$version/manifest.json")"
if [[ "$manifest" =~ \"$platform\"[^}}]*\"checksum\"[[:space:]]*:[[:space:]]*\"([a-f0-9]{{64}})\" ]]; then
  checksum="${{BASH_REMATCH[1]}}"
else
  echo "chimaera: no checksum for $platform in the release manifest" >&2; exit 1
fi
tmp="$(mktemp -d "${{TMPDIR:-/tmp}}/chimaera-claude.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
echo "chimaera: fetching claude $version ($platform)"
curl -fsSL -o "$tmp/claude" "$base/$version/$platform/claude"
actual="$(sha256 "$tmp/claude")"
if [ "$actual" != "$checksum" ]; then
  echo "chimaera: sha256 mismatch (expected $checksum, got $actual)" >&2; exit 1
fi
chmod +x "$tmp/claude"
dest="$root/claude/$version/bin"
mkdir -p "$dest"
mv -f "$tmp/claude" "$dest/claude"
check_candidate "$dest/claude"
swap claude "$version"
echo "chimaera: installed claude -> $root/bin/claude"
"$root/bin/claude" --version
"#,
            base = CLAUDE_DOWNLOAD_BASE,
        ),
        // The codex-package-<triple>.tar.gz variant, not the bare
        // codex-<triple>.tar.gz: only the package variant is covered by the
        // release's published codex-package_SHA256SUMS, and its bin/codex is
        // byte-identical to the bare binary (verified at rust-v0.142.5).
        //
        // The WHOLE package tree lands under the version dir, not just its
        // bin/codex entrypoint: codex resolves its companions relative to
        // its own executable. Extracting the entrypoint alone shipped a
        // codex whose code mode fails closed at runtime ("failed to spawn
        // code-mode host .../codex/0.152.0/bin/codex-code-mode-host: host
        // executable was not found" — field failure on 0.152.0), and whose
        // shell tooling has no bundled rg/zsh/bwrap to reach either
        // (codex-package.json declares both companion dirs).
        AgentKind::Codex => format!(
            r#"base='{base}'
case "$os" in darwin) triple="$arch-apple-darwin" ;; *) triple="$arch-unknown-linux-musl" ;; esac
echo "chimaera: installing Codex from $base into $root/codex"
tmp="$(mktemp -d "${{TMPDIR:-/tmp}}/chimaera-codex.XXXXXX")"
# The package extracts next to its destination rather than into $tmp, so
# activation is a rename(2) on one filesystem instead of a ~270 MB copy off
# a (commonly tmpfs or node-local) TMPDIR. Nothing can resolve the staging
# tree: no link points at it until the rename. Killing the install pane
# still reclaims it — the PTY engine kills with SIGHUP first so shells run
# their exit traps — and a SIGKILLed run is swept by the next install.
stage="$root/codex/.staging"
trap 'rm -rf "$tmp" "$stage" "$stage.old"' EXIT
curl -fsSL -o "$tmp/codex.tar.gz" "$base/codex-package-$triple.tar.gz"
curl -fsSL -o "$tmp/SHA256SUMS" "$base/codex-package_SHA256SUMS"
checksum="$(sed -n "s/^\([0-9a-f]\{{64\}}\)[[:space:]][[:space:]]*codex-package-$triple\.tar\.gz$/\1/p" "$tmp/SHA256SUMS")"
if [ -z "$checksum" ]; then
  echo "chimaera: no checksum for codex-package-$triple.tar.gz in codex-package_SHA256SUMS" >&2; exit 1
fi
actual="$(sha256 "$tmp/codex.tar.gz")"
if [ "$actual" != "$checksum" ]; then
  echo "chimaera: sha256 mismatch (expected $checksum, got $actual)" >&2; exit 1
fi
# One install per agent is enforced by the daemon (409), so the fixed
# staging names are unshared — reclaim whatever a SIGKILLed run stranded.
rm -rf "$stage" "$stage.old"
mkdir -p "$stage"
tar -xzf "$tmp/codex.tar.gz" -C "$stage"
chmod -R +x "$stage/bin"
version="$("$stage/bin/codex" --version | sed -n 's/^codex-cli //p')"
if [ -z "$version" ]; then echo "chimaera: could not read the codex version" >&2; exit 1; fi
# The version builds filesystem paths and echo lines: anything outside
# [0-9.A-Za-z-] (traversal, control bytes) is refused, unechoed.
case "$version" in
  *[!0-9.A-Za-z-]*|'') echo "chimaera: unexpected codex version string" >&2; exit 1 ;;
esac
check_release
# Every activation has its own tree, including a same-version repair. A
# running session can still open companions relative to its original binary.
package="$version-$(date +%s)-$$"
dest="$root/codex/$package"
mv "$stage" "$dest"
swap codex "$package"
echo "chimaera: installed codex -> $root/bin/codex"
"$root/bin/codex" --version
"#,
            base = CODEX_RELEASE_BASE,
        ),
        AgentKind::Antigravity => format!(
            r#"base='{base}'
export AGY_CLI_DISABLE_AUTO_UPDATE=true
echo "chimaera: installing the Antigravity CLI from $base into $root/agy"
case "$arch" in x86_64) garch=amd64 ;; *) garch=arm64 ;; esac
platform="${{os}}_${{garch}}"
[ "$musl" = yes ] && platform="${{platform}}_musl"
manifest="$(curl -fsSL "$base/manifests/$platform.json")"
jsonkey() {{ printf '%s\n' "$manifest" | sed -n 's/.*"'"$1"'"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n1; }}
version="$(jsonkey version)"
url="$(jsonkey url)"
sha="$(jsonkey sha512)"
if [ -z "$version" ] || [ -z "$url" ] || [ -z "$sha" ]; then
  echo "chimaera: could not parse the release manifest" >&2; exit 1
fi
# The version builds filesystem paths and echo lines: anything outside
# [0-9.A-Za-z-] (traversal, control bytes) is refused, unechoed.
case "$version" in
  *[!0-9.A-Za-z-]*|'') echo "chimaera: unexpected version string in the release manifest" >&2; exit 1 ;;
esac
check_release
tmp="$(mktemp -d "${{TMPDIR:-/tmp}}/chimaera-agy.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
echo "chimaera: fetching agy $version"
curl -fsSL -o "$tmp/agy.pkg" "$url"
actual="$(sha512 "$tmp/agy.pkg")"
if [ "$actual" != "$sha" ]; then
  echo "chimaera: sha512 mismatch (expected $sha, got $actual)" >&2; exit 1
fi
case "$url" in
  *.tar.gz*) tar -xzf "$tmp/agy.pkg" -C "$tmp" antigravity; bin="$tmp/antigravity" ;;
  *) bin="$tmp/agy.pkg" ;;
esac
chmod +x "$bin"
dest="$root/agy/$version/bin"
mkdir -p "$dest"
mv -f "$bin" "$dest/agy"
if [ "$os" = darwin ]; then xattr -d com.apple.quarantine "$dest/agy" 2>/dev/null || true; fi
check_candidate "$dest/agy"
# Google distributes chat as a separate runtime. Keep its companion harness
# beside the server and activate it only after the entire package is present.
if [ "$musl" = yes ]; then
  echo "chimaera: Google's chat runtime requires glibc; terminal remains available" >&2
else
  command -v unzip >/dev/null || {{ echo "chimaera: install unzip to finish Antigravity chat setup" >&2; exit 1; }}
  case "$os" in darwin) acp_os=macos ;; *) acp_os=linux ;; esac
  case "$arch" in aarch64) acp_arch=arm64 ;; *) acp_arch=x86_64 ;; esac
  acp_version='{acp_version}'
  curl -fsSL -o "$tmp/chat.zip" "https://dl.google.com/agy-extensions/releases/$acp_os/agy-acp-server-$acp_version-$os-$acp_arch.zip"
  mkdir -p "$tmp/chat"
  unzip -q "$tmp/chat.zip" -d "$tmp/chat"
  test -f "$tmp/chat/agy_acp_server.par"
  test -f "$tmp/chat/localharness_external"
  chmod +x "$tmp/chat/agy_acp_server.par" "$tmp/chat/localharness_external"
  acp_release="$acp_version-$(date +%s)-$$"
  mkdir -p "$root/agy/$version/chat" "$root/bin"
  mv "$tmp/chat" "$root/agy/$version/chat/$acp_release"
  remember agy-acp
  ln -sfn "../agy/$version/chat/$acp_release/agy_acp_server.par" "$root/bin/.agy-acp.new"
  mv -f "$root/bin/.agy-acp.new" "$root/bin/agy-acp"
fi
swap agy "$version"
echo "chimaera: installed agy -> $root/bin/agy"
echo "chimaera: (the official installer would now run 'agy install' to edit your shell config; chimaera skips that on purpose)"
"$root/bin/agy" --version
"#,
            base = AGY_MANIFEST_BASE,
            acp_version = chimaera_agent::acp::TESTED_AGY_VERSION,
        ),
        AgentKind::Cursor => format!(
            r#"installer='{installer}'
echo "chimaera: reading the current Cursor CLI release from $installer"
script="$(curl -fsSL "$installer")"
version="$(printf '%s\n' "$script" | sed -n 's|.*downloads\.cursor\.com/lab/\([^/"]*\)/.*|\1|p' | head -n1)"
# The version builds filesystem paths and echo lines: anything outside
# [0-9.A-Za-z-] (traversal, control bytes) is refused, unechoed.
case "$version" in
  *[!0-9.A-Za-z-]*|'') echo "chimaera: unexpected Cursor CLI version in the installer" >&2; exit 1 ;;
  [0-9]*.[0-9]*) ;;
  *) echo "chimaera: invalid Cursor CLI release version" >&2; exit 1 ;;
esac
case "$arch" in x86_64) carch=x64 ;; *) carch=arm64 ;; esac
check_release
url="https://downloads.cursor.com/lab/$version/$os/$carch/agent-cli-package.tar.gz"
tmp="$(mktemp -d "${{TMPDIR:-/tmp}}/chimaera-cursor.XXXXXX")"
# Extract beside the destination so activation is one rename(2), as codex.
stage="$root/cursor/.staging"
trap 'rm -rf "$tmp" "$stage"' EXIT
echo "chimaera: fetching Cursor CLI $version ($os/$carch)"
curl -fsSL -o "$tmp/cursor.tar.gz" "$url"
rm -rf "$stage"
mkdir -p "$stage"
tar --strip-components=1 -xzf "$tmp/cursor.tar.gz" -C "$stage"
if [ ! -x "$stage/cursor-agent" ]; then echo "chimaera: the Cursor CLI package has no cursor-agent entrypoint" >&2; exit 1; fi
mkdir -p "$stage/bin"
ln -sfn ../cursor-agent "$stage/bin/cursor"
# A same-version repair gets its own tree: a running session keeps opening
# the package's node and native modules by path.
package="$version-$(date +%s)-$$"
mv "$stage" "$root/cursor/$package"
check_candidate "$root/cursor/$package/bin/cursor"
swap cursor "$package"
echo "chimaera: installed the Cursor CLI -> $root/bin/cursor"
echo "chimaera: (the official installer would also link agent and cursor-agent into your home; chimaera skips that on purpose)"
"$root/bin/cursor" --version
"#,
            installer = CURSOR_INSTALLER,
        ),
        // Retained for existing records, retired from the new-agent catalog.
        AgentKind::Gemini => return None,
        AgentKind::Grok => r#"base='https://x.ai/cli'
version="$(curl -fsSL "$base/stable")"
case "$version" in
  *[!0-9.A-Za-z-]*|'') echo "chimaera: unexpected Grok version" >&2; exit 1 ;;
  [0-9]*.[0-9]*) ;;
  *) echo "chimaera: invalid Grok release version" >&2; exit 1 ;;
esac
check_release
if [ "$musl" = yes ]; then echo "chimaera: Grok requires glibc on Linux" >&2; exit 1; fi
case "$os" in darwin) grok_os=macos ;; *) grok_os=linux ;; esac
tmp="$(mktemp -d "${TMPDIR:-/tmp}/chimaera-grok.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
echo "chimaera: installing Grok Build $version from $base"
curl -fsSL -o "$tmp/grok.gz" "$base/grok-$version-$grok_os-$arch.gz"
gzip -dc "$tmp/grok.gz" > "$tmp/grok"
chmod +x "$tmp/grok"
dest="$root/grok/$version/bin"
mkdir -p "$dest"
mv -f "$tmp/grok" "$dest/grok"
check_candidate "$dest/grok"
swap grok "$version"
"$root/bin/grok" --version
"#
        .to_string(),
    };
    Some(format!("{prelude}{body}"))
}

// --- POST /api/v1/agents/{id}/install ----------------------------------------

#[derive(Deserialize)]
pub(crate) struct InstallBody {
    workspace_id: String,
}

/// How long an install reservation stays authoritative without a visible
/// session: `start_install` inserts it before `SessionManager::spawn`
/// registers the session, so inside this window "no live session" proves
/// nothing — a same-agent POST must 409, not overwrite.
pub(crate) const INSTALL_RESERVATION_GRACE: std::time::Duration =
    std::time::Duration::from_secs(10);

/// POST /api/v1/agents/{id}/install — spawn the curated install/update
/// command as an ordinary kind-"shell" session in the given workspace, so
/// installer output streams into a normal pane. 200 `{"session_id"}`;
/// 404 unknown agent id or workspace; 409 while an install session for the
/// same agent is still running; 400 for agents with no curated install
/// (gemini, phase 2).
pub(crate) async fn install_agent(
    State(state): State<Arc<AppState>>,
    UrlPath(id): UrlPath<String>,
    Json(body): Json<InstallBody>,
) -> Response {
    let Some(kind) = AgentKind::parse(&id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": format!("unknown agent {id:?}")})),
        )
            .into_response();
    };
    let Some(workspace) = crate::lock(&state.workspaces).get(&body.workspace_id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": format!("unknown workspace {}", body.workspace_id)})),
        )
            .into_response();
    };
    let Some(script) = install_script(kind, &state.managed_root) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": format!(
                "Chimaera no longer installs {}. Choose Antigravity for new Google conversations, \
                 or manage your existing installation with `{}`",
                kind.product_name(),
                crate::launcher::install_command(kind),
            )})),
        )
            .into_response();
    };
    match start_install(&state, kind, &workspace, "install", script).await {
        Ok(session_id) => Json(json!({"session_id": session_id})).into_response(),
        Err(response) => *response,
    }
}

// --- POST /api/v1/agents/{id}/update ------------------------------------------

/// POST /api/v1/agents/{id}/update — bring a chimaera-MANAGED binary to the
/// latest release: the curated install script already fetches latest and
/// atomically re-swaps the symlink, so an update is the same script under a
/// session honestly named "update <agent>". Managed only — chimaera never
/// touches a binary it doesn't own; the UI shows a personal install's newer
/// release as information, not an action. 404 unknown agent id or workspace;
/// 400 when the resolved binary isn't chimaera-managed (or none is
/// installed); 409 while an install/update session for the same agent runs.
pub(crate) async fn update_agent(
    State(state): State<Arc<AppState>>,
    UrlPath(id): UrlPath<String>,
    Json(body): Json<InstallBody>,
) -> Response {
    let Some(kind) = AgentKind::parse(&id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": format!("unknown agent {id:?}")})),
        )
            .into_response();
    };
    // Cached detection (mtime-validated): the gate is what a spawn would
    // actually run, so a personal install shadowing a managed copy reads —
    // and refuses — as "yours".
    let detection = crate::launcher::detect(&state, kind, false).await;
    let managed_path = match &detection.path {
        Ok(path) if detection.managed => path.display().to_string(),
        Ok(path) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": format!(
                    "{} resolves to your own install ({}) — chimaera only updates binaries \
                     it manages under ~/.chimaera/agents",
                    kind.product_name(),
                    path.display(),
                )})),
            )
                .into_response();
        }
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": format!(
                    "{} is not installed — install it first",
                    kind.product_name(),
                )})),
            )
                .into_response();
        }
    };
    let Some(workspace) = crate::lock(&state.workspaces).get(&body.workspace_id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": format!("unknown workspace {}", body.workspace_id)})),
        )
            .into_response();
    };
    let Some(script) = install_script(kind, &state.managed_root) else {
        // Unreachable through the UI (nothing managed exists without a
        // curated script), but a hand-placed binary under the managed
        // prefix gets the honest answer.
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": format!(
                "no curated update exists for {}",
                kind.product_name(),
            )})),
        )
            .into_response();
    };
    // The swap is atomic and running agents keep their exec'd inode — say so
    // up front, in the pane, where the person watching the update is. The
    // whole message goes through sq: managed_path derives from the home
    // directory, which may carry a quote (the module-wide interpolation rule).
    let script = format!(
        "echo {}\n{script}",
        sq(&format!(
            "chimaera: updating {} in place ({}) — running sessions keep the old build until relaunched",
            kind.product_name(),
            managed_path,
        )),
    );
    match start_install(&state, kind, &workspace, "update", script).await {
        Ok(session_id) => Json(json!({"session_id": session_id})).into_response(),
        Err(response) => *response,
    }
}

/// Spawn one install/update session (kind "shell", pinned name
/// "`<action>` `<agent>`", standard session env) and its exit watcher.
/// `Err` carries the ready-made 409/500 response (boxed: a `Response` is
/// bulky next to the id). Factored from the handlers so tests can drive the
/// session mechanics with a stub script instead of the real (network-bound)
/// curated one.
pub(crate) async fn start_install(
    state: &Arc<AppState>,
    kind: AgentKind,
    workspace: &crate::workspaces::Workspace,
    action: &str,
    script: String,
) -> Result<String, Box<Response>> {
    let session_id = crate::agents::fresh_session_id();
    {
        // One install session per agent: replace only stale entries. Stale
        // means no live session AND older than the reservation grace — the
        // session is registered only after spawn, so a fresh reservation
        // with no visible session is a spawn in flight, not a leftover.
        let mut installs = crate::lock(&state.installs);
        if let Some((existing, reserved)) = installs.get(&kind) {
            if state.sessions.get(existing).is_some()
                || reserved.elapsed() < INSTALL_RESERVATION_GRACE
            {
                return Err(Box::new(
                    (
                        StatusCode::CONFLICT,
                        Json(json!({
                            "error": format!(
                                "an install or update session for {} is already running",
                                kind.product_name()
                            ),
                            "session_id": existing,
                        })),
                    )
                        .into_response(),
                ));
            }
        }
        installs.insert(kind, (session_id.clone(), std::time::Instant::now()));
    }

    let install_lock = match lock_install(&state.managed_root, kind).await {
        Ok(lock) => lock,
        Err(response) => {
            let mut installs = crate::lock(&state.installs);
            if installs.get(&kind).map(|(sid, _)| sid.as_str()) == Some(session_id.as_str()) {
                installs.remove(&kind);
            }
            return Err(response);
        }
    };

    prune_install_versions(state.managed_root.clone(), kind).await;

    // Installer sessions run a chimaera-authored script — never a user
    // prelude (None), and inherited prelude vars are scrubbed like
    // everywhere else.
    let env = crate::api::session_env(state, &session_id, "dark", None);
    let env_remove = crate::api::spawn_env_remove(&env);
    let opts = chimaera_pty::SpawnOpts {
        cwd: workspace.root.clone(),
        // Pinned name: the pane reads as what it is on every surface.
        name: Some(format!("{action} {}", kind.as_str())),
        cols: 80,
        rows: 24,
        command: Some(vec!["/bin/bash".to_string(), "-c".to_string(), script]),
        id: Some(session_id.clone()),
        env,
        env_remove,
        scrollback: crate::lock(&state.settings).scrollback_lines(),
    };
    match state.sessions.spawn(opts) {
        Ok(info) => {
            crate::lock(&state.session_workspaces).insert(info.id.clone(), workspace.id.clone());
            spawn_install_watch(state.clone(), kind, info.id.clone(), install_lock);
            state.changes.notify_waiters();
            Ok(info.id)
        }
        Err(err) => {
            // Clear only this call's own reservation: a concurrent caller
            // may have legitimately reclaimed the slot already.
            let mut installs = crate::lock(&state.installs);
            if installs.get(&kind).map(|(sid, _)| sid.as_str()) == Some(session_id.as_str()) {
                installs.remove(&kind);
            }
            drop(installs);
            tracing::error!(%err, "failed to spawn install session");
            Err(Box::new(
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"error": err.to_string()})),
                )
                    .into_response(),
            ))
        }
    }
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

#[derive(Clone, serde::Serialize)]
pub(crate) struct InstallResult {
    session_id: String,
    exit_status: Option<i32>,
}

/// One shared catalog shape for Settings and future extension-provided agents.
/// PTY rows disappear at exit, so clients must not infer success from absence.
pub(crate) fn installation_status(state: &AppState, kind: AgentKind) -> Option<serde_json::Value> {
    if let Some((id, _)) = crate::lock(&state.installs).get(&kind) {
        return Some(json!({"session_id": id, "running": true}));
    }
    crate::lock(&state.install_results).get(&kind).map(|result| {
        json!({"session_id": result.session_id, "running": false, "exit_status": result.exit_status})
    })
}

/// Watch an install session; when it ends, re-detect that agent (bypassing
/// the daemon-lifetime cache) and regenerate the shims so the next spawn —
/// and the open popover, via the change notification — sees the new binary.
fn spawn_install_watch(
    state: Arc<AppState>,
    kind: AgentKind,
    session_id: String,
    install_lock: InstallLock,
) {
    tokio::spawn(async move {
        while state.sessions.get(&session_id).is_some() {
            tokio::time::sleep(crate::agents::poll_interval()).await;
        }
        let exit_status = state
            .sessions
            .last_words(&session_id)
            .and_then(|w| w.info.exit_status);
        if exit_status == Some(0) {
            prune_install_versions(state.managed_root.clone(), kind).await;
        }
        drop(install_lock);
        let detection = crate::launcher::detect(&state, kind, true).await;
        tracing::info!(
            agent = kind.as_str(),
            installed = detection.path.is_ok(),
            "re-detected agent after install session ended"
        );
        // A managed install just landed — a shim for it should now exist.
        regenerate_shims(&state);
        // Clear only this watcher's own session: a stale-slot reclaim may
        // have installed a newer reservation under the same agent.
        let mut installs = crate::lock(&state.installs);
        if installs.get(&kind).map(|(sid, _)| sid.as_str()) == Some(session_id.as_str()) {
            crate::lock(&state.install_results).insert(
                kind,
                InstallResult {
                    session_id: session_id.clone(),
                    exit_status,
                },
            );
            installs.remove(&kind);
        }
        drop(installs);
        state.changes.notify_waiters();
    });
}

// --- DELETE /api/v1/agents/{id}/install --------------------------------------

/// Remove a directory tree, treating "already gone" as success.
fn remove_dir_if_exists(path: &Path) -> anyhow::Result<()> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("failed to remove {}", path.display())),
    }
}

/// DELETE /api/v1/agents/{id}/install — uninstall a chimaera-MANAGED agent: the
/// active symlink plus its version tree under `~/.chimaera/agents`. Only ever
/// touches chimaera's own prefix — the user's own install (and its auth in
/// `$HOME`) is never touched. Usage leases protect companions a running agent
/// resolves by path later, including sessions in other workspace daemons.
/// 404 unknown id; 409 while an install or a session using the package is
/// in flight; 200 `{"removed": bool}` otherwise (`false` = nothing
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
    // Never yank files from under a running install of the same agent.
    {
        let installs = crate::lock(&state.installs);
        if let Some((existing, reserved)) = installs.get(&kind) {
            if state.sessions.get(existing).is_some()
                || reserved.elapsed() < INSTALL_RESERVATION_GRACE
            {
                return (
                    StatusCode::CONFLICT,
                    Json(json!({"error": format!(
                        "an install session for {} is running", kind.product_name()
                    )})),
                )
                    .into_response();
            }
        }
    }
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
        let mut removed = false;
        for root in roots {
            let bin = managed_bin_dir(&root);
            if managed_fallback(kind.as_str(), &bin).is_none() {
                continue;
            }
            remove_if_exists(&bin.join(kind.as_str()))?;
            remove_if_exists(&bin.join(format!(".{}.previous", kind.as_str())))?;
            if kind == AgentKind::Antigravity {
                remove_if_exists(&bin.join(".agy-acp.previous"))?;
                remove_if_exists(&bin.join("agy-acp"))?;
            }
            remove_dir_if_exists(&root.join(kind.as_str()))?;
            removed = true;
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
    [
        workspace_root.join(".claude/settings.local.json"),
        workspace_root.join(".claude/settings.json"),
        user_settings_path.to_path_buf(),
    ]
    .iter()
    .find_map(|p| claude_user_statusline(p))
}

/// The two claude settings gates a chat/TUI spawn needs — theme-set and the
/// resolved statusline — batched under ONE `spawn_blocking` hop off the async
/// reactor. Each gate does small synchronous `read_to_string`s
/// (`claude_user_theme_set` + `claude_statusline_config`), and the spawn
/// paths that call them run on Tokio workers; on an NFS/Lustre home a slow or
/// dead mount would otherwise pin a worker mid-spawn (daemon rule: no blocking
/// fs on the reactor). Returns `(theme_set, statusline)`; a join failure
/// during runtime shutdown degrades to `(false, None)` — no theme injection,
/// no statusline passthrough — rather than panicking.
pub(crate) async fn claude_settings_gates(
    user_settings_path: &Path,
    workspace_root: &Path,
) -> (bool, Option<serde_json::Value>) {
    let user = user_settings_path.to_path_buf();
    let root = workspace_root.to_path_buf();
    tokio::task::spawn_blocking(move || {
        (
            claude_user_theme_set(&user),
            claude_statusline_config(&user, &root),
        )
    })
    .await
    .unwrap_or((false, None))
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
pub(crate) fn regenerate_shims(state: &AppState) {
    let explicit = explicit_agent_paths(state);
    if let Err(err) = write_shims_for(
        &state.shims_dir,
        |kind| managed_bin_for(state, kind.as_str()),
        &explicit,
    ) {
        tracing::warn!(%err, "failed to regenerate shims");
    }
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
#[cfg(test)]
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
    use std::os::unix::fs::PermissionsExt;

    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, contents).with_context(|| format!("failed to write {}", tmp.display()))?;
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode))
        .with_context(|| format!("failed to chmod {}", tmp.display()))?;
    std::fs::rename(&tmp, path)
        .with_context(|| format!("failed to move {} into place", tmp.display()))?;
    Ok(())
}

/// One shim: resolve the real binary (an explicit `agents.<kind>.path` wins,
/// then the user's own install — with the shim dir stripped from PATH so the
/// shim never finds itself — then a chimaera-managed install), then exec with
/// the scheme-matched theme when inside a chimaera session.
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
    // regular file (`AGY_NO_SELF_UPDATE`); a user's own agy keeps it.
    let fallback = if kind == AgentKind::Antigravity {
        let (name, value) = AGY_NO_SELF_UPDATE;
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
        AgentKind::Gemini | AgentKind::Antigravity | AgentKind::Grok | AgentKind::Cursor => {
            "exec \"$real\" \"$@\"\n".to_string()
        }
    };
    match kind {
        AgentKind::Antigravity => format!("{resolve}{agy_guard}{fallback}{exec}"),
        _ => format!("{resolve}{fallback}{exec}"),
    }
}

#[cfg(test)]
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
    fn install_scripts_are_curated_and_safe() {
        let root = PathBuf::from("/home/u/.chimaera/agents");
        for kind in AgentKind::ALL {
            let script = install_script(kind, &root).expect("curated install");
            // Strict mode, official HTTPS sources only, never sudo.
            assert!(script.starts_with("set -euo pipefail"), "{kind:?}");
            assert!(!script.contains("sudo"), "{kind:?}");
            assert!(!script.contains("http://"), "{kind:?}");
            // Installs land under <root>/<agent>/<version>/bin and activate
            // via the atomic symlink swap into <root>/bin.
            assert!(script.contains("root='/home/u/.chimaera/agents'"));
            assert!(script.contains("mv -f \"$root/bin/.$1.new\" \"$root/bin/$1\""));
            let agent = kind.as_str();
            assert!(
                script.contains(&format!(
                    "swap {agent} \"${}\"",
                    if matches!(kind, AgentKind::Codex | AgentKind::Cursor) {
                        "package"
                    } else {
                        "version"
                    }
                )),
                "{kind:?}"
            );
            // Ends by printing the installed version through the new link.
            assert!(
                script
                    .trim_end()
                    .ends_with(&format!("\"$root/bin/{agent}\" --version")),
                "{kind:?}"
            );
            // Every script whitelists the version charset before the value
            // reaches a path or an echo (traversal, terminal escapes).
            assert!(
                script.contains("*[!0-9.A-Za-z-]*|'')"),
                "{kind:?} gates the version charset"
            );
            // Downloads land in a mktemp dir removed on any exit, so a
            // mid-transfer death leaves no partials under the prefix.
            // Codex unpacks beside its destination instead (a rename, not a
            // cross-device copy of the package) — the same trap sweeps it.
            assert!(
                script.contains(r#"trap 'rm -rf "$tmp"' EXIT"#)
                    || script.contains(r#"trap 'rm -rf "$tmp" "$stage" "$stage.old"' EXIT"#)
                    || script.contains(r#"trap 'rm -rf "$tmp" "$stage"' EXIT"#),
                "{kind:?} cleans up what it staged"
            );
        }

        let claude = install_script(AgentKind::Claude, &root).unwrap();
        assert!(claude.contains(CLAUDE_DOWNLOAD_BASE));
        assert!(
            claude.contains("sha256"),
            "claude verifies the manifest checksum"
        );
        let codex = install_script(AgentKind::Codex, &root).unwrap();
        assert!(codex.contains("https://github.com/openai/codex/releases/latest/download"));
        // The package tarball variant: the one the release publishes
        // checksums for; its sha256 is verified against its SUMS line.
        assert!(codex.contains("codex-package-$triple.tar.gz"));
        assert!(codex.contains("codex-package_SHA256SUMS"));
        assert!(
            codex.contains(r#"if [ "$actual" != "$checksum" ]"#),
            "codex verifies the tarball against the published checksum"
        );
        // The package unpacks WHOLE: codex spawns bin/codex-code-mode-host
        // from beside its own executable, so an entrypoint-only extraction
        // ships a codex whose code mode fails closed.
        assert!(codex.contains(r#"tar -xzf "$tmp/codex.tar.gz" -C "$stage""#));
        assert!(
            !codex.contains(r#"-C "$tmp" bin/codex"#),
            "codex extracts the package, not the entrypoint alone"
        );
        // Activation renames the staged tree in; reinstalling the version
        // already on disk (the repair path) never rm -rf's a live one.
        assert!(codex.contains(r#"package="$version-$(date +%s)-$$""#));
        assert!(!codex.contains(r#"mv -f "$dest""#));
        assert!(codex.contains(r#"mv "$stage" "$dest""#));
        // Cursor: the release named by the official installer, the whole
        // package (node + modules) as the version dir, `bin/cursor` linking
        // its entrypoint; the user's ~/.local/bin is never touched.
        let cursor = install_script(AgentKind::Cursor, &root).unwrap();
        assert!(cursor.contains(CURSOR_INSTALLER));
        assert!(cursor.contains(
            "https://downloads.cursor.com/lab/$version/$os/$carch/agent-cli-package.tar.gz"
        ));
        assert!(
            cursor.contains(r#"tar --strip-components=1 -xzf "$tmp/cursor.tar.gz" -C "$stage""#)
        );
        assert!(cursor.contains(r#"ln -sfn ../cursor-agent "$stage/bin/cursor""#));
        assert!(!cursor.contains(".local/bin/"));
        let agy = install_script(AgentKind::Antigravity, &root).unwrap();
        assert!(agy.contains(AGY_MANIFEST_BASE));
        assert!(agy.contains("sha512"), "agy verifies the manifest checksum");
        assert!(
            agy.contains("chimaera skips that on purpose"),
            "the skipped `agy install` dotfile handoff is disclosed in the pane"
        );

        // gemini: honestly no curated install (needs a node runtime).
        assert!(install_script(AgentKind::Gemini, &root).is_none());
    }

    #[test]
    fn automatic_updates_verify_the_candidate_before_activation() {
        let dir = test_dir("update-candidate");
        let candidate = dir.join("claude");
        let script = format!(
            "{}check_candidate \"$root/claude\"",
            script_prelude(&dir, Some("2.1.201"))
        );
        for (version, code, accepted) in [
            ("2.1.201 (Claude Code)", 0, true),
            ("2.1.200 (Claude Code)", 0, false),
            ("2.1.201 (Claude Code)", 1, false),
            ("", 0, false),
        ] {
            write_exec(
                &candidate,
                &format!("#!/bin/sh\necho '{version}'\nexit {code}\n"),
            );
            let out = std::process::Command::new("/bin/bash")
                .args(["-c", &script])
                .output()
                .unwrap();
            assert_eq!(out.status.success(), accepted, "{version} exit {code}");
        }
    }

    /// The curated codex script, run for real against a stubbed release.
    /// The field failure it guards: extracting only `bin/codex` left codex
    /// unable to spawn its `bin/codex-code-mode-host` sibling, so code mode
    /// failed closed at runtime. Pass 2 is the repair path — reinstalling
    /// the version already on disk must land the same complete tree.
    #[test]
    fn codex_install_lands_the_whole_package() {
        let dir = test_dir("codex-install");
        let root = dir.join("agents");

        // A miniature package with the real 0.152.0 layout.
        let pkg = dir.join("pkg");
        std::fs::create_dir_all(pkg.join("bin")).unwrap();
        std::fs::create_dir_all(pkg.join("codex-path")).unwrap();
        std::fs::create_dir_all(pkg.join("codex-resources/zsh/bin")).unwrap();
        write_exec(&pkg.join("bin/codex-code-mode-host"), "#!/bin/sh\nexit 0\n");
        write_exec(&pkg.join("codex-path/rg"), "#!/bin/sh\nexit 0\n");
        write_exec(
            &pkg.join("codex-resources/zsh/bin/zsh"),
            "#!/bin/sh\nexit 0\n",
        );
        std::fs::write(
            pkg.join("codex-package.json"),
            r#"{"layoutVersion":1,"entrypoint":"bin/codex"}"#,
        )
        .unwrap();
        let tarball = dir.join("codex-package.tar.gz");
        // Re-pack the fixture with the version its `codex --version` reports,
        // so the release can be rolled forward mid-test.
        let pack = |version: &str| {
            write_exec(
                &pkg.join("bin/codex"),
                &format!("#!/bin/sh\necho 'codex-cli {version}'\n"),
            );
            let packed = std::process::Command::new("tar")
                .arg("-czf")
                .arg(&tarball)
                .arg("-C")
                .arg(&pkg)
                .args(["bin", "codex-path", "codex-resources", "codex-package.json"])
                .status()
                .unwrap();
            assert!(packed.success(), "packed the fixture package");
        };
        pack("9.9.9");

        // A `curl` that serves that tarball for whatever triple this host
        // asks for, plus a SUMS file digested the way the script verifies.
        let stub_bin = dir.join("stub-bin");
        std::fs::create_dir_all(&stub_bin).unwrap();
        write_exec(
            &stub_bin.join("curl"),
            &format!(
                r#"#!/bin/bash
out=''; url=''
while [ $# -gt 0 ]; do
  case "$1" in
    -o) out="$2"; shift 2 ;;
    -*) shift ;;
    *) url="$1"; shift ;;
  esac
done
digest() {{ if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }}
case "${{url##*/}}" in
  codex-package_SHA256SUMS)
    d="$(digest {tarball})"
    : > "$out"
    for t in aarch64-apple-darwin x86_64-apple-darwin aarch64-unknown-linux-musl x86_64-unknown-linux-musl; do
      printf '%s  codex-package-%s.tar.gz\n' "$d" "$t" >> "$out"
    done
    ;;
  *) cp {tarball} "$out" ;;
esac
"#,
                tarball = sq(&tarball.display().to_string()),
            ),
        );

        // Installer sessions are spawned as `/bin/bash -c <script>`.
        let script = install_script(AgentKind::Codex, &root).expect("curated install");
        let path = format!(
            "{}:{}",
            stub_bin.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let install = |pass: &str| {
            let out = std::process::Command::new("/bin/bash")
                .args(["-c", &script])
                .env("PATH", &path)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{pass}: {}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr),
            );
        };
        // Every file the package declares, not just the entrypoint.
        let assert_complete = |version: &str, pass: &str| {
            let version_dir = root.join("codex").join(version);
            assert!(version_dir.join("bin/codex").exists(), "{pass}");
            assert!(
                version_dir.join("bin/codex-code-mode-host").exists(),
                "{pass}: the code-mode host ships beside the entrypoint"
            );
            assert!(version_dir.join("codex-path/rg").exists(), "{pass}");
            assert!(
                version_dir.join("codex-resources/zsh/bin/zsh").exists(),
                "{pass}"
            );
            assert!(version_dir.join("codex-package.json").exists(), "{pass}");
        };
        // Activated through the managed symlink, nothing staged left behind.
        let assert_activated = |version: &str, pass: &str| {
            assert_eq!(
                managed_fallback("codex", &managed_bin_dir(&root)),
                Some(root.join("bin/codex")),
                "{pass}"
            );
            let target = std::fs::read_link(root.join("bin/codex")).unwrap();
            assert!(
                target
                    .to_string_lossy()
                    .starts_with(&format!("../codex/{version}-")),
                "{pass}"
            );
            assert!(!root.join("codex/.staging").exists(), "{pass}");
            assert!(!root.join("codex/.staging.old").exists(), "{pass}");
        };

        let activated = || {
            root.join("bin/codex")
                .canonicalize()
                .unwrap()
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        };
        install("fresh install");
        let first = activated();
        assert_complete(&first, "fresh install");
        assert_activated("9.9.9", "fresh install");

        // Keep a marker and inode at the original path: repair must leave a
        // running session's package untouched, not just reconstruct its files.
        let companion = root
            .join("codex")
            .join(&first)
            .join("bin/codex-code-mode-host");
        std::fs::write(&companion, "running-session companion").unwrap();
        install("same-version reinstall");
        let repaired = activated();
        assert_ne!(first, repaired);
        assert_complete(&repaired, "same-version reinstall");
        assert_activated("9.9.9", "same-version reinstall");
        assert_eq!(
            std::fs::read_to_string(&companion).unwrap(),
            "running-session companion"
        );

        pack("9.9.10");
        let automatic = |expected: &str| {
            let script = update_script(AgentKind::Codex, &root, Some(expected)).unwrap();
            std::process::Command::new("/bin/bash")
                .args(["-c", &script])
                .env("PATH", &path)
                .output()
                .unwrap()
        };
        assert!(!automatic("9.9.11").status.success(), "release moved");
        assert_eq!(activated(), repaired);
        assert!(automatic("9.9.10").status.success());
        assert_complete(&activated(), "upgrade");
        assert_activated("9.9.10", "upgrade");
        assert_complete(&first, "upgrade keeps the original tree");
        assert_complete(&repaired, "upgrade keeps the repaired tree");

        let upgraded = activated();
        crate::runtime_retention::prune_locked(&root, AgentKind::Codex).unwrap();
        assert_complete(&repaired, "previous survives cleanup");
        assert!(!root.join("codex").join(&first).exists());
        pack("9.9.11");
        assert!(automatic("9.9.11").status.success());
        crate::runtime_retention::prune_locked(&root, AgentKind::Codex).unwrap();
        assert_complete(&upgraded, "one backup rotates at the next update");
        assert!(!root.join("codex").join(&repaired).exists());

        std::fs::remove_dir_all(&dir).ok();
    }

    /// The version charset gate, executed as real sh against the hostile
    /// shapes it exists for: path traversal out of the managed root,
    /// terminal escape bytes, newlines, whitespace.
    #[test]
    fn version_whitelist_rejects_hostile_strings() {
        let gate = r#"case "$1" in *[!0-9.A-Za-z-]*|'') exit 1 ;; esac; exit 0"#;
        let ok = |v: &str| {
            std::process::Command::new("/bin/sh")
                .args(["-c", gate, "sh", v])
                .status()
                .unwrap()
                .success()
        };
        assert!(ok("2.1.202"));
        assert!(ok("0.142.5"));
        assert!(ok("1.0.16-beta"));
        assert!(!ok(""));
        assert!(!ok("2.1/../../../x"));
        assert!(!ok("2.1\u{1b}[31m"));
        assert!(!ok("2.1\nrm -rf /"));
        assert!(!ok("2.1 202"));
        assert!(!ok("$(id)"));
    }

    /// A quote in the install prefix cannot terminate the scripts' quoting
    /// contexts: every interpolated path goes through sq.
    #[test]
    fn quoted_prefix_survives_script_interpolation() {
        let root = PathBuf::from("/home/o'brien/.chimaera/agents");
        for kind in AgentKind::ALL {
            let script = install_script(kind, &root).expect("curated install");
            assert!(
                script.contains(r#"root='/home/o'\''brien/.chimaera/agents'"#),
                "{kind:?}"
            );
        }
        assert_eq!(sq("plain"), "'plain'");
        assert_eq!(sq("o'brien"), r#"'o'\''brien'"#);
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
