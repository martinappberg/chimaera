# Chimaera dev tasks. Install just: https://github.com/casey/just

default: check

# Build the web UI into web-ui/dist (required before release builds)
ui:
    cd web-ui && npm install && npm run build

# Lay out what the daemon's tests install and embed in plugins/dist-test: the
# test fixture, and the releases plugins/plugins.lock pins (downloaded once,
# verified against the lock). Tests only: the daemon itself carries no plugins.
plugins:
    bash scripts/build-plugins.sh

# Format, lint, test (the daemon workspace and the plugins workspace)
check: plugins
    cargo fmt --all --check
    cargo fmt --all --manifest-path plugins/Cargo.toml --check
    cargo fmt --all --manifest-path crates/chimaera-app/Cargo.toml --check
    cargo clippy --workspace --all-targets -- -D warnings
    cargo clippy --manifest-path plugins/Cargo.toml --all-targets -- -D warnings
    cargo test --workspace
    cargo test --manifest-path plugins/Cargo.toml
    # The Rust tests just rewrote the daemon↔UI wire fixtures (web-ui/src/lib/net/
    # fixtures/wire) from the current shapes; a dirty fixture is a contract change
    # nobody committed. CI runs the same tests in check mode instead.
    test -z "$(git status --porcelain -- web-ui/src/lib/net/fixtures/wire)" || { echo "wire fixtures changed: review the diff (a daemon↔UI contract change), run the web-ui tests, and commit web-ui/src/lib/net/fixtures/wire"; git status --short -- web-ui/src/lib/net/fixtures/wire; exit 1; }

# Windows compile check from a Mac/Linux box (no tests; CI's `windows` job is the
# real gate). One-time setup: `brew install mingw-w64` and
# `rustup target add x86_64-pc-windows-gnu`, then export
# CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc
win-check:
    cargo check --target x86_64-pc-windows-gnu --workspace --all-targets

fmt:
    cargo fmt --all
    cargo fmt --all --manifest-path plugins/Cargo.toml

# Live agent-protocol smoke tests against the real installed claude/codex
# binaries (needs auth + network, bills a few tiny turns). Run whenever
# chimaera-agent's protocol clients change or the CLIs update.
chat-smoke:
    cargo test -p chimaera-agent --test live -- --ignored --test-threads=1 --nocapture

# Real installed Claude Mod engine and local fixture; no model turns or billing.
# Complements, but does not replace, the complete chat-smoke compatibility gate.
chat-mods-smoke:
    cargo test -p chimaera-agent --test native_ui_live -- --ignored --nocapture

# CHIMAERA_TEST_AGY_ACP / CHIMAERA_TEST_GROK name official executables.
# Uses existing logins and disposable workspaces; includes billed turns.
chat-smoke-acp:
    cargo test -p chimaera-agent --test acp_live -- --ignored --test-threads=1 --nocapture

# CHIMAERA_TEST_CHROMIUM names a Chrome, Chromium or chrome-headless-shell executable.
# Drives the agent browser's Chromium engine against it; no network, no billing.
browser-smoke:
    test -n "${CHIMAERA_TEST_CHROMIUM:-}" || { echo "browser-smoke: set CHIMAERA_TEST_CHROMIUM to a Chrome, Chromium or chrome-headless-shell executable"; exit 1; }
    cargo test -p chimaera-server --lib agent_browser::chromium::live_tests -- --ignored --nocapture

# Run the daemon locally (foreground)
serve: ui
    cargo run -p chimaera -- serve

# Vite dev server with proxy to a running daemon
dev-ui:
    cd web-ui && npm run dev

# Native shell (standalone cargo workspace; Tauri stays out of the daemon
# workspace). Debug run + fmt/clippy, and the bundled .app/.dmg.
app-dev: ui plugins
    cd crates/chimaera-app && cargo run

# The full app on an ISOLATED state dir (its own daemon of this build + a free
# port, all under ~/.chimaera-dev-app/<worktree-key> — a short $HOME base so its
# unix sockets fit sun_path) so a dev build never touches your real ~/.chimaera
# — windows, saved hosts, sessions. Worktree-safe; runs alongside your real
# app. See the develop skill.
app-dev-isolated: ui plugins
    bash .claude/skills/develop/run-app-isolated.sh

app-check:
    cd crates/chimaera-app && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test

app-build:
    cd crates/chimaera-app && npm install && npx tauri build

# Developer ID + notarization, using this Mac's external signing config.
# Updater artifacts stay release-CI-only; verify the notarized app and plugins.
app-build-signed: plugins
    npm --prefix crates/chimaera-app ci
    bash scripts/build-macos-release.sh build --config '{"bundle":{"createUpdaterArtifacts":false}}'

# Static musl builds (requires cargo-zigbuild + zig)
release-linux: ui plugins
    cargo zigbuild --release --target x86_64-unknown-linux-musl -p chimaera
    cargo zigbuild --release --target aarch64-unknown-linux-musl -p chimaera

# Build deployable linux binaries into ~/.chimaera/dist, where `connect`
# (CLI and native shell) looks when auto-installing on a remote host.
dist: release-linux
    mkdir -p ~/.chimaera/dist
    cp target/x86_64-unknown-linux-musl/release/chimaera ~/.chimaera/dist/chimaera-x86_64-linux-musl
    cp target/aarch64-unknown-linux-musl/release/chimaera ~/.chimaera/dist/chimaera-aarch64-linux-musl
