# chimaera — the binary + CLI front-end

Orientation for coding agents. This crate is the `chimaera` executable: the clap
command tree and `main()` dispatch, and **almost nothing else**. Every subcommand
is a thin delegation to a sibling library crate. Parent map: repo-root
[AGENTS.md](../../AGENTS.md).

## What lives here (and what does NOT)

- **IS**: argument parsing, the global allocator + tracing init, and per-command
  orchestration/output. Keep dispatch thin; substantial command logic belongs in
  the sibling library crates or the existing command modules.
- **IS NOT**: the daemon. `serve` is a 3-line delegation to
  `chimaera_server::run`. The **daemon lifecycle you're probably looking for**
  (manifest write/remove, SIGINT/SIGTERM, graceful shutdown, restart handoff,
  ledger snapshot) lives in `chimaera-server/src/lifecycle.rs::run()`, NOT here.

## File map

| File | Command / role |
|---|---|
| `main.rs` | clap `Cli`/`Command` defs, all flags, `main()` dispatch, `parse_port` (`$PORT` fallback), `#[global_allocator]` mimalloc, tracing→stderr, and the tokio runtime's explicit sizing (4 workers / 128 blocking — see the invariants below). The crate's unit tests (CLI parse assertions). Before parsing, a binary invoked under the plugin askpass helper's name (`chimaera_server::invoked_as_plugin_askpass`; on Windows `chimaera-plugin-askpass.exe`, a hard link or copy, matched in any case) runs `plugin_askpass_helper` and exits: ssh started by a plugin job runs it with the prompt as its only argument. |
| `tests/agent_hook.rs` | `agent-hook` run as the built binary, as an agent runs it: the status line's detached post (a copy of the binary), which the server crate's unit tests can't start. |
| `tests/relay_terminal.rs` | The terminal bridge (`relay-terminal`) as a real process on a real pty (a ConPTY through `cmd.exe /d /c` on Windows, as the app starts it) against the real endpoint and a stand-in remote terminal: raw input, no local echo, a resize, output, the remote status as its exit code. |
| `tests/relay_process.rs` | The real `chimaera relay` process driven over its stdin and stdout, on every platform: commands, what it started ending with it, and the staged file of a copy cut off with the connection or left by a relay that was killed. |
| `tests/serve_hangup.rs` | Unix: a foreground `chimaera serve` stops gracefully on SIGHUP (exit 0, manifest removed), and one started with SIGHUP ignored (as `--daemonize` leaves it) survives a hangup. |
| `tests/connect_sshd.rs` | Unix: `chimaera connect` end to end against an sshd the test starts on the loopback, over the relay (behind an account whose sessions print a greeting first, and onto a host that already holds an older binary) and over the ControlMaster. The "remote" account's home is inside the test's folder (a forced session command sets it). Skipped where no sshd can run; `CHIMAERA_SSHD_E2E=1` (CI) makes that a failure. |
| `connect.rs` | `connect <host>`: saves a `--transport` choice on the host, calls `chimaera_remote::connect` with a progress closure, records the host, opens the tunnel URL, holds until Ctrl-C. |
| `daemonize.rs` | `serve --daemonize`: fork + `setsid` + re-exec so the daemon outlives its launching shell/ssh channel; re-points non-regular-file stdio at `/dev/null` (a caller's log redirect is kept). Windows: spawns a `DETACHED_PROCESS` copy without the flag (stdio to `NUL` unless a disk file, own handles made non-inheritable so a launcher's pipe closes) and exits. |
| `status.rs` | `status [host]`: local reads `chimaera_core::Manifest`; remote goes through `chimaera_remote`. A manifest another login node wrote is reported as registered there, never as running or stale. |
| `kill.rs` | `kill`: SIGTERM the manifest pid, poll `is_alive()` ~5s, remove the manifest with `remove_if_owned` (every branch: a daemon started on the same home meanwhile has written its own record, which stays and is reported as kept; a file that no longer parses is removed) — only for a manifest written on this node. Windows: `POST /api/v1/stop` (session-preserving) over raw loopback HTTP instead of SIGTERM; a refused request ends the pid at once, a daemon still alive after 5s is ended with `TerminateProcess` (sessions lost). Windows recycles pids fast, so there the pid is the daemon only while its process's creation time fits the manifest's `started_at` (`Manifest::is_this_daemon` / `end_this_daemon` in `chimaera-core`, shared with the app's `stop_local`; the kill itself is `proc::kill_pid_started_within`, checked on the handle that ends it); otherwise the manifest is stale, removed with `remove_if_owned`, and nothing is ended. |
| `doctor.rs` | `doctor`: probe write access to data/runtime dirs + ssh/claude on PATH (`chimaera_core::paths::find_on_path`, PATHEXT-aware). |
| `compute.rs` | `compute jobs|add|start|open|close|move|continue|stop <host> …`: Slurm jobs with workspaces open inside them, through `chimaera_remote::cluster` (short ssh execs and plain `ssh -L` forwards to job-host; nothing on the login node). `connect.rs` refuses a cluster unless `--login-node`. `main.rs` also carries five hidden commands: `job-host --job-dir` (delegates to `chimaera_server::run_job_host`; a job's main process on its compute node), `browse --state\|--dir` (read-only JSON on stdout, run before tracing and the runtime so it exits at once on the login node), `relay [--probe]` (delegates to `chimaera_remote::relay::run_stdio`: the far end of a client's one ssh connection, with stdin and stdout as its wire, so it too runs before tracing and builds its own one-thread runtime), `relay-terminal <port> <ticket>` (delegates to `chimaera_remote::terminal_bridge::run`, before tracing and the runtime: the console bridge the app's `--relay-terminal` is, here so `tests/relay_terminal.rs` can run it on a real pty) and `agent-hook …` (every argument after it to `chimaera_server::run_agent_hook`, before tracing and the runtime: the status line and SessionStart hook command the daemon writes into sessions' settings, run on every repaint; its argument shapes are load-bearing like `serve`). |
| `plugin.rs` | `plugin list|add <owner/repo> [--version x] [--trust]|update <id> [--trust]|remove <id>|trust <id> [--yes]|untrust <id>|activity <id>|caps <plugin.toml> [--wasm <plugin.wasm>] [--json] [--against <pinned.toml>]`: the daemon's installed-plugin routes (`GET /plugins`, `POST /plugins/install`, `POST /plugins/{id}/update`, `DELETE /plugins/{id}`, `POST`/`DELETE /plugins/{id}/trust`, `GET /plugins/{id}/activity`, `GET /plugins/{id}/guidance`) against the daemon running on THIS node (the local manifest's port + token), through the system `curl` with the token and body on its stdin config (`--config -`) — never argv. Prints one line per change ("installed mycelium 0.2.1", no hashes) and marks Chimaera's own plugins with a leading `✓` in `list`. A 409 carrying `trust` (an unverified plugin, an update that asks for more) prints the Can list and asks on the terminal, then repeats the request with the digest shown (`--trust` / `--yes` answer yes; no terminal is a no). `caps` needs no daemon: `chimaera_server::plugin_capabilities`, and with the built component beside the manifest (or `--wasm`) `chimaera_server::plugin_guidance`, which runs its `tools` and `instructions` exports sandboxed and prints how much of its instruction paragraph agents are handed (never with `--against`, which the plugin-lock workflow runs). `add` and `update` print the same guidance lines for what they installed. |

