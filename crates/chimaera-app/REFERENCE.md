# chimaera-app — reference

The detail behind the chimaera-app map, indexed by topic. Start at the map:
[AGENTS.md](AGENTS.md); each section here is the canonical home of its facts, and
the map links to it.

## The three things to know first, in full

### Its own standalone cargo workspace

**This is its OWN standalone cargo workspace.** Tauri is deliberately kept out
of the daemon workspace so musl/HPC builds stay lean. Consequence: the daemon
crates compile **twice** (once per workspace) — an intentional cost. Do NOT
"fix" it by folding the app into the root workspace. Root `cargo` never builds
this; use `just app-dev` / `just app-check` / `just app-build`.

### One binary, three roles

**One binary, three roles, selected by argv in `main.rs`** (before any init):
default = the Tauri shell; `--daemon` = a headless `chimaera_server::run` (the
.app is self-contained — the daemon IS the app binary); `--askpass <prompt>` =
the tiny `SSH_ASKPASS` relay (must stay lightweight — never spawn a daemon/window).
Checked before all three: a first argument of `agent-hook` hands the rest to
`chimaera_server::run_agent_hook` and exits — since the daemon IS this binary,
it is also the status line and SessionStart hook command the daemon names in a
session's settings, run on every status line repaint (no Tauri, no logging).
Its argument shapes are load-bearing: an agent keeps the line an older build
wrote while an update replaces the binary at the same path. Next, still before
the three: a first argument of `--relay-terminal <port> <ticket>` hands the rest
to `chimaera_remote::terminal_bridge::run` and exits. That is a login-node
terminal's program over the relay transport: the local daemon runs it in the
terminal's PTY (on Windows through `cmd.exe /d /c`, whose console a release
build attaches to, being a GUI program), and it carries the console to the
running app, which holds the host's relay connection. No runtime, daemon or
window.

### Windows runs the same way

