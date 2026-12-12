# chimaera-app — the Tauri 2 native shell

Orientation for coding agents. A native wrapper (macOS, Linux, Windows) around the *same* daemon + web UI the browser loads: it opens real
OS windows pointed at `http://127.0.0.1:{port}/#…` (a local daemon, or an
ssh-tunnelled remote one) and adds native affordances (remote-host management,
in-app SSH askpass, a signed auto-updater). Parent map: repo-root
[AGENTS.md](../../AGENTS.md). All detail, by topic: [REFERENCE.md](REFERENCE.md).

## The three things to know first

1. **This is its OWN standalone cargo workspace;** the daemon crates compile
   twice on purpose. Never fold it into the root workspace; use `just app-dev` /
   `just app-check` / `just app-build` ([why](REFERENCE.md#its-own-standalone-cargo-workspace)).
   The macOS bundle job in `app.yml` also runs Clippy with warnings denied
   to catch issues that only show up when compiling the app on a Mac.
2. **One binary, three roles, selected by argv in `main.rs`:** the shell,
   `--daemon`, and the lightweight `--askpass` relay; before all three, `agent-hook …`, the
   status line and SessionStart hook command the daemon writes into sessions' settings,
   then `--relay-terminal`, a login-node terminal's bridge to the app's relay connection
   ([detail](REFERENCE.md#one-binary-three-roles)). First of all, run under the name of a
   plugin job's askpass helper (the app is the local daemon, so the daemon's link, on
   Windows a hard link or copy named `chimaera-plugin-askpass.exe`, is this binary), it is
   that helper and nothing else: `main` checks `chimaera_server::invoked_as_plugin_askpass`.
3. **Windows runs the same way:** `--daemon` is this exe there too, stopped
   in-band (`POST /api/v1/stop`). `ci.yml`'s `windows` job runs the app's clippy and tests and its
   `rust` job the app's fmt check; the `windows` leg of `app.yml`'s `bundle` matrix is the bundle build
   ([detail](REFERENCE.md#windows-runs-the-same-way)).

## File map

One line each; the full ownership per file is in the
[reference](REFERENCE.md#file-map-in-full).

| File | What it owns |
|---|---|
| `main.rs` | The 3-role argv dispatch, after the plugin askpass helper, `agent-hook` and `--relay-terminal` checks (order is load-bearing). |
| `Entitlements.plist` · `Info.plist` | Hardened-runtime entitlements (Wasmtime's executable memory, the microphone); the microphone usage string for Codex voice and Claude dictation, the ATS exception that lets pane views load `<label>.localhost` app origins over http, and the key that keeps macOS from offering Mail/Messages codes on every text field. |
| `command_manifest.rs` | The daemon command vocabulary for build-time permissions and runtime grants; `COMMAND_AUTHORITY` classes every command. |
| `shell.rs` | App-global `Shell` state, the Tauri `Builder` (`run`), window lifecycle, the quit teardown (also on SIGTERM/SIGHUP on Unix, `quit_on_signal`: a Linux logout; a second signal exits at once), and the host boundary (`daemon_api` / `daemon_workspaces`: the blocking JSON request to a daemon on loopback or through its tunnel, which commands share): web-view-scoped grants, per-window delivery, the caller checks. |
| `shell/commands.rs` | The IPC command surface: thin delegators, each own-host or local-only command checks its caller first. |
| `shell.rs::navigate_home_hub` | While another host connects, local Home stays available for SSH prompts. The requested remote opens in a host-scoped window. |
| `shell/commands.rs::open_external` | The ONLY route from a rendered link to the user's browser; **http/https only**. |
| `shell/commands.rs::copy_file_to_clipboard` / `reveal_in_file_manager` · `dropped_paths` | A path handed to the OS, and where a dropped file lives (macOS: the drag pasteboard; Windows: `shell/webview_drop.rs`). **Local windows only.** |
| `shell/webview_drop.rs` | Windows: the paths of the dropped `File`s a page posts through WebView2. |
| `shell/connect.rs` | The coalesced, cancellable `connect` flight, the host-row wire, `with_hosts` (the app's one path to hosts.json). |
| `shell/cluster.rs` | `ClusterBinary` serializes the checksum check and upload per alias, including explicit rechecks. The cluster page's `cluster_*` commands, jobs and their workspaces, the login-node terminal (`ssh -t`, or over the relay the `--relay-terminal` bridge), the job watcher. An attached job is held as a `chimaera_remote::RemoteChild`: an ssh child with a pid, or over the relay transport a stream with none, in which case quitting closes the host's relay connection (`end_attached_jobs`; `RemoteChild::rides_relay_connection` says which, since over the relay the job runs on a pty stream the relay hangs up even when it is killed outright). |
| `shell/restore.rs` | `open_ui_window`, the tunnel health monitor, launch-time restore. |
| `shell/unsaved.rs` | Window close / quit never drop unsaved editor text. |
| `shell/title_bar.rs` | Windows: the frameless window (full screen over the whole monitor, from maximized too), the caption-button window behind snap layouts, the app menu's About and Edit keys. |
| `shell/notices.rs` | Notices → OS notifications, suppression, click routing, badges ([feature](../../docs/features/notifications.md)). |
| `shell/office.rs` | "Open in PowerPoint": in place locally, a hash-guarded round trip for another host's deck. |
| `shell/native_view.rs` + `shell/native_view/mac.rs` · `win.rs` | Pane views as web views the shell owns (a `WKWebView` on macOS, a WebView2 controller on Windows), and the agent browser's app engine (`native_view_drive`); `native_view/bridge.rs` is the platform-neutral half ([reference](REFERENCE.md#file-map-in-full)). |
| `shell/mission_control.rs` · `shell/print_frame.rs` | macOS: Mission Control detection; a frame's `window.print()`. |
| `daemon.rs` | Launch/adopt the local daemon on every platform (version parity, update recovery; Windows stops it in-band, then ends the pid only while it is still the manifest's daemon: `Manifest::end_this_daemon`). |
| `askpass.rs` | The `SSH_ASKPASS` ↔ shell protocol for in-app password/Duo prompts; bounded, cancel-aware, and a prompt is withdrawn when the ssh that asked exits (the helper's wait for the reply is capped, `HELPER_REPLY_WAIT`; the relay token is compared with `chimaera_core::tokens_equal`). |
| `appearance.rs` | The per-host first-paint palette cache. |
| `notify.rs` · `notify/win.rs` · `notify/taskbar.rs` · `notify/toast_identity.rs` | The platform notifier and the bundled sounds a notification plays; on Windows WinRT toasts, the taskbar badge and flash, and the AppUserModelID ([reference](REFERENCE.md#file-map-in-full), [feature](../../docs/features/notifications.md)). |
| `windows.rs` | The per-window registry (frame; on Windows also the physical position, the maximized flag and its monitor, and `fullscreen`: F11 keeps the frame and `maximized` from before, and a restore re-enters full screen last, after placing and maximizing) and the pure work-area fit. |
| `update.rs` | The one-use update intent includes connected aliases. Restore reconnects saved aliases without forcing an update. `shell/connect.rs` polls a deferred host through its tunnel every 30 seconds until idle, replaced or disconnected. |
| `wsl_beta.rs` | Windows: the one-time Home landing for an update from the WSL2 beta (detected from files and the registry, never `wsl.exe`; the old daemon stopped only on a click). |
| `telemetry.rs` | The once-a-day anonymous active-install ping, its gate (opt-out: on from the first launch; the Home notice gates nothing) and `telemetry.json` ([feature](../../docs/features/telemetry.md)). App only: no daemon sends anything. |
| `menu.rs` · `tray.rs` | The menu bar (Help last on every platform; none on Windows: the page's title bar opens the same menu and runs its chords); the tray status item. |
| `tauri.windows.conf.json` · `installer/` · `icons/windows/` · `crates/chimaera-app/scripts/gen-windows-assets.mjs` · `crates/chimaera-app/scripts/nsis-upstream.mjs` | Windows bundling, a one-click installer: `installer/installer.nsi` forks Tauri's NSIS template, `window.nsh` and `English.nsh` restyle and word it; `icons/windows/icon.ico` is generated, never hand-edited ([reference](REFERENCE.md#file-map-in-full), [feature](../../docs/features/native-app.md#windows)). |

## Invariants / gotchas

- **The command list is a lockstep** (`generate_handler!` ↔ `command_manifest.rs`
  ↔ `permissions/autogenerated/*.toml` ↔ `native.ts`), classed in
  `COMMAND_AUTHORITY`; no grant is static
  ([detail](REFERENCE.md#the-command-lockstep)).
- **Command futures stay small, and are boxed where they are not.** A release
  build moves a command's future by value about sixteen times between the IPC
  handler and the runtime, on the main thread, and the handler's frame holds a
  copy of every command's future (a debug build boxes it, so only a release
  build shows this). At 25 KB a future that could connect cost the handler
  418 KB and its spawn 458 KB, and the app died on "connect" on Windows, whose
  main thread had 1 MiB. `clippy::large_futures` (`main.rs`) fails the lint
  for an awaited future of 16 KB or more: await it through `Box::pin`.
  `build.rs` also gives the Windows main thread 8 MiB, as macOS and Linux do.
- **The single-instance plugin must stay first** in `shell.rs`'s builder
  ([why](REFERENCE.md#the-single-instance-plugin-stays-first)).
- **Version stamping matches the literal `0.0.1` sentinel;** a pre-bumped value
  ships the wrong version ([detail](REFERENCE.md#version-stamping)).
- **The active-install ping never grows silently:** a new `Payload` field means the
  key-set test, the Worker in `infra/active-ping/`, TELEMETRY.md and a release note
  change together ([feature](../../docs/features/telemetry.md)).
- **The Windows installer is a fork of the pinned Tauri CLI's template;** bumping
  `@tauri-apps/cli` means merging its new template into `installer/installer.nsi`
  first (`update.rs`'s tests fail until the fork's header names the new version), and
  the fork must keep reading the updater's `/P` `/S` `/UPDATE` `/R` `/ARGS`, and must keep
  stopping a running daemon from its folder in-band (`POST /api/v1/stop`) before Restart
  Manager's hard close
  ([feature](../../docs/features/native-app.md#windows)).
- **Keep `Entitlements.plist` wired in;** updater signing is release-only, and
  only the signed-bundle plugin smoke catches a hardened-runtime kill
  ([detail](REFERENCE.md#signing-notarization-and-the-plugin-smoke)).
