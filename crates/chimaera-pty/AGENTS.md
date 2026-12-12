# chimaera-pty — the persistent terminal engine

Orientation for coding agents. This crate owns long-lived PTY sessions whose full
screen state lives **server-side** in a headless `alacritty_terminal::Term`, so it
survives with zero attached clients. Clients are ephemeral: attach returns a
self-contained escape-sequence snapshot that rebuilds an xterm.js of the same size.
Parent map: repo-root [AGENTS.md](../../AGENTS.md). Deep rationale + the resize
invariants: the [architecture guide](../../docs/agent-guides/architecture.md)
(`### In-window layout` → resize repaint refinement).

## The rule that governs everything here

**Terminal state is server-side; never serialize the `Term` grid across the wire.**
The client is xterm.js (JS), not Rust. On attach/resize you **re-emit an
escape-sequence snapshot** (`snapshot.rs`), never a serialized grid. Resize/resync
has subtle repaint invariants — read the architecture guide before touching them.

## File map

| File | What it owns |
|---|---|
| `lib.rs` | `SessionManager`: the session registry + `attach` (snapshot stream + live receivers) / `attach_quiet` (subscribe only, no snapshot — the parked attach), `resize`, `kill_all`, `hang_up_all_for_exit` (Windows: the graceful stop's last step, each terminal's job let go and its console closed). `View` (an attachment's `view`: shown from `attach`, parked from `attach_quiet`, `park`/`unpark` from the server's ws; only shown views stop the daemon answering the terminal's queries, and `unpark` reports a query that went by so the client repaints). The crate's public surface for `chimaera-server`. |
| `session.rs` | `Session`: PTY spawn (ConPTY on Windows via portable-pty: the daemon answers ConPTY's startup cursor query while no client is attached, and later queries while no view is shown (`Viewers`); the child tree is a job that is kill-on-close while the session lives (the backstop for a daemon that dies without closing its consoles) and lets an explicit breakaway out (`proc::ProcessTree::allow_breakaway`); `kill` is the hangup, `hang_up`: the job released, then the console closed (`ClosePseudoConsole`), which ends every program attached to it and leaves programs with windows and ones on a console of their own running (a console host still up `console::CLOSE_SETTLE` after the close began is ended, timed on a thread of its own since the close itself waits for the host before Windows 11 24H2: a program still starting as the console closed never gets the close), also on `Drop` once the shell exited by itself ([what a closed tab ends](../../docs/features/terminals.md#kill--last-words)), the shell takes Ctrl+C even when the daemon was started ignoring it (`console::take_ctrl_c` before each spawn), the title is the program name (`console_title`: the default `…\x.exe` title and cmd.exe's `… - <command>` form count as none, since ConPTY never reports the title going back); a Cursor `cursor-agent.cmd` argv runs as its bundled `node.exe index.js` through `chimaera_core::proc::launcher_redirect` (the daemon sets Cursor's), as in `proc::command`; `ShellKind` sentinels pick integrated vs sentinel exec — PowerShell integrated, `cmd.exe` sentinel), the output→`Term` mirror, `resize`, the wait/last-words reaper (on Windows the reader gets `PtyProcess::CLOSE_GRACE` after the exit to draw the console's last output before the screen is snapshotted; a Unix pty has it in the kernel buffer already), the bounded output broadcast (`OUTPUT_CHANNEL_CAPACITY`). |
| `console.rs` | What a session and a bare program share when they spawn on a pty: `pty_command` (the builder, its environment the daemon's: on Windows portable-pty's own registry overlay is cleared, so the server's registry watcher stays the one path from the registry into a terminal), `take_ctrl_c`, `adopt_tree` (the kill-on-close job with breakaway allowed), `open_with_host` (a console's `conhost.exe`, the new child its open starts; `ConsoleHost::end_if_stuck` after a session's close), and `answer_cursor_queries` (the DSR 6 answerer `session.rs` uses for the first query only and `process.rs` for every one). One place, so containing a console child changes once. |
| `process.rs` | `PtyProcess`: one bounded program on its own pty with no session (no `Term`, no scrollback, no registry) — for a CLI that refuses a piped stdin (the daemon's Windows sign-ins, `operation::console`). Same spawn care as `session.rs` (Ctrl+C taken back, kill-on-close job with breakaway allowed, every cursor query answered since no client attaches); dropping it ends its console programs and lets the programs with windows it opened live on (`ProcessTree::end_except_windowed`: a sign-in's browser stays open), `kill` ends them too; output on a reader thread into a bounded channel (`PtyOutput`, an `AsyncRead`; once nobody reads it keeps draining, or a ConPTY never finishes closing), input on a writer thread (`PtyInput`), the exit on a wait thread that closes the console after a short grace (`PtyProcess::CLOSE_GRACE`; ConPTY's output ends only then). The command's environment changes apply on top of the daemon's; an `env_clear()` cannot be seen and is lost. |
| `snapshot.rs` | `render_snapshot` — rebuilds the terminal as an escape stream (SGR minimization + private-mode/cursor/title restoration). `screen_text` for text scrapes. |
| `marks.rs` | The OSC 133/633/7 marks scanner → shell phase + a bounded command journal. A printed cwd (OSC 7) is stored only when `chimaera_core::paths::may_touch` allows it against the session's trusted folders (`Marks::trust`, at most 4: the spawn cwd, the workspace root), because any program's output can print one naming another machine's share. Most methods are exec-internal correlation; the server uses `phase()`/`journal()`. |
| `exec.rs` | The exec engine that types agent commands into a live shell (integrated or sentinel mode) and correlates completion via marks. |
| `tests.rs` | PTY + snapshot-replay tests (feed a synthetic `Term` via the vte processor). Extend these when you touch screen state. |
| `tests/wire_contract.rs` | Golden tests of the serialized shapes (`SessionInfo`, `SessionEvent`, `ExecOutcome`); `pty_types_fixture` writes them to `web-ui/src/lib/net/fixtures/wire/pty-types.json` for the web UI's consumer test (`crates/chimaera-wire-fixtures`). |

## Invariants (breaking these is a review failure)

- **Bounded allocations.** The daemon targets ~150 MB RSS on shared hosts,
  including compute allocations and explicitly allowed login-node deployments.
  Viewports are capped at 500×200 cells and scrollback at 200,000 lines; validate
  dimensions before constructing or resizing a `Term`. The per-session output
  broadcast is capped; a lagging client is `Lagged`→resynced, not buffered without
  bound.
- **Snapshot must round-trip.** `snapshot_replay_matches_live_grid` is the contract:
  a snapshot fed back through a fresh `Term` reproduces the live grid. Keep it green.
- **Snapshot renders are blocking work.** `attach()` walks the whole scrollback
  under the term lock (~95 ms measured at the 10k default; the cap is 200k
  lines), and `resize` reflows the grid under the same lock. Async callers must
  not run either on a reactor worker — the daemon's ws attach/resync/resize
  paths wrap them in `spawn_blocking` (the daemon's MCP screen-text scrape, the last holdout, now goes through `mcp.rs::screen_text_blocking`).
- **Known accepted gap:** a resync while on the alternate screen can't restore the
  primary screen's scrollback.
- Depends only on `chimaera-core` (login shell, process trees, wire paths). `serde::Serialize` on the
  metadata types (`SessionInfo`, `SessionEvent`, `ExecOutcome`, …) is a benign wire
  convenience — but note those types ARE the daemon↔UI contract (see the server map).
