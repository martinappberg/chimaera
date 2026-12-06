# chimaera-core — the shared foundation crate

Orientation for coding agents. The leaf crate every other crate depends on:
on-disk lifecycle records, build/version identity, per-user directory resolution,
login-shell resolution, the token/id generator, and the shell-integration scripts.
Parent map: repo-root [AGENTS.md](../../AGENTS.md).

## The invariant that defines this crate

**core depends on NOTHING internal and owns no transport implementation.** No
axum, no tokio runtime, no websocket, no server/pty/agent/remote dependencies.
It does contain shared serializable cluster and job-host API types in
`cluster.rs`; their wire shapes are public contracts. A type belongs here when
it is shared and can stay free of the daemon's machinery.

**core is a path-dep of TWO workspaces** — the root daemon workspace AND the
standalone `crates/chimaera-app` (Tauri) workspace. Any change to core's
`Cargo.toml`/features must keep it building in **both** (the app pins concrete
versions). Run `cargo test` in the app workspace too when you touch core deps.

## File map

| File | What it owns |
|---|---|
| `lib.rs` | `Manifest` + `Handoff` (the daemon's on-disk lifecycle records), `VERSION`/`REPOSITORY`/`BUILD_ID` + build-match helpers (`builds_match`, `build_ref`, `parse_version`, `release_is_newer`), `managed_agents_dir` (user-scoped, ignores `CHIMAERA_DATA_DIR`) + `data_dir`/`config_dir`/`runtime_dir` (honoring `CHIMAERA_HOME`, and `CHIMAERA_DATA_DIR`/`CHIMAERA_RUNTIME_DIR` for a cluster workspace job's daemon), `login_shell` (+ pure `resolve_login_shell`), `generate_token`, `ensure_private_dir` (create 0700, or prove an existing dir is a real directory owned by the euid with no group/other bits; never chmods — for predictable names under a shared `/tmp`). |
| `proc.rs` | Cross-platform process control: `ProcessTree` (a process group on Unix, a Job Object on Windows; a terminal's tree ends with its session via kill-on-close, and `allow_breakaway` lets only an explicit `CREATE_BREAKAWAY_FROM_JOB` spawn leave it (never silent breakaway: ordinary descendants still end with the tree); `hangup` is what a closed ssh session does to its command — `SIGHUP` to the group, the job ended on Windows — used by `chimaera relay`; `alive`: a group probe, or the job's active-process count), `JobLimits` (per-process memory, CPU time, below-normal priority; no per-file size limit on Windows), `pid_alive`, `terminate_pid`/`kill_pid`, `spawn_detached` (the daemon launch: `DETACHED_PROCESS` + new process group + breakaway on Windows), `end_with_owner`, `take_ctrl_c` (Windows: a new process group ignores Ctrl+C and passes that on; the PTY clears it before each spawn). There is no graceful SIGTERM on Windows: the daemon's `POST /api/v1/stop` stands in. |
| `paths.rs` | Path vocabulary shared by the daemon and clients: `wire_path` (forward slashes, no `\\?\` prefix on a drive or UNC path while any other verbatim path such as `\\?\Volume{…}\x` is kept whole, upper-case drive `C:/x`, UNC `//server/share/`; Unix paths unchanged), `canonicalize`, `home_dir`, `expand_tilde`, `find_on_path` + `is_executable` (PATH + PATHEXT on Windows, tried unless the name already ends in a PATHEXT extension: `python3.12` finds `python3.12.exe`). |
| `pane_bridge.js` (`PANE_BRIDGE_JS`) | The pane bridge: the one script that reports a shown page's selections (with the nearest heading), focus, chords the page left alone (⌘/Ctrl, and off macOS a function key or Alt; never a text field's own caret, delete, redo or paste chords while the focus is in one: `chordRule`, unit-tested by web-ui's `shared/paneBridgeChord.test.ts`) and URL/title, draws the reference pill in a closed shadow root, and answers `region`/`chip` calls. Two transports: the app injects it into a script world of its own in a native pane view (`chimaera-app` `shell/native_view/`: a WebKit content world in `mac.rs`; in `win.rs` a DevTools isolated world, where the shell defines the same `chimaeraPaneView` handler over a binding only that world has); the daemon appends it to a framed HTML preview asked for with `?bridge=1` (`chimaera-server` `fs.rs`, `PageTail::Framed`, followed by the page API), where it posts to the parent window. Native views only, it also relays the page API's `chimaera:page` events: `page_send`/`page_draft` only within 1.5 s of a trusted pointer press or Enter/Space, one per press (it consumes the press); `page_size` (ten a second, the latest always delivered), `page_themed`; and trusted `hover` in or out for both transports. Acts only on trusted events. Native views only, web/1: it also relays `web_act` and `web_status` (no press, ten a second), `web_answer` (no press; ≤ 64 KiB, its call id in `call`, never `id`), `web_reference` (after a press, like `page_draft`; its crop a data URL or a rect), and its `command(json)` hands the host's word (`data`, `visibility`, `theme`) to the page API as a `chimaera:host` event. Native views only, for the agent browser ([feature](../../docs/features/agent-browser.md)): the console/network rings (300 entries each, capped entries, ids from 1; `rings({console_since, network_since})`) that `pane_agent.js` fills through `chimaera:rec` events, the agent cursor and click ripple (a second closed shadow root, `pointer-events: none`), and trusted `pointerdown`/`keydown`/`wheel` reported as `{kind:"input"}` so the shell can tell the user's input from its own (take-over). Native views only, for an embed card on Windows: `passive(on)` holds trusted wheels back from the page and posts each as `{kind:"wheel"}` for the shell to play into the owner's page (Chromium never chains a wheel out of a window; WebKit's shell does that itself and never asks). None of it exists in the framed transport. |
| `page_api.js` (`PAGE_API_JS`) | The page API, `window.chimaera`, in the PAGE's own world (its convenience, never a boundary): the app's theme as `--ch-*` variables on the root (from the URL's `chimaera-theme`, base64url JSON, and the host's `theme` command), `theme`/`onTheme`, web/1 ([feature](../../docs/features/web-views.md)) — `kind` (`plugin` under `/web/`, else `agent`), `url` (a plugin page asks its grant's `~url`; an agent page builds `/webdata/{key}/…` from the `chimaera-key` its host put in its URL, refused above its folder), `reference` (a Blob in a frame, a data URL or a rect in a native view), `visibility`/`onVisibility`, `data`/`onData`, `act`, `status`, `save` (a POST to its grant's `~save`), `handle(method, fn)` (API 0.4: a host `call` command `{id, method, args}` runs `fn` and posts `web_answer {call, ok, value | error}`, ≤ 64 KiB; a call before its handler waits ≤ 15 s), the host's commands (a frame's message, a native view's `chimaera:host` event) — and `send`/`draft`, which post `page_send`/`page_draft` — to the parent for a framed page, else as a `chimaera:page` DOM event the native bridge relays only after a fresh trusted press, one per press. The daemon appends it after the bridge for `?bridge=1` and alone for `?api=1` (`chimaera-server` `fs.rs`, `PageTail`). |
| `pane_agent.js` (`PANE_AGENT_JS`) | The page-world recorder for a pane view an agent drives: wraps `console.*`, catches `error`/`unhandledrejection`, failed or slow (≥ 1 s) `fetch`/`XMLHttpRequest`s and the number in flight, and failed resource loads, and hands each note to the bridge's rings as a `chimaera:rec` CustomEvent whose `detail` is a JSON string (a string crosses script worlds). The app injects it at document start into agent views and into a shared pane on `instrument` (`chimaera-app` `shell/native_view/mac.rs`, `win.rs`); never served to a framed preview. Runs in the page's own world, so the page can forge it: its notes are the page's testimony, never something the shell acts on. Every wrapper calls through to the original. |
| `shellint.rs` + `shellint/` | The shell-integration subsystem (builds on Windows too; `integration.ps1` is the PowerShell script — OSC 133/633;E/7): materialize OSC 133/633/7 scripts, compose per-shell launch argv/env, and the remote-install snippet. A zsh or bash terminal is a login shell (`zsh -l`; bash's init file `BASH_INIT` reads the login files itself, then `~/.bashrc` unless the profile sourced it), ending with the shim dir back in front of PATH and the environment prelude ([feature](../../docs/features/terminals.md#what-a-terminals-shell-reads)). A PowerShell terminal on Windows does the same after the user's `$PROFILE`: `integration.ps1` puts the shims back in front and dot-sources `CHIMAERA_PRELUDE` once (`ShellLaunch.sources_prelude`), so a terminal and an agent see one environment. Bash folds an indexed `PROMPT_COMMAND` array into one newline-joined string, every entry in order, so the DEBUG re-arm always runs last. |
| `chimaera_web.css` (`WEB_CSS`) | `chimaera-web.css`: the app's look for a page's own controls (buttons, `.ch-primary`, inputs, `.ch-toolbar`, `.ch-card`, `.ch-table`) from the `--ch-*` variables; served at `chimaera:web.css` (`/lib/{ticket}/~css`). |
| `slurm.rs` | The scheduler vocabulary, pure: `Scheduler`, the `squeue`/`sinfo` format strings + parsers (`Job`, `Partition`; `%S` rides `Job.start`, kept off the daemon's `/compute` wire; rows without it still parse), Slurm's duration grammar (capped at `MAX_DURATION_DAYS`, never overflowing), `clean_tool_stderr`, partition access from `sacctmgr` associations + `scontrol show partition` (`usable_partitions`), refusal classification, `LaunchSpec` (validation, `sbatch`/`srun` argv), job names. Shared by the daemon and every client; nothing site-specific, ever. |
| `cluster.rs` | A cluster's own folder on its shared home (`cluster/`): `ClusterConfig` (`cluster.json`: workspaces, saved setups, the last setup, rules for agents, learned facts), `ClusterFacts`, a job's records (`j/<id>/`: `JobRecord` `job.json`, `HostRecord` `host.json`, `HostingRecord` `workspaces.json`), `WorkspaceSeed`, job-host's API types (`HostedState`/`HostedWorkspace`/`JobHostStatus`/`HeldElsewhere`), the job script (`job_script`: `exec`s `chimaera job-host`), `browse_state`, `job_host_nodes` (the nodes this account's newest jobs' job-hosts run on: what `chimaera relay` may connect to beyond the login node) / `browse_dir` (what `chimaera browse` prints — read-only, bounded: `--state` stats every job folder but reads the JSON of only the newest `BROWSE_MAX_JOBS`), `expand_path` (no shell), id makers/validators, and the env names job-host gives each workspace chimaera (`CHIMAERA_DATA_DIR`, `CHIMAERA_RUNTIME_DIR`, `CHIMAERA_CLUSTER_WORKSPACE`, `CHIMAERA_HOST_PRELUDE_FILE`, `CHIMAERA_AGENT_RULES_FILE`, `CHIMAERA_CLUSTER_FACTS_FILE`). |
| `test_support.rs` | Tests only (this crate's `cfg(test)`, and the `test-support` feature the other crates' dev-dependencies turn on; no shipped build has it): `temp_path(name)`, a path under the system temp folder that is removed, file or folder, when the calling test's thread ends, pass or panic, and once more when the test process exits (unix `atexit`: a daemon thread no test joins can make a folder again after its test). Windows has no exit sweep: a path a process still holds a file in (a browser being torn down) goes to a hidden PowerShell, started with no handle inheritance so no output pipe waits on it, that retries for about 2 minutes after the test process is gone. A path two tests share goes when the last of them ends. `CHIMAERA_TEST_KEEP_TMP=1` keeps everything for a look after a failure. |

## Invariants / gotchas

- **`generate_token` is the general-purpose random-hex source**, not just auth: the
  server slices it (`[..8]`/`[..16]`/`[..32]`) for session/ticket/workspace ids and
  agent keys. Don't narrow its contract to "tokens."
- **`Manifest` is atomic + 0600.** Written through a unique `create_new` temp opened
  at mode 0600, then renamed, because it carries the bearer token. `Manifest.build`
  serde-defaults to an ancient sentinel so an
  old manifest still parses.
  `Manifest.runtime_leases` defaults false: old daemons do not protect managed
  agent packages, so automatic package cleanup defers while their manifest is live.
- **A manifest's pid means something only on the node that wrote it.** HPC login
  nodes share `$HOME`, so every node reads the same file: check `written_here()`
  (`this_node()` vs `hostname`, via `same_node`) before trusting `is_alive()`, and
  remove with `remove_if_owned()` (same node + pid + start) so a daemon never unlinks
  another node's live record.
- **`Handoff` is consume-once, ~120s fresh, 0600**, and is written only by the
  **daemon itself** — at listen time, refreshed every `HANDOFF_REFRESH_SECS` (30 s)
  while it serves, and at its graceful shutdown — not by "the app/connect". So a
  crash restart within the window keeps port + token like a planned one; a daemon
  dead longer than the window leaves a stale record and its successor mints a
  fresh token — so a crash no longer rotates the token (at rest the manifest beside
  it already holds the same token at 0600). Keep the refresh period at most half the
  window (a const assert). `Manifest::load_at`/`Handoff::write_at`/`consume_at` take
  explicit paths for tests.
- **`CHIMAERA_HOME` moves only the daemon's bookkeeping dirs.** Spawned shells/agents
  keep the real `$HOME`, so `~/.claude` auth still works under an isolated daemon.
  Unstamped dev builds default to `~/.chimaera-dev`; release builds use
  `~/.chimaera`. `CHIMAERA_DATA_DIR` / `CHIMAERA_RUNTIME_DIR` override the
  corresponding paths for cluster workspace daemons.
- Dir resolvers are **best-effort**: on `create_dir_all` failure they `warn!` and
  still return the path (callers fail on the later read/write). Don't `panic!` in a
  dir resolver.
