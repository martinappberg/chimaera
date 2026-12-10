#!/usr/bin/env bash
#
# Run THIS worktree's full Tauri app (the native shell) against an ISOLATED
# state dir, so a dev build never touches your real ~/.chimaera — its windows,
# saved hosts, sessions, or the manifest/port a running app owns. The app spawns
# its OWN daemon of THIS worktree's build on a free port, all under
# CHIMAERA_HOME, so you exercise the full binary end to end — the native
# clipboard command, the reauth overlay, the daemon changes — in isolation,
# alongside your real app.
#
# The app's shell state, its daemon's state, and (over ssh) the spawned shells
# all inherit CHIMAERA_HOME, so nothing lands in the shared ~/.chimaera. The real
# $HOME is untouched, so ~/.claude auth still works. State lives under
# ~/.chimaera-dev-app/<worktree-key> (a short $HOME base — see below). Mirrors
# serve-isolated.sh, for the app instead of the bare daemon. See the develop
# skill.
set -euo pipefail

ROOT="$(git -C "$(dirname "${BASH_SOURCE[0]}")" rev-parse --show-toplevel)"
# Worktrees conventionally share the same final directory name (`chimaera`), so
# basename alone is not an identity. A stable checksum of the absolute root
# keeps both the state directory and Tauri identifier short and collision-free.
ROOT_CHECKSUM="$(printf '%s' "$ROOT" | cksum)"
WORKTREE_ID="${ROOT_CHECKSUM%% *}"
WORKTREE_KEY="$(basename "$ROOT")-$WORKTREE_ID"
DEV_IDENTIFIER="dev.chimaera.app.dev.w$WORKTREE_ID"
# The state dir MUST stay short: it holds unix sockets (the askpass relay, the
# ssh ControlMaster) whose full path has to fit the ~104-byte `sun_path` limit.
# A CHIMAERA_HOME *inside* the deep worktree path overshoots and the socket binds
# fail (askpass can't reach the app → ssh auth dies; ssh mux fails). So anchor it
# in $HOME under a per-worktree subdir: short base, still isolated per worktree.
export CHIMAERA_HOME="$HOME/.chimaera-dev-app/$WORKTREE_KEY"

if [ "${1:-}" = "--print-home" ]; then
  printf '%s\n' "$CHIMAERA_HOME"
  exit 0
fi
if [ "$#" -ne 0 ]; then
  echo "usage: $0 [--print-home]" >&2
  exit 2
fi

mkdir -p "$CHIMAERA_HOME"

BUILD_BIN="$ROOT/crates/chimaera-app/target/debug/chimaera"
if [ ! -f "$ROOT/web-ui/dist/index.html" ]; then
  echo "web-ui not built — run first (Node 26):  npm --prefix web-ui ci && npm --prefix web-ui run build" >&2
  exit 1
fi

# The single-instance plugin keys its socket/service from Tauri's COMPILED
# identifier, not the generated macOS wrapper's Info.plist. Build with a unique
# development identity so chimaera-dev can coexist with the released app and
# with isolated apps from other worktrees. tauri-build tracks TAURI_CONFIG, so
# switching back to a normal app build automatically restores the base config.
DEV_TAURI_CONFIG="{\"productName\":\"chimaera-dev\",\"identifier\":\"$DEV_IDENTIFIER\"}"
echo "building isolated chimaera-dev app ($DEV_IDENTIFIER)" >&2
TAURI_CONFIG="$DEV_TAURI_CONFIG" \
  cargo build --manifest-path "$ROOT/crates/chimaera-app/Cargo.toml"

if [ ! -x "$BUILD_BIN" ]; then
  echo "isolated app build did not produce $BUILD_BIN" >&2
  exit 1
fi

