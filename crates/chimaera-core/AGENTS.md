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

Each long entry has its detail in [REFERENCE.md](REFERENCE.md).

| File | What it owns |
|---|---|
| `lib.rs` | `Manifest` + `Handoff` (the daemon's on-disk lifecycle records), version and build identity, the per-user directories (`data_dir`, `config_dir`, `runtime_dir`, `builds_dir`), `login_shell`, `generate_token`, `tokens_equal` (every bearer check goes through it, never `==`), `ensure_private_dir`. ([detail](REFERENCE.md#librs)) |
| `proc.rs` + `proc/suspended.rs` + `proc/tray.rs` | Process control, one implementation per platform: `command` (every spawn starts there), `spawn_tree` / `TreePolicy` / `ProcessTree` (a group on Unix, a Job Object on Windows), the pid helpers, `spawn_detached`, `on_console_end`. A stopped Windows tree spares GUI programs with a visible window, and tray-only ones where Windows 11 lists them, on the interactive window station only (`proc/tray.rs`); never the root, console hosts, script hosts, browsers or Chimaera's own folders. ([detail](REFERENCE.md#procrs)) |
| `win.rs` | Windows only: the one copy of each small Win32 helper the crates share (UTF-16 strings, the system folders, Windows PowerShell and its encoded commands, argument quoting, the process table, registry reads, and `powershell_policy_refuses`: whether a Group Policy allows only signed PowerShell scripts, read from the registry). ([detail](REFERENCE.md#winrs)) |
| `paths.rs` | Path vocabulary shared by the daemon and clients: `wire_path`, `canonicalize`, `home_dir`, `is_tilde` and `expand_tilde`, `may_touch` (`\\wsl$` and `\\wsl.localhost` are one server, each distro its own share), `find_on_path`. ([detail](REFERENCE.md#pathsrs)) |
| `pane_bridge.js` (`PANE_BRIDGE_JS`) | The pane bridge: the one script that reports a shown page's selections, focus, chords, URL and title, draws the reference pill, and answers `region` / `chip` calls. ([detail](REFERENCE.md#pane_bridgejs)) |
| `page_api.js` (`PAGE_API_JS`) | The page API `window.chimaera`, in the page's own world: the app's theme as `--ch-*` variables, and the web/1 calls. ([detail](REFERENCE.md#page_apijs)) |
| `pane_agent.js` (`PANE_AGENT_JS`) | The page-world recorder for a pane view an agent drives: console, errors, failed or slow requests, handed to the bridge's rings. Its notes are the page's testimony, never something the shell acts on. ([detail](REFERENCE.md#pane_agentjs)) |
| `shellint.rs` + `shellint/` | The shell-integration subsystem: materializes the OSC 133/633/7 scripts, composes per-shell launch argv and env (`Flavor::of`: PowerShell and Git Bash on Windows, bash/zsh/fish elsewhere, anything else plain; a PowerShell whose Group Policy allows only signed scripts starts plain, `integrates`), and the remote-install snippet. ([detail](REFERENCE.md#shellint)) |
| `chimaera_web.css` (`WEB_CSS`) | `chimaera-web.css`: the app's look for a page's own controls (buttons, `.ch-primary`, inputs, `.ch-toolbar`, `.ch-card`, `.ch-table`) from the `--ch-*` variables; served at `chimaera:web.css` (`/lib/{ticket}/~css`). |
| `slurm.rs` | The scheduler vocabulary, pure: `Scheduler`, the `squeue`/`sinfo` format strings + parsers (`Job`, `Partition`; `%S` rides `Job.start`, kept off the daemon's `/compute` wire; rows without it still parse), Slurm's duration grammar (capped at `MAX_DURATION_DAYS`, never overflowing), `clean_tool_stderr`, partition access from `sacctmgr` associations + `scontrol show partition` (`usable_partitions`), refusal classification, `LaunchSpec` (validation, `sbatch`/`srun` argv), job names. Shared by the daemon and every client; nothing site-specific, ever. |
| `cluster.rs` | A cluster's own folder on its shared home: `ClusterConfig`, job records, job-host's API types, the job script, `browse_state` / `browse_dir`, id makers, and the env names job-host gives each workspace chimaera. ([detail](REFERENCE.md#clusterrs)) |
| `test_support.rs` | Tests only: `temp_path(name)`, a test's temp path, removed when the test ends (pass or panic); `CHIMAERA_TEST_KEEP_TMP=1` keeps them. ([detail](REFERENCE.md#test_supportrs)) |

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