**Windows runs the same way.** `--daemon` is this exe there too (spawned
by `chimaera_core::proc::spawn_detached`: `DETACHED_PROCESS |
CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW`, plus `CREATE_BREAKAWAY_FROM_JOB`
where a job allows it), and it stops in-band (`POST /api/v1/stop`, the graceful
handoff path SIGTERM takes elsewhere; as the fallback,
`Manifest::end_this_daemon`, which ends the pid only while its creation
time still says it is the manifest's daemon). A running image cannot be
overwritten, so an app update stops the daemon before the installer runs
(`begin_update` → `install_from_stopped_daemon`). The installer renames
the old `chimaera.exe` aside before writing the new one: a daemon's pinned
build (`.chimaera\builds\<build id>\chimaera.exe`) is a hard link to it,
and an in-place write would give the pin the new bytes (or fail with a sharing violation while the image runs from the link name); a leftover `chimaera.exe.old-<tick>` is swept on the next install or uninstall. The installer asks a running daemon to stop with `POST /api/v1/stop` from a PowerShell run by `-EncodedCommand` (`CHIMAERA_STOP_COMMAND` is a fixed string; the script and the install folder travel in `CHIMAERA_STOP_SCRIPT` and `CHIMAERA_STOP_DIR`), which works under a process-scope `Restricted` or `AllSigned` policy. When a Group Policy allows Windows PowerShell only signed scripts (`ChimaeraPolicyRefuses`: `HKLM` then `HKCU` `SOFTWARE\Policies\Microsoft\Windows\PowerShell`, `EnableScripts` 0, or 1 with `ExecutionPolicy` `AllSigned`/`Restricted`, the rule `chimaera_core::win::powershell_policy_refuses` applies), no PowerShell runs and Restart Manager's close stops the daemon, as upstream. Uninstall (not an `/UPDATE`) removes `~\.chimaera\builds`: the pinned copies are program files. The native `windows` job in `ci.yml` compiles, lints and tests the app on
every PR. The Windows leg of `app.yml` also builds the installer on ready
PRs that touch the paths listed in that workflow.

## File map, in full

| File | What it owns |
|---|---|
| `main.rs` | The 3-role argv dispatch (order is load-bearing). |
| `notify.rs` · `notify/win.rs` · `notify/taskbar.rs` · `notify/toast_identity.rs` | The platform notifier, and which of Chimaera's bundled sounds (`Sound`) a notification plays. On macOS the sounds are copied into `~/Library/Sounds` at launch under names taken from their bytes (`install_sounds`), and a notification names one only once it is there: Notification Center remembers a name it failed to find. Windows (`win.rs`): WinRT toasts posted silent while the app plays the WAV itself (only when Windows would sound the toast), tagged so they can be taken back, and a click from the notification centre reaching the app through an in-process COM toast activator; `taskbar.rs`: the Dock badge and bounce as a drawn taskbar overlay icon on every window and a taskbar flash; `toast_identity.rs`: the AppUserModelID toasts and the taskbar use, and the activator's CLSID on the Start-menu shortcut. |
| `tauri.windows.conf.json` · `installer/` · `icons/windows/` · `crates/chimaera-app/scripts/gen-windows-assets.mjs` · `crates/chimaera-app/scripts/nsis-upstream.mjs` | Windows bundling, a one-click installer: `installer/installer.nsi` forks Tauri's NSIS template (every change marked `chimaera:`; a double-click takes Tauri's passive path, then opens the app; it stops the daemon in-band first, renames a running `chimaera.exe` aside to `chimaera.exe.old-<tick>` before `File` writes (a daemon's pinned build is a hard link to it) and sweeps those leftovers, and uninstall also removes `~\.chimaera\builds`, which is program files), `installer/window.nsh` (the hooks include) restyles MUI2's window into one compact view, `installer/English.nsh` holds every string (UTF-8 with no BOM: the bundler adds one). `nsis-upstream.mjs` prints the installed CLI's template for re-merging. `icons/windows/icon.ico` is the tile-less Windows icon (exe, taskbar, tray, shortcuts, the installer's window); `npm run icon:windows` regenerates it (never hand-edit it); `npm run icon` (`tauri icon`) still writes `icons/icon.ico`, which the Windows build no longer reads. |
| `Entitlements.plist` | macOS hardened-runtime entitlements, applied by `tauri.conf.json` to the binary that also runs `--daemon`: Wasmtime's executable plugin memory, and `audio-input` for voice dictation's microphone. |
| `Info.plist` | Merged into the bundle's by the Tauri bundler. `NSMicrophoneUsageDescription`: kai voice (Codex) and dictation (Claude) use the microphone in the web view. macOS kills an app that opens the mic without the usage string. An App Transport Security exception for plain http to `localhost` and the names under it: ATS exempts IP addresses and bare `localhost` but not `<label>.localhost`, so without it every pane view on an app origin and the window's ping fail and panes fall back to path mode (`the_bundle_lets_pane_views_reach_app_origins`). `NSAutoFillRequiresTextContentTypeForOneTimeCodeOnMac`: without it macOS pops "Fill code … From Mail" over every focused text field (the composer, reply boxes, search), and `autocomplete="off"` does not stop it; with it only an `autocomplete="one-time-code"` field gets the offer (`the_bundle_offers_mailed_codes_only_to_code_fields`; the SSH and plugin sign-in code prompts are marked so). `run-app-isolated.sh` copies each of these keys into the dev bundle. |
| `command_manifest.rs` | Shared daemon command vocabulary for build-time permission generation and exact runtime daemon grants, plus `COMMAND_AUTHORITY`: every daemon command classed once as any-window, own-host (`shell::require_target`) or local-only (`shell::require_local`). |
| `shell.rs` | Module root: app-global `Shell` state, `WindowScope`, `lock`, and the Tauri `Builder` assembly (`run`). Closing the last non-Home window opens local Home; closing the last local Home exits, while explicit Quit preserves restore state (quit cancels in-flight connects and closes every tunnel at once under one 5 s deadline; that teardown, `quit_teardown`, runs once, from `RunEvent::Exit` and, on Windows, from the updater's `on_before_exit`, since its install exits the process without reaching `RunEvent::Exit`). Re-exports `open_ui_window`. `daemon_api` / `daemon_workspaces` are the blocking JSON request (bounded by a timeout, a non-2xx answer an error with the daemon's own text) to a daemon on loopback or through its tunnel, shared by the commands that ask one. Also the host boundary: the exact core grants (`DAEMON_UI_CORE_PERMISSIONS`, never `core:default`) on a capability scoped to the window's own WEB VIEW label, not the window (a window-scoped capability reaches every web view in it — defence in depth, since pane views are plain WKWebViews without IPC), per-window event delivery (`deliver_to`, `emit_host_scoped` — the token-bearing `host-status` copy only to that host's windows, a tokenless one to local windows and Home) and the caller checks (`caller_may_target`, `require_target`, `require_local`). |
| `shell/commands.rs` | The IPC command surface (`#[tauri::command]` fns wired into `generate_handler!`) — thin delegators; each own-host or local-only command checks its caller first (see `COMMAND_AUTHORITY`). `update_local_daemon` hands the new token to local windows only; `begin_update` runs one install at a time and re-checks unsaved edits before the relaunch. `copy_file_to_clipboard` / `reveal_in_file_manager` look the path up on a blocking thread (`local_file_path`), and on Windows refuse a device or verbatim path (`\\.\…`, `\\?\…`) before any lookup; a network-share path is allowed. |
| `shell/connect.rs` | The `connect` flight state machine (one coalesced ssh attempt per host; a flight for a wedge suspect — or with no live tunnel — first clears a wedged ControlMaster, before the old tunnel's teardown — both masters for an alias routed to its daemon's login node) + the host-row wire vocabulary (`HostState` — incl. `node`, the login node a pool alias is pinned to — /`HostStatus`, and the `routing` progress phase) + `with_hosts`, the app's single path to hosts.json (serialized, off the reactor via `spawn_blocking`; the CLI writes it directly in crates/chimaera/src/connect.rs). A flight is cancellable (`cancel_connect`: Disconnect and Quit); a cancelled flight never installs a tunnel or reopens windows — the switch is re-read under the tunnels lock. Every `host-status` goes through `emit_host_status` (token only to that host's windows). |
| `shell/cluster.rs` | Clusters: the `cluster_*` commands behind the cluster page — overview, discovery, add/remove a workspace, the folder picker (`cluster_list_dir` → `chimaera browse --dir`), start/continue/stop/dismiss a job (`sbatch`, or an attached `srun` this app holds), open/close/move a workspace in a job (job-host's API over a plain `ssh -L`; one forward per job-host and per workspace window), the in-place update of an outdated job window (`update_job_workspace`, reached from `connect_host` with the window's tunnel key: this build onto the cluster, close + reopen in the same job; its windows re-home themselves on the token-bearing `connected` `open_ws_window` sends), startup commands (the cluster's Environment scopes), rules for agents, the persisted scheduled-jobs/login-host choice (first-setup completion in `hosts.json`; legacy `set_not_cluster` maps to direct-host mode without suppressing scheduler facts), the login-node terminal (a terminal-only `term=` window, `web-ui/src/lib/terminal/TerminalWindow.svelte`, on a shell in the local daemon's hidden workspace, which on Unix replaces itself with the program from its launch prelude and on Windows is that program itself, the session's `argv` (`terminal_session`). The program is `ssh -t <host>` over the ControlMaster and Direct transports, and over the relay this exe's `--relay-terminal` bridge to a one-use endpoint the app serves for that terminal (`terminal_argv`, `bridge_argv`; `chimaera_remote::terminal_bridge`), so it rides the host's relay connection and asks for no sign-in; a relay too old for terminals (protocol 1), or an exe path `cmd.exe` would mangle, falls back to the ssh; never restored, its session ends with the window and a crash's leftover at the next launch — `sweep_terminals`). Every read lays each running job's own job-host answer over the cluster folder (`overlay_live`; the folder can show an open or a close a minute late), and a workspace window opens straight into its workspace (`ws=`). Per-cluster live state (endpoints kept Rust-side, the notification diff), `absorb` (toasts: ready / an hour / ten minutes / stopped; a window whose workspace closed, failed, or whose job ended learns why; one on its way to another job is told "moving" and reopened there), and the watcher that runs only while a job this app knows of is alive (woken at the end-of-job marks). A connect that lands on a cluster (`ClusterHost`) is a success in `shell/connect.rs` (`landed_on_cluster`), never a daemon start. Start estimates ride the overview's queue read; an unclear start is recovered from the job's folder (`recover_start`), never resubmitted; accounting is asked again (≥60 s apart, ≤10 tries) until it settles. |
| `shell/restore.rs` | `open_ui_window`; `open_shell_window`, which builds every window (Home, workspace, compute and terminal ones), where on Windows `place_on_screen` moves each new window to its saved physical position when that frame would touch a present monitor (`on_a_work_area`; else tao's placement stands), moves it to its fitted position on a work area — the monitor it was maximized on when that is still there — then measures again and sizes from that measure alone (`settle_after_move`: a move across scales rescales the window in between), puts a window it moved and then could not measure at the primary work area's origin, and re-maximizes a window saved maximized; the tunnel health monitor (a 3 s `interval` tick — a down host's probe burns its 2 s timeout inside it; 3-miss hysteresis; confirmed-down keys back off per miss up to 10 ticks, compute keys 2; a `down` edge files a wedge suspect), and launch-time window restore. |
| `daemon.rs` | Launch/adopt the local daemon (spawn-self on every platform); version/parity policy; stop = SIGTERM + poll (unix, never SIGKILL) or `POST /api/v1/stop` + poll + terminate fallback (Windows). The daemon is spawned without the app's askpass variables (`daemon_command`); the user's own `SSH_ASKPASS*` from before `askpass::install` goes back on it. An explicit update that stopped the old daemon but could not start the new one retries `ensure_local_daemon` once, then fails visibly (`recover_update`); a failed stop keeps the old one. |
| `askpass.rs` | The `SSH_ASKPASS` ↔ shell wire protocol (in-app password/Duo prompts). Transport: unix socket + `askpass.sh` shim (unix) / token-gated loopback TCP (Windows), where `SSH_ASKPASS` is this exe itself and the role is the relay env var plus a lone argument (`is_helper_invocation`); the variables go on the ssh/scp children alone (`chimaera_remote::set_ssh_child_env`), never the app's own environment, so nothing else the app starts can take the helper role. Windows OpenSSH has no ControlMaster, so there a host's calls share one ssh running `chimaera relay` (the relay transport, the Windows default; `chimaera_remote::transport`): a password/2FA host asks once per relay connection, which the app holds until 10 minutes after its last use, the login-node terminal included. Only the `direct` transport, an opt-in escape hatch, still asks once per ssh call. A cancelled prompt gets an explicit `cancelled` reply (an answer always ends in `\n`, so an empty reply is a relay fault, not a cancel); the helper exits `CANCELLED_EXIT` and the shim (unix) or the helper itself (Windows: its parent, checked to be `ssh.exe`) ends the asking ssh — OpenSSH would otherwise treat any failed askpass as an empty password and re-ask. Prompts and done events are delivered per window (`shell::deliver_to`) only to `askpass_targets`; a cancelled connect drops its host's prompts (`discard_alias`). A prompt is also withdrawn when the process that asked exits (the server closed an unanswered sign-in): the helper names its asker in a `chimaera-askpass-scope-v2` request (its parent on Windows; the shim's parent, `CHIMAERA_ASKPASS_ASKER`, on unix), the relay polls it once a second (`asker_gone`; on Linux a zombie counts as gone, `asker_running`, while on macOS an exited ssh the app has not reaped yet still reads as running) and replies nothing, so the helper ends no one; an asker never seen running leaves the 3 min timeout alone. On Windows the helper's token is compared in constant time (`chimaera_core::tokens_equal`), and on both transports at most `terminal_bridge::MAX_PENDING` connections may still be sending their request at once (more are closed unread). A request is capped in size and time, and the helper's wait for the reply is bounded too (`HELPER_REPLY_WAIT`, about 3 min 20 s, past the relay's own 3 min prompt timeout; no reply by then ends ssh as a cancel; on unix `read_to_eof`: macOS can lose a blocking read's wakeup for a half-close, so it looks again every 200 ms; on Windows the loopback socket's receive timeout); the `/tmp` socket-dir fallback must be private and ours at both levels (`chimaera_core::ensure_private_dir`). |
| `appearance.rs` | Bounded per-host first-paint palette cache outside volatile daemon origins; persisted atomically and carried in native window URLs. |
| `shell/commands.rs::open_external` | The ONLY route a rendered link has to the user's real browser: the navigation guard admits just the daemon origin (plus iframes' inline `about:srcdoc` documents — WebKit asks the policy for subframes too, so without them slides, the live HTML preview and notebook HTML output draw blank — and that daemon's app origins, `app_navigation_allowed`, for the browser pane's sandboxed frame; the window URL says so with `ao=1`, and IPC is granted to `127.0.0.1` only) and nothing receives a `target="_blank"`, so an external link is otherwise swallowed. **http/https only** — hrefs are agent-authored and the platform opener would act on `file:`/app schemes. |
| `shell/commands.rs::copy_file_to_clipboard` / `reveal_in_file_manager` | The page names a path and the shell hands it to the OS: the file itself on the clipboard (arboard's file list — the clipboard plugin has no such write), or selected in Finder / the freedesktop `FileManager1` file manager. **Local windows only** (`require_local`): remote hosts' pages hold the same command grants, and their paths would name whatever sits at that path on this machine. Windows: Explorer `/select,` on the backslash form of the wire path. |
| `shell/title_bar.rs` | Windows: the window draws no frame of its own (`style`: undecorated, shadowed) and the page draws the title row; `install` lays the caption-button window over the page's minimize/maximize/close, the input sink that answers `HTMINBUTTON`/`HTMAXBUTTON`/`HTCLOSE` so Windows 11 shows snap layouts, runs the click as a `WM_SYSCOMMAND`, and reports hover/press to the page (`caption-buttons`). It is made on the event loop's thread whatever thread opened the window (the parent subclass that keeps it in the corner, and its mouse capture, need the owning thread; a failed subclass destroys it), and shown only while the page says its title bar is (`set_bar_shown` from `title_bar_shown`; `page_load` hides it at each main-frame navigation and gives a page that never shows a bar the native frame after 5 s). Pane views go just below it and out of the row while it shows (`caption_window`, `native_view/win.rs`). `install` also subclasses the window (`full_screen`) so a full-screen window, which tao leaves maximized and would fit to the work area, gets the whole monitor as its client area. Also the app menu's About box (one at a time) and Edit keys (`edit_command`: only into the foreground window; Paste local windows only). No-ops elsewhere. |
| `shell/commands.rs::dropped_paths` | Where the files of the OS drag that just ended live, for a page that references a dropped file in place instead of uploading it (`web-ui/src/lib/net/localDrop.ts`). The page handles drops itself and a web view never gives it a dropped file's path, so on macOS this reads the file URLs of AppKit's drag pasteboard, which keeps the last drag after the drop (the system's pasteboard, not this drop's data), and each entry's `path` is the wire form (`chimaera_core::paths::wire_path`, `C:/Users/me/x.pdf`, which the page compares as a string with the daemon's paths); on Windows it takes the paths of the dropped `File`s the page posted just before under the same `drop_id` (`shell/webview_drop.rs`), waiting up to 1 s for its `posts` posts, which travel apart from the IPC request (past that, what arrived). The page pairs each entry with its `File` by name and size either way. **Local windows only** (`require_local`); at most 32 entries, each stat'ed and opened off the async runtime (one that does not open — a file in a folder macOS guards and the app was not let into — is not reported, so the page uploads it rather than reference what the agent could not read); empty on Linux, where the page uploads as before. |
| `shell/webview_drop.rs` | Windows: each window's WebView2 `WebMessageReceived` listener for the page's drop posts (`{"chimaeraDrop": id}` with the dropped `File`s as additional objects; an object, so wry's string-only IPC passes over it; one post a file when the batch throws, `native.ts::postDroppedFiles`). A message with no additional object is passed over before its text is read (every IPC message comes through here), and one whose `Source` is not the exact origin of the window's IPC grant (`from_daemon_page`, the `daemon_origin_matches` rule) is ignored. The `ICoreWebView2File` paths wait in `DropStash` (one drop per window label, its posts collected under its id up to 32 paths, taken once by `dropped_paths`, dropped with the window). Not wry's drag-drop handler: on Windows it disables WebView2's external drop and replaces the page's `IDropTarget`, so the page would get no DOM drop. |
| `shell/unsaved.rs` | Window close / app quit never drop unsaved editor text: the page pushes its unsaved count (`report_unsaved`), so `CloseRequested`/quit decide synchronously; a held one asks the window (`unsaved-prompt` → `reply_unsaved`). Pure `Guard` (unit-tested) + glue; a 4 s hung-page timeout and a third-ask escape keep it from ever trapping the user. A remote window whose tunnel is down or missing is at risk (its drafts can't be journaled): the hung-page timeout never closes it; the user's third ask still does. Also the macOS `applicationShouldTerminate:` hook (Dock › Quit, logout never reach `ExitRequested`). |
| `shell/notices.rs` | Notices → OS notifications: one long-poll watcher per open daemon (`GET /api/v1/notices`), suppression for the window you're in (the focused workspace window covers every session of its workspace; a torn-off window only what it shows via `report_window_view`), one-alert-per-session supersede/withdraw, click routing (`focus-session` + `take_pending_focus`), the Dock badge/bounce and tray counts. Feature: [notifications.md](../../docs/features/notifications.md). |
| `shell/office.rs` | "Open in PowerPoint" (`office_open`, `office_trip`, `office_trip_resolve`; event `office-trip`). **The host is the caller's own scope, never an argument** (own-host: `require_target` on it refuses a window mid-navigation). A local window's deck opens in place (`local_file_path`; macOS `open -b com.microsoft.Powerpoint`, else the default app). Another host's goes on a **round trip**: a working copy downloaded through a ticket into `<data dir>/office/<alias>/<16 hex of sha256(path)>[.n]/` (the data dir, not `~/Library/Caches`: macOS may purge a cache, and a copy can hold a save the host hasn't received) (a fresh directory each time, never one PowerPoint may have open), a 2 s metadata poll, and each save that holds still for two polls and is a complete zip streamed back through `PUT fs/file/stream` **with `expect_hash` on every upload** (the copy choice goes to a name the host reported free). A 409 turns the trip `conflict` and **holds every later save until the person chooses** (overwrite under the 409's hash, save as a copy, open theirs); nothing overwrites a changed host file. A 409 that reports the hash of the save being sent is that save already on the host (its upload arrived, its answer was lost): saved, not a conflict (`host_has`). **The remote allowlist is macro-free** (`.pptx/.ppsx/.potx`; `.pptm` only from this machine). "done" is refused while the working copy holds what the host lacks. Trips persist tokenless in `office-trips.json` (≤ 32, atomic; a record whose working copy lies outside `office/` is dropped) and resume at launch, so a save made while the app was closed uploads. Events reach that host's windows only. While PowerPoint has a remote deck's working copy open, the trip tells its host the deck is held (`sync_hold`: `POST fs/hold`, refreshed every 30 s, released on close, "save as a copy" or done; an older host's 404 stops it silently), so a plugin on the host never writes over a deck being edited here. Waiting for PowerPoint to open a deck not yet seen open holds it for at most 2 minutes (`APP_OPEN_WAIT_MS`; claimed again if the owner file shows later), and a tick's hold calls start only for 6 s (`HOLD_PASS_BUDGET`, continuing next tick where they stopped), so a stalled host delays uploads by at most that plus one trip's calls. Pure state machine (`step`, `overwrite`, `save_copy`, `may_finish`) over `Disk` + `Remote` traits, unit-tested with fakes. |
| `shell/native_view.rs` + `shell/native_view/mac.rs` · `win.rs` | Pane views: a page a pane shows (an HTML preview, the browser pane) rendered by a web view the shell owns. This row is the macOS half; Windows has the same commands and events over WebView2 ([Pane views on Windows](#pane-views-on-windows)). `native_view/bridge.rs` holds the platform-neutral half of the bridge (message meaning, the navigation and popup policy, the shell's calls into it); each platform brings the message text in, carries script calls out and answers five hooks, `view_state`, `with_bridge`, `intercept`, `load_later` and `js`. On macOS it is a `WKWebView` the shell creates and adds as a subview of the window's own web view, over the pane's rect — its own web process, so a heavy page can't freeze the window (a 40 MB report did, 2026-11-04). **Not a Tauri child web view:** Tauri counts a window as a webview window only while every web view in it carries the window's label (`Window::is_webview_window`), so a child would make `get_webview_window` — and `deliver_to`, prompts, every window lookup — miss that window. Commands `native_view_show/place/close/snapshot/chip/command/region/nav/drive`, scoped to the calling window's own views (main-thread registry in `mac.rs`); `nav` also carries page zoom (`zoomin`/`zoomout`/`zoomreset`, browser steps in pure `zoom_step`), and a view other than an embed card allows a trackpad pinch (`allowsMagnification`). `native_view_drive` is the agent browser's app engine (#273): actions parsed and bounded in pure `drive.rs` (unit-tested: parsing, the US key map, the injected-input ledger, the eval wrapper), done natively in `mac/agent.rs` — real NSEvents to the view's responder methods (hover through its tracking-area owner, paced keys via tokio sleeps between main-thread hops, CGEvent pixel wheel), the window's first responder put back after each action; paced keys and drag steps stop with `paused by the user:` once the user touches the page. **Evals never run in the bridge's world** (its message handler would let a script post a `link` the shell opens in the user's browser, chords, references): `isolated` is a content world of the agent's own (`chimaera-agent`, nothing of the shell's in it) or `page`; throws come back as messages. Native-menu guards (an NSMenu runs a nested loop on the main thread): no right button, ctrl-click refused, a click/drag press on a popup `<select>` or color input refused after an agent-world hit test, Enter/Space/arrows on a focused popup select refused. WebKit re-sends a keyDown the page leaves unhandled to `[NSApp sendEvent:]` (menu equivalents, then the window's first responder — Chimaera's UI): injected keyDowns are remembered (retained 30 s) and a wrapped app `sendEvent:` drops them; an agent's own view also ends its responder chain at a sink. Clipboard chords (⌘C/X/V, ⌃V) are refused. An agent's own view frames only `about:`/`data:`/`blob:`, its daemon's `/proxy/`, `/raw/`, and that daemon's app origins (`agent_subframe`). Screenshots at one image px per CSS px, PNG or JPEG, encoded off the main thread (full page grows the view off-bounds, ≤ 8000 px); the bridge's console/network rings (bridge calls time out after 5 s); the agent cursor; `instrument`/`uninstrument`. `native_view_show` with `agent` adds the page-world recorder (`chimaera_core::PANE_AGENT_JS`) and treats the bridge's focus/link/chord/selection reports — and the page API's `page_send`/`page_draft` — as the agent's (dropped; also for 2 s after each injected action on a shared pane), so an agent's injected click never sends a message as the user. Take-over: the bridge reports trusted input (`input`, never forwarded), matched against the view's injected FIFO; an unmatched one is `{kind:"user_input"}` on the owner. `native_view_command` hands the page API a host's word (web views' `data`, `visibility`, `theme`: JSON text the bridge dispatches as a `chimaera:host` event in the page's world); `forward` drops the page's `web_act`/`web_reference` while an agent drives the view, like its other page messages. The main frame loads only the owner's daemon origin under `/raw/`, `/proxy/` or `/web/` (a plugin's page under its grant), or any path on an app origin of that daemon (`http://<label>.localhost:<the owner's port>`, `shell.rs` `app_navigation_allowed`; `native_view_show` takes the same) (`main_frame_policy`, pure `decide`): a proxied app's root-form navigation on the daemon origin goes back under its `/proxy/{id}`, a clicked link elsewhere goes to `open_external`, a script's own navigation away is cancelled; popups never open a view. The pane bridge (`chimaera_core::PANE_BRIDGE_JS`) is a user script in a content world of its own plus a `chimaeraPaneView` message handler, added before the first load; its messages become `native-view` events on the owner only (`deliver_to`). A view's own crashed process is reloaded. Each view sits in a clip box (an embed card is cropped to its scroller, `clip_box`); a passive view's wheel goes to its owner page through one app-wide local `NSEvent` monitor, and a pointer move over any shown view goes to that view's tracking-area owner alone (`move_monitor`): AppKit hands a move to every tracking area under the pointer, and the owner web view's covers the view, so both web processes set the cursor and it flickered. Views close with their owner's page (`owner_page_load` on Started) and window (`Destroyed`). Closing a view ends its web process at once (`end_process`: WebKit's `_killWebContentProcessAndResetState` SPI, delegates cleared first so the termination it reports synchronously never reloads a closing view, skipped when any other web view in the app's windows reports the same pid, `window_pids`): left to itself, a busy process exits only once it handles the close message (a 9.5 GB report: ~4 min). On Linux `native_view_show` refuses and the page keeps its iframe. |
| `shell/mission_control.rs` | macOS: whether Mission Control / App Exposé is open, as the `mission-control` event to every window (the page shows its name card). No public API and no page-side signal: one thread polls the on-screen window ids (`CGWindowListCreate`, cheap) every 250 ms, 50 ms while open, and describes an id (owner/layer/size, no permission needed) only once, when first seen (`Seen`, bounded): describing can stall the window server for 30–130 ms, a visible hitch. Its own autorelease pool per read (the thread has none). Open = a Dock window at layer 18; closing = a 1×1 off-screen Dock window at layer 0 (~0.25 s before the layer-18 one goes); a full-screen layer-0 window is a hover, not a close. Pure `spread` decides, unit-tested on traced shapes. |
| `shell/print_frame.rs` | macOS: a page's `window.print()` (the slides' and documents' print buttons, each in a one-off same-origin iframe). WKWebView drops it unless the UI delegate answers WebKit's `_webView:printFrame:pdfFirstPageSize:completionHandler:`; this adds that method to wry's delegate class at runtime, re-assigns the delegate (WebKit reads its hooks on assignment), and prints just that frame through the system panel as a sheet. The completion runs only when the panel is done — the page's `print()` blocks until then, and a synchronous run deadlocks. SPI with a fail-closed `respondsToSelector:` check. |
| `notify.rs` | The platform notifier: macOS `UNUserNotificationCenter` + click delegate + dock tile (needs a signed `.app` — unbundled dev builds degrade to none), `notify-rust` on Linux. Identifiers encode the click route. `notify/win.rs` (Windows): WinRT toasts posted directly (`ToastNotificationManager`), always silent, with the bundled WAV played by the app (`PlaySoundW`) only when Windows would have sounded the toast (notifications on, `SHQueryUserNotificationState` accepting, the app's `SoundFile` switch not blank); a tag (FNV of the identifier: tags cap at 64 chars) + group `chimaera`, so `remove` takes toasts back; clicks from the popup's `Activated` event, and from the notification centre through the toast activator: an `INotificationActivationCallback` class registered in-process only (`CoRegisterClassObject`, no registry), handed the toast's percent-encoded `launch` identifier; a repeat of one click within 3 s is dropped. `notify/taskbar.rs` (Windows): the Dock badge's stand-in, the taskbar button's overlay icon (`ITaskbarList3::SetOverlayIcon`, a drawn red disc with the count, "9+" past nine, at the window's small-icon size, with an accessible description; each icon drawn once per label and size and kept, since Explorer copies it after the call returns) on every window, re-applied on Explorer's `TaskbarButtonCreated` through a window subclass; the bounce is a flash of the most recently focused window. `notify/toast_identity.rs` (Windows): the AppUserModelID — the installed build's bundle identifier, which its installer shortcuts carry, or an unbundled build's own id on a per-user Start-menu shortcut it keeps (`chimaera-dev\<id>\chimaera-dev (<checkout>).lnk`; an HKCU `AppUserModelId` key alone does not get a toast shown); also set as the process's explicit id at launch. Each id has its own activator CLSID (`activator_clsid`), written into the dev shortcut and added to the installer's shortcut when that file is writable (a per-user install; an all-users shortcut stays as it is and only popup clicks route). The id is used only once a shortcut carrying it is found or written: Windows silently drops a toast under an id it cannot resolve, so otherwise toasts keep Windows PowerShell's id (a debug build started with `CHIMAERA_DEBUG_TOAST_SHORTCUT_FAIL` set takes that path, to see it live). |
| `windows.rs` | The per-window registry (round-trips window↔workspace, and each window's frame; on Windows also its physical position, maximized state and the monitor it is maximized on, all serde-default so older files load; `fullscreen` too: a full-screen window keeps its frame and `maximized` from before, so leaving full screen returns to them, and `open_shell_window` re-enters full screen after placing and maximizing). Repeated ids load once (the first record wins). `fit_to_work_area` / `settle_after_move` / `on_a_work_area` / `restore_areas`: the pure fit of a frame onto one monitor's work area, its second half after the move (the size only ever reduced, in the pixels of the monitor the window is on now), whether a saved position touches a present monitor, and which areas a restored window may use; all unit-tested on every platform, mixed scales included. Windows-only items carry `cfg_attr(not(windows), allow(dead_code))`. |
| `update.rs` | The auto-updater intent chain (consume-once, expiry) + the kept outcome of every signed-update check (`status`/`check`, behind `app_update_status`). |
| `wsl_beta.rs` | The landing for someone who updated from the WSL2 beta (`wsl_beta_status` / `wsl_beta_dismiss` / `wsl_beta_stop`, local windows only). Detection is a file and a registry read, never `wsl.exe`: the beta's `wsl.json` in the data dir (distro + pinned user), and whether `HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss` still lists that distro; once per process, silenced by `wsl-beta.json`. The stop runs only on a click: the WSL package's own `wsl.exe` (`HKLM\Software\Microsoft\Windows\CurrentVersion\Lxss\Msi` `InstallLocation`, never the System32 launcher), `--list --running` first (no VM boot), then a TERM-and-wait script in the distro, each call under a hard deadline. A debug build reads a test key named by `CHIMAERA_DEV_WSL_REGISTRY` instead (distros as subkeys, `Msi\InstallLocation`). The module header says when it goes: in the release after the one that retires the WSL2 client. |
| `menu.rs` | The menu bar (macOS, Linux). Windows has none: the page's title bar opens the same menu, and its shell-owned items come back through `menu_action` into `run_for_window`/`run`, the handler a native click runs (Quit and New Window from a local page only; `menu_action` and `menu_state` are an error off Windows). On Windows WebView2 keeps keystrokes from the page anyway, so the page runs the page-owned chords itself (`menuChord` in web-ui `shared/keys.ts`), and New Window and Quit carry no accelerator there. Page-owned items reach the focused window as a `menu` event; Reload Window instead evaluates a fixed script (`RELOAD_WINDOW_JS`) that calls the page's reload hook, so a page that never booted (no listener) still reloads. Settings… is enabled for any focused daemon window, Home included (`shell::focused_daemon_open`, per window `daemon_window_open`); a login-node terminal window (no settings surface) disables it. Help (last on every platform; the app's Help menu on macOS; the page-drawn menu's Help on Windows, through `menu_action` from any window) opens the repository, a prefilled bug report (`help_url`: the version and OS name only) and the release notes in the default browser. |
| `telemetry.rs` | The anonymous active-install count ([feature](../../docs/features/telemetry.md), [TELEMETRY.md](../../TELEMETRY.md)): the pure gate `decide`, the week/month flags, the `Payload` (its key set is pinned by a test), `telemetry.json`, and `tick`, run on the count's own schedule (`spawn_schedule`: 30 s after start, then every 6 h) and when the switch is turned on. It does not wait for the Home notice: the count is opt-out. The only network call it makes is that ping; the daemon crates make none. |
| `tray.rs` | The menu-bar / system-tray status item (`tray-icon` feature). |

## Pane views on Windows

`shell/native_view/win.rs` (+ `win/agent.rs`, `win/geometry.rs`: the pure placement of a view's two windows from CSS px, the scale and the page origin, `win/devtools.rs`: the DevTools-protocol calls, `js` over `Runtime.evaluate`, the isolated worlds and capture of a view that may be asleep) is the Windows half of
`shell/native_view.rs`: the same nine commands, the same `native-view`
events, the same navigation policy (`main_frame_policy`, `agent_subframe`),
over WebView2.

- **Hosting.** A view is an `ICoreWebView2Controller` the shell makes from the
  owner web view's own environment (`with_webview` → `environment()`), so it
  shares the window's browser process and profile and gets a renderer of its
  own. Not a Tauri or wry child web view, for the reason in the row above. It
  sits in a clip-box child window (class `ChimaeraPaneView`) of the top-level
  window, above wry's container and just below the title bar's caption-button
  window (`apply` inserts it after `title_bar::caption_window`; that window
  re-raises itself when the window resizes), so the corner's input stays the
  buttons' whatever a view covers; the controller's bounds inside the box keep
  the page at the pane's rect while the box crops it (an embed card). The box
  is not a child of wry's container: that window hands its focus to its first
  child.
- **Geometry.** Rects arrive in CSS px of the owner's page. Physical px =
  the owner controller's `RasterizationScale` × `ZoomFactor`, from the owner's
  bounds in the window (`owner_metrics`, `layout`; unit-tested). A subclass on
  the top-level window tells each view when the window moves
  (`NotifyParentWindowPositionChanged`, for its popups) and re-places them
  after `WM_DPICHANGED` (once the window procedure has returned, and again
  300 ms later). The box never reaches into the page's 34 px title row while
  the bar shows (`below_row`, whatever rect the page sends; the page keeps its
  place, as in a cropped card): the row holds the tabs and the window buttons,
  and the caption window draws nothing of its own. The bar coming or going
  lays the window's views out again (`native_view::title_bar_changed`). A box
  is found by its view, never by walking the window's children; the one
  sibling looked up is the caption window, by its class.
- **Hidden views.** A hidden pane (a background tab, a menu over it) hides the
  box and sets the controller's `IsVisible` off, so its page stops drawing
  as a background browser tab does. WebView2 answers neither a capture nor
  injected input for a view that does not draw (a press would land late,
  when the pane shows again, and read as the user's), so: a capture
  (`capture`: the page's still, a screenshot) turns drawing on for its
  length, behind the hidden box; and a pane an agent drives stays drawing
  while hidden until 30 s after the agent's last action, or until the agent
  lets go of it (`wake`, `rest`, `AWAKE_FOR`; `uninstrument`). An
  agent's own page is never hidden: it sits past the window's edge at full
  size and draws at full rate there, with the window minimized too.
- **No ceiling on views here.** The shell makes every view its window's page
  asks for and counts none: the limits are the page's and the daemon's. A
  window has one view per visible HTML or browser pane (a background tab's
  view is kept, asleep), a window keeps at most `LIVE_MAX` embed cards live
  (`web-ui/src/lib/shared/embed/liveViews.svelte.ts`), and the daemon caps
  agents' views (`APP_VIEWS_MAX`, and it closes idle ones). A second
  ceiling in the shell would only disagree with those.
- **The bridge's world.** WebView2 has no content worlds; its DevTools
  protocol does. The bridge is `Page.addScriptToEvaluateOnNewDocument` with
  `worldName: "chimaera"`, and its way out is `Runtime.addBinding` scoped to
  that world (`executionContextName`): the page's own scripts see neither the
  bridge object nor the binding, so a page cannot forge a chord, a link click,
  a selection or a page send. Messages arrive as `Runtime.bindingCalled`. The
  shell calls in with `Page.createIsolatedWorld` (which answers the existing
  world) + `Runtime.evaluate`. `chrome.webview` is never used: it lives in
  the page's world. An agent's evals run in a second world (`chimaera-agent`)
  with no binding, or in the page's. The page and the bridge share only the
  DOM, as on macOS: `chimaera:page` / `chimaera:rec` / `chimaera:host` events
  with string details.
- **Keys and focus.** The view's browser accelerators, zoom control and
  script dialogs are off; chords come back through the bridge's `key` event
  and the page replays them, so F5, Ctrl chords and the Alt chords reach the
  workbench from a focused view. A text field in the page keeps its own
  editing chords (Ctrl+Shift+Arrow, which is also the workbench's pane-focus
  chord; Ctrl+Backspace; redo): the bridge's `chordRule` does not pass
  those on while the focus is in one. A closed shadow root hides the field:
  for a focused element that could be its host, the bridge asks the document
  whether its selection is in editable text. `nav` steps `ZoomFactor` through
  `zoom_step`. A view that hides or closes while it has the keyboard gives
  focus back to the owner's page.
- **Passive wheel.** Chromium never chains a wheel out of one window into
  another. For a passive view (an embed card) the bridge holds trusted wheels
  back and posts them (`passive`), and the shell plays each into the owner's
  page at the same point (`Input.dispatchMouseEvent`), where it scrolls the
  transcript.
- **Navigation and crashes.** `NavigationStarting` runs the policy (a rescue
  is cancelled and loaded again after the event returns);
  `FrameNavigationStarting` refuses `file:` and, in an agent's view,
  anything `agent_subframe` refuses; `NewWindowRequested` never opens a
  window. A renderer that exits is reloaded at most twice a minute, then the
  owner gets `crashed`; so does a view the shell could not make.
- **"After the event returns" needs `later`.** `run_on_main_thread` called
  on the main thread runs its closure at once (tauri-runtime-wry's
  `send_user_message`), so from a WebView2 event or a window procedure it
  defers nothing. `later` goes through the async runtime first: the rescue's
  `Navigate`, the reload after `ProcessFailed` and the re-layout after
  `WM_DPICHANGED` all use it.
- **What a view may ask of the machine: nothing.** In every view, a user's
  pane included (an agent drives a shared pane with trusted input, and a
  grant would stay in the profile the app's own page shares): permission
  requests are denied and the denial is not saved (`SetSavesInProfile(false)`:
  WebView2 saves an answer in the profile by default, as that origin's from
  then on, and in path mode a proxied page has the workbench's own origin),
  downloads cancelled, external URI schemes
  (`mailto:`, `ms-…:`) never launched (`LaunchingExternalUriScheme`), a
  basic-auth challenge cancelled (the server's 401 page shows), a client
  certificate request answered without one, and `window.print()` does
  nothing (a page-world script; WebView2's print preview would hold the
  page's script until closed). Web messages, host objects, autofill and
  password autosave are off. The one way out is `open_external`, http and
  https. This matches the macOS views, which have none of these either.
  One thing a view does not undo: a grant already saved for an origin (the
  user allowed the workbench the microphone) answers without the event, so
  in path mode a proxied page in a view has it too, as it does in the
  framed pane and in a browser. Path mode is the workbench's origin
  ([browser pane](../../docs/features/browser-pane.md#key-constraints)).
- **Agent driving** (`win/agent.rs`). Input is `Input.dispatchMouseEvent` /
  `dispatchKeyEvent` / `insertText` on the view's page, in CSS px at any
  page zoom: trusted events for the page, nothing on the desktop moves and
  keyboard focus stays where the user has it
  (`Emulation.setFocusEmulationEnabled`, turned off again in a user's pane
  when they really focus it). Screenshots are `Page.captureScreenshot`; a
  full page is captured beyond the viewport, and the clip's scale is the
  display's scale without the page's zoom. The answer (tens of MB for a full
  page) leaves the UI thread as text and is read on a blocking worker.
  Ctrl+C / Ctrl+X / Ctrl+V and Shift+Delete are refused (`drive.rs`
  `touches_pasteboard`); the popup-`<select>` and color-input guards hold as
  on macOS. A ctrl-click is sent (it is the context-menu gesture only on
  macOS).
- **Linux** has no pane views yet: [issue 491](https://github.com/martinappberg/chimaera/issues/491).

## The command lockstep

**The command list is a lockstep** the type system does NOT fully enforce, so a
drift only surfaces at runtime: `shell.rs` `generate_handler!` ↔
`command_manifest.rs` (consumed by `build.rs` + runtime grants) ↔ committed `permissions/autogenerated/*.toml`
(plus the `native.ts` wrappers + event-name strings). Add/rename a command in all
of them and class it in `COMMAND_AUTHORITY`; `cargo test` (`shell::surface_tests::
the_command_lockstep_holds`) checks handler ↔ manifest ↔ toml files ↔ `native.ts`
and that the app has no static capability, and `npx tauri build` (the app.yml
path) remains the full check. Daemon-served pages include REMOTE hosts' UIs,
so no grant is static: each daemon window receives a capability for its exact
volatile label + current loopback port; the navigation guard advances with
reconnects so stale granted ports cannot
be revisited after reuse. For the same reason there is no `capabilities/`
folder: `build.rs` hands tauri-build its glob explicitly, because the default
watches that folder unconditionally and cargo treats a missing watched path as
changed, which recompiled the crate on every build. It watches the folder only
if one exists.

## The single-instance plugin stays first

**The single-instance plugin must stay first** in `shell.rs`'s builder. The
shell owns process-global window persistence, tunnels, and askpass state; two
app processes would race and corrupt that ownership. A repeated launch raises
an existing window instead.

## Version stamping

**Version stamping matches the literal `0.0.1` sentinel** via `sed` across
`tauri.conf.json` + `crates/chimaera-app/Cargo.toml` + root `Cargo.toml` (release
reads `chimaera-core::VERSION` to fetch the matching remote daemon). If any of
those holds a non-`0.0.1` value, the sed silently no-ops → ships the wrong version.

## Signing, notarization and the plugin smoke

Updater signing is release-only (`TAURI_SIGNING_PRIVATE_KEY*`); the PR build
(`app.yml`) needs no key. macOS code signing runs ad hoc on PRs and uses
Developer ID + notarization on releases, both with the hardened runtime.
`scripts/build-macos-release.sh` is tauri-action's build command: it checks
the certificate/team, stapled ticket, Gatekeeper, and plugin execution on
the finished app, then calls `scripts/notarize-macos-dmg.sh` to notarize and
staple the DMG and check its signature and Gatekeeper acceptance before the
action can publish it. The DMG's notarization is separate from the app's.
Credential setup:
[releases.md](../../docs/agent-guides/releases.md#macos-signing-and-notarization).
Windows Authenticode signing (Azure Artifact Signing) stays off until its
repository variables are set. When on, the release injects
`bundle.windows.signCommand` (`scripts/windows-release-signing.mjs`) through
`--config`, never through `tauri.conf.json`. A gate then checks the signatures
of the installer and the app it carries, and the updater `.sig` over the signed
installer, before upload:
[releases.md](../../docs/agent-guides/releases.md#windows-signing-azure-artifact-signing).
Keep `Entitlements.plist` wired into the bundle:
Wasmtime 49 uses mmap/mprotect, so `allow-jit` alone cannot authorize its code
pages. Missing `allow-unsigned-executable-memory` kills the daemon with
`CODESIGNING / Invalid Page` on the first plugin call, even when compilation
succeeds. Verify plugin execution in the signed bundle with
`node scripts/smoke-macos-plugins.mjs` after `bash scripts/build-plugins.sh`.
Both app PR CI and the macOS release job run it before publishing artifacts.
The smoke launches a copy outside Cargo's target directory, where a release
daemon pins its agent hook. It checks that the hook runs the expected build
with a separate file identity from the app. A hard link can change the path
macOS uses to check the running app's folder permissions.
`app.yml` is not a required check, so a red smoke there does not block a
merge; the release job then fails at it and publishes nothing. Its expected
answer is the daemon's pinned Knowledge response
(`chimaera-server/src/tests/fixtures/knowledge/mycelium.json`), so a fixture
change that re-blesses that file needs no edit to the smoke.
Ordinary `cargo test` binaries cannot catch hardened-runtime kills of the
app's `--daemon` process.