# Give the isolated GUI process a distinct OS identity. Agents and humans often
# keep the released `chimaera` app open while testing; launching the build under
# that same identity makes Computer Use and Activity Monitor ambiguous. macOS
# keys accessibility apps by bundle id, not merely executable name, so wrap the
# exact Cargo binary in a generated development bundle. The macOS copy is signed
# independently; other platforms can use a hard link with a distinct name.
if [ "$(uname -s)" = "Darwin" ]; then
  DEV_APP="$ROOT/crates/chimaera-app/target/debug/chimaera-dev.app"
  DEV_BIN="$DEV_APP/Contents/MacOS/chimaera-dev"
  DEV_PLIST="$DEV_APP/Contents/Info.plist"
  mkdir -p "$DEV_APP/Contents/MacOS"
  # A copy, not a hard link: codesign rewrites the file it signs, which would
  # also alter the Cargo binary. Replace an older hard link atomically.
  cp "$BUILD_BIN" "$DEV_BIN.new"
  mv -f "$DEV_BIN.new" "$DEV_BIN"
  plutil -create xml1 "$DEV_PLIST"
  plutil -insert CFBundleDisplayName -string "chimaera-dev" "$DEV_PLIST"
  plutil -insert CFBundleExecutable -string "chimaera-dev" "$DEV_PLIST"
  plutil -insert CFBundleIdentifier -string "$DEV_IDENTIFIER" "$DEV_PLIST"
  plutil -insert CFBundleInfoDictionaryVersion -string "6.0" "$DEV_PLIST"
  plutil -insert CFBundleName -string "chimaera-dev" "$DEV_PLIST"
  plutil -insert CFBundlePackageType -string "APPL" "$DEV_PLIST"
  plutil -insert CFBundleShortVersionString -string "0.0.1" "$DEV_PLIST"
  plutil -insert CFBundleVersion -string "0.0.1" "$DEV_PLIST"
  plutil -insert NSHighResolutionCapable -bool true "$DEV_PLIST"
  # A Dock/Finder relaunch gets no shell environment; LSEnvironment keeps it
  # on this isolated CHIMAERA_HOME instead of the user's real one.
  plutil -insert LSEnvironment -xml '<dict/>' "$DEV_PLIST"
  plutil -insert LSEnvironment.CHIMAERA_HOME -string "$CHIMAERA_HOME" "$DEV_PLIST"
  plutil -insert LSEnvironment.PATH -string "$PATH" "$DEV_PLIST"
  # The bundle's own usage strings (crates/chimaera-app/Info.plist): macOS
  # kills an app that opens the microphone (voice dictation) without one.
  MIC_USAGE="$(plutil -extract NSMicrophoneUsageDescription raw "$ROOT/crates/chimaera-app/Info.plist")"
  plutil -insert NSMicrophoneUsageDescription -string "$MIC_USAGE" "$DEV_PLIST"
  # The bundle's App Transport Security exception: browser panes load each
  # app on `<label>.localhost`, which ATS blocks over http without it.
  ATS_XML="$(plutil -extract NSAppTransportSecurity xml1 -o - "$ROOT/crates/chimaera-app/Info.plist")"
  plutil -insert NSAppTransportSecurity -xml "$ATS_XML" "$DEV_PLIST"
  # Mailed codes go only to code fields, not to every focused text field.
  OTP_ONLY="$(plutil -extract NSAutoFillRequiresTextContentTypeForOneTimeCodeOnMac raw "$ROOT/crates/chimaera-app/Info.plist")"
  plutil -insert NSAutoFillRequiresTextContentTypeForOneTimeCodeOnMac -bool "$OTP_ONLY" "$DEV_PLIST"
  # The notification sounds (tauri.conf.json `bundle.resources`): the source
  # `notify::install_sounds` copies into ~/Library/Sounds at launch, where
  # macOS looks a notification's named sound up. Named after their bytes, so
  # the dev and released apps share a copy when the sounds match and keep
  # their own when a branch regenerates them.
  mkdir -p "$DEV_APP/Contents/Resources"
  cp "$ROOT"/web-ui/public/sounds/chimaera-*.wav "$DEV_APP/Contents/Resources/"
  # Seal the wrapper as a real (ad-hoc) bundle signature. The linker's own
  # signature covers only the executable ("Info.plist=not bound"), and
  # macOS's notification center refuses such a bundle outright — no prompt,
  # no alerts — so native notifications could never be tried in dev.
  # Fail loudly: an unsealed bundle still opens a window, so a broken
  # signature would otherwise surface later as silently missing OS features.
  codesign --force --sign - "$DEV_APP"
  codesign --verify --deep --strict --verbose=2 "$DEV_APP"
else
  DEV_BIN="$ROOT/crates/chimaera-app/target/debug/chimaera-dev"
  ln -f "$BUILD_BIN" "$DEV_BIN"
fi

echo "launching isolated chimaera-dev app" >&2
echo "  CHIMAERA_HOME = $CHIMAERA_HOME" >&2
echo "  app identifier = $DEV_IDENTIFIER" >&2
echo "  daemon log    = $CHIMAERA_HOME/data/logs/serve.log" >&2
echo "  (a debug daemon reads web-ui/dist from disk — after a UI change, rebuild the UI and reload the window; no app restart)" >&2

# Scrub nested-agent env: launched from inside a Claude Code session (a coding
# agent driving this script), the app → daemon → spawned claudes would inherit
# CLAUDECODE / ANTHROPIC_BASE_URL etc. and every agent session dies on startup.
SCRUB=()
while IFS= read -r var; do SCRUB+=(-u "$var"); done \
  < <(env | grep -iE '^(CLAUDE|ANTHROPIC)[A-Z_]*=' | cut -d= -f1)

# exec so a Ctrl-C / kill reaches the app directly. CHIMAERA_HOME is inherited by
# the app, the daemon it spawns, and the shells that daemon spawns.
# ${SCRUB[@]+…}: macOS ships bash 3.2, where "${SCRUB[@]}" under `set -u`
# dies on an empty array — the normal case for a HUMAN running this script.
exec env ${SCRUB[@]+"${SCRUB[@]}"} "$DEV_BIN"