(`shell-integration` prints `chimaera_core::shellint::snippet()` — handled inline in `main.rs`.)

## Invariants (breaking these bites elsewhere)

- **`chimaera relay` and `relay --probe` are load-bearing strings too.** The bootstrap script
  `chimaera-remote` sends over ssh runs both, against whatever chimaera is already on the
  host. Nothing but frames may be written to `relay`'s stdout.
- **`chimaera serve` is a load-bearing string.** `chimaera-remote` runs
  `.../chimaera serve` over ssh to start the daemon on a remote host. Renaming the
  subcommand, or making `serve` require args, silently breaks `connect`.
- **The manifest is the single source of truth for "is a local daemon running."**
  It is written/removed by `chimaera_server::run`; `status`/`kill` only read it (and
  clean it up when the pid is dead). It is 0600 (carries the bearer token). On a home
  shared across HPC login nodes its pid is meaningful only on the node that wrote it
  (`Manifest::written_here`) — anywhere else neither signal nor remove it.
- **Port precedence:** explicit `--port` > `$PORT` env > OS-assigned free port.
- **The reactor is four threads wide, not one per core.** `main()` pins
  `worker_threads(4)` / `max_blocking_threads(128)` (a login node has 64–192 cores; the
  daemon measures <1 core), and the app's `--daemon` builds the same shape. Any blocking
  filesystem call left inline in a `chimaera-server` async handler now stalls a quarter of
  the reactor, not a sixty-fourth — `spawn_blocking` is not optional there.

Layering is clean and one-way: binary → `chimaera-server` / `chimaera-remote` →
`chimaera-core`. Don't introduce a back-edge.
