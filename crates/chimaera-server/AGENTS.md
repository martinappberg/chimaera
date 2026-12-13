# chimaera-server — the daemon's HTTP/WS surface + business logic

Orientation for coding agents. This crate is the daemon: every HTTP route, every WebSocket, and the logic behind them. It embeds `web-ui/dist` and serves it. Not here: chat drivers and journal (`chimaera-agent`), PTYs (`chimaera-pty`), SSH (`chimaera-remote`). Parent map: [AGENTS.md](../../AGENTS.md). Design: [architecture guide](../../docs/agent-guides/architecture.md). Rules: [daemon.md](../../.claude/rules/daemon.md). Detail: [REFERENCE.md](REFERENCE.md), a section per module, then each module's header doc.

## Module map

| Module | What it owns |
|---|---|
| `lib.rs`, `state.rs`, `router.rs`, `assets.rs` | Wiring, `AppState` + `lock()`, the route table, embedded UI files. `web-ui/vite.config.ts` precompresses startup JS and CSS. Serve gzip only for accepting clients and keep the original MIME type and cache policy. |
| `lifecycle.rs`, `session_end.rs`, `job_host.rs`, `ledger.rs` | Daemon `run()` (its SIGHUP disposition read first, unchanged), the cluster lease, a Windows session's end (sign-out, restart, a closed console) taken as a graceful stop, whose last step hangs every terminal up (`hang_up_all_for_exit`), the job's host process, restart snapshot/restore. |
| `api/`, `exec.rs` | REST by resource; `run_exec`, the shared type-a-command helper. |
| `persist.rs`, `session_view.rs` | Atomic small-JSON writes; the session-row JSON builders (`pty_row` / `switching_row` / `finish_row`, `shell_flavor` for a terminal row's `shell_flavor`; their tests write `session-rows.json`, [reference](REFERENCE.md#session_viewrs)). |
| `ws.rs`, `ws/frames.rs` | PTY, chat, events sockets; **every daemon→UI frame is built in `frames.rs`**, whose tests write the wire fixtures ([reference](REFERENCE.md#wsframesrs)); `native_ui` frames for Claude Mods. |
| `ws/kai_voice.rs` | The private Kai window socket checks auth and workspace binding. The text handshake (`"view"`) registers a bounded request channel in `kai_views` without waking the agent. A Codex voice offer registers after WebRTC negotiation. Kai's `workspace_status` gets a numbered binary JSON reply with optional JPEG. Closing an older socket cannot remove a newer one. Audio stays on WebRTC. `agent_probe::kai_voice` checks Codex availability. |
| `chat.rs`, `chat/sleep.rs` | Chat-mode glue: which driver runs, what surrounds its lifecycle. `resolve_start_settings` keeps kai’s native permission mode separate from workspace coordination and other chats’ mode preferences. `sleep.rs`: an idle chat's agent process is stopped and the chat stays open; the idle sweep (`agents.sleepAfterMinutes`), the wake any command triggers, `POST /sessions/{id}/sleep`; on Windows a descendant the sweep cannot open ages from when it was first seen ([reference](REFERENCE.md#sleeping-chats)). |
| `claude_store.rs`, `goal_outcome.rs` | Where a Claude transcript lives; how a `/goal` ended. |
| `operation.rs`, `agent_setup.rs`, `agent_auth.rs` | Per-agent bounded jobs: installs (the job is `runtimes::install`, in the daemon's own process), sign-in (also `plugins/agent_install.rs`: agent-plugin installs in the background). A sign-in whose CLI needs a terminal runs on a pty stdin on Unix and wholly on a ConPTY on Windows (`operation::console` → `chimaera_pty::PtyProcess`, shared with Claude's connector sign-in in `agent_probe/connections/auth_pty.rs`). |
| `launcher.rs` | argv assembly, binary detection and resolution, role prompts. `fallback_models` uses the detected Codex version only until `ChatManager::latest_models` supplies the account catalog. The catalog's `?refresh=true` (every launcher open, Settings → Agents on show, after a save, an uninstall or a sign-in, a window regaining focus while the rail or Settings → Agents shows) resolves an agent again at most once per `CATALOG_REFRESH_EVERY` (60 s), while a Retry, Settings' Check (`check=true`), Extensions' re-check and a path change look at once. |
| `git_bash.rs` | Whether Claude Code would find Git Bash on Windows, looked up as Claude Code does. Without it the Claude row gets a `prerequisite` and Chimaera marks its own hook and status line `"shell": "powershell"` ([reference](REFERENCE.md#git_bashrs)). |
| `terminal_shell.rs` | Which shell a plain terminal starts (`terminal.shell`, else the login shell) and the shells this host offers Settings (`GET /api/v1/terminal/shells`; `integrated` is false for a PowerShell whose managed policy allows only signed scripts, which then starts plain) ([reference](REFERENCE.md#terminal_shellrs), [feature](../../docs/features/terminals.md#choosing-the-shell)). |
| `shell_env.rs` | The interactive login shell's environment, captured once per process and laid over every agent spawn ([reference](REFERENCE.md#shell_envrs)). Its values are secrets: never log them. |
| `agent_state.rs` | Pure agent state: `AgentKind`/`AgentState`/`AgentRecord`, the hook→state helpers, and `Lineage` (where a conversation sits among threads, plus the rail `rank`) ([reference](REFERENCE.md#agent_staters)). |
| `agents.rs` | Hook ingest and the writers for a session's settings, MCP config and status line (Claude Code 2.1.335 and later also gets an `Interrupt` hook, the only one a stopped turn fires: it ends a terminal session's turn and moves no chat state, `agents::claude_has_interrupt_hook`); its runtime files and their cleanup (owner-only `agents/` folder on Windows, `sweep_runtime_files_at_start`); the transcript watcher ([reference](REFERENCE.md#agentsrs)). |
| `agent_hook.rs` + `agent_hook/` | The hidden `agent-hook` subcommand runs the Claude and Antigravity status lines and Claude's SessionStart hook from this build's copy under `~/.chimaera/builds/<build id>/`. Never hard-link the running macOS executable. Its hook needs an independent file identity and the native app's complete signed bundle. Its argv shape is load-bearing; `quote.rs`, `http.rs`, `user_line.rs` (the user's own status line, run in the shell their entry names: `<id>-statusline.shell`) and `pin.rs` hold the parts; the pin runs in the background at start and the session restore waits for its first attempt, 5 s at most ([reference](REFERENCE.md#agent_hookrs)). |
| `spawn.rs` | PTY session spawn and theme injection; a shell session created with `argv` runs that program in place of the shell (`SpawnKind::Program`) ([reference](REFERENCE.md#spawnrs)). |
| `git/` | Read-only git: repositories, session tracker, diffs, history. `git/install.rs` says how to get git on a host that has none; a missing git is looked for again on a retry schedule ([reference](REFERENCE.md#git)). |
| `fs.rs` + `fs/`, `embed.rs`, `notebook.rs` | Filesystem service and previews (`fs/row_index.rs`: table row offsets; `fs/zip_splice.rs`: byte-exact Office package edits — replace, add, remove — behind `fs/package`, which only replaces); link targets; notebook pages. Saves: Windows replaces an existing file with `ReplaceFileW` (attributes, ACL, streams kept), and a hard-linked target is rewritten in place on every platform (`hard_linked(path, meta)`, `file_hard_linked(&File)`: Windows asks the handle). `free_bytes` lives here. |
| `fs_watch.rs`, `doc_check.rs`, `drafts.rs`, `agent_docs.rs` | Disk monitor; dialect checker (refuses another machine's share via `chimaera_core::paths::may_touch`, as `browser_navigate` does); draft mirror; "teach agents" docs. |
| `proxy.rs` + `proxy/app_origin.rs`, `browser_open.rs` | Browser-pane reverse proxy (`app_origin.rs`: each app on `<label>.localhost`, routed by Host ahead of every daemon route); the agent `open_browser` tool. |
| `agent_browser/` | The agent browser's `browser_*` MCP tools over two engines: a pane view in a connected app window (`app_engine.rs`) and a headless Chromium (`chromium.rs`, `cdp.rs`); files open as ticketed `/raw/` pages ([reference](REFERENCE.md#agent_browser), [feature](../../docs/features/agent-browser.md)). |
| `download.rs`, `upload.rs` + `upload/chunked.rs`, `voice/` | Ticketed downloads (opened through `confined.rs`, where a Windows reparse point that is not a link is reopened through its filter, `ReOpenFile`); streamed uploads (the one-request routes, and the chunked, resumable transport the UI uses: [reference](REFERENCE.md#uploadrs)); dictation relay. |
| `notices.rs`, `update.rs` | The notice feed; the self-update reporter. |
| `runtimes.rs` + `runtimes/`, `runtime_retention.rs`, `agent_updates.rs` | Managed agent runtimes: the Rust installer (`runtimes/install.rs`), how a package becomes the active one (`runtimes/activation.rs`: a symlink on Unix, a pointer file on Windows), a Windows terminal's typed-agent shims, their cleanup, and release awareness ([reference](REFERENCE.md#runtimesrs)). After a managed chat or agent terminal starts, `agent_updates::after_launch` can start a background update through `agent_setup::auto_update`: the installer is held to the release the check saw (`install::Ctx::expected`), keeps the shared install lock through verification, and records the replaced target as `bin/.<name>.previous`, whose package cleanup keeps. |
| `environment.rs` + `environment/`, `compute.rs` | Environment preludes (on Windows a PowerShell prelude, `environment/powershell.rs`, plus `registry.rs` and `kept.rs`; not run under a signed-only PowerShell policy, which `GET /environment` reports as `not_run`); Slurm awareness and `/compute`. Values are secrets, never logged ([reference](REFERENCE.md#environmentrs)). |
| `timeline.rs`, `episodes.rs`, `history/` | The Timeline, what writes it (an episode's `evidence.outputs`: the files its turn produced that a person opens, confirmed off the reactor, [reference](REFERENCE.md#episodesrs); a `highlight` entry from `mcp::highlight_result`, its path checked by `episodes::place_highlight`), per-session history. |
| `subagents.rs`, `recents_archive.rs`, `knowledge.rs` | A subagent's transcript; archived Recents; the Knowledge snapshot. |
| `plugins/` | The plugin host: lock, catalog, trust, runtime, platform, jobs. Guest code runs on two `plugin-guest` threads, never on the daemon's async workers. `asks.rs` (a job's question, `SSH_ASKPASS`), `packs.rs`, `package.rs`, `holds.rs`, `web.rs` and the rest are in [REFERENCE](REFERENCE.md#plugins) ([feature](../../docs/features/plugins.md)). |
| `confined.rs` | Folder-confined file access: every name opened beneath a folder's descriptor, never through a link (rustix `*at` on Unix, cap-std on Windows). Used by plugin output, packs, tool unpacks, package writes, holds and ticketed downloads ([reference](REFERENCE.md#plugins)). |
| `agent_probe.rs` + `agent_probe/` | Ask agents: plugins, skills, connections, extensions, usage, stale-while-revalidate; `sandbox.rs` is each agent's command sandbox on a Windows daemon ([reference](REFERENCE.md#agent_probers)). |
| `thread_context.rs` | A context-linked thread's first message (`POST /sessions` `{parent, context}`): the parent's tail quoted line by line ahead of the user's words, and `body`, the user's own part, which naming, the Timeline headline and `@term:` grants read instead of the whole text. The web UI parses the same shape (`chat/threadContext.ts`). |
| `comms.rs`, `mcp.rs` | Agent communication; the per-session MCP endpoint, its tools and tiers, and the instructions an agent is handed at `initialize` (`open_items`, `suggest_thread`, `update_plan`, `highlight_result`) ([reference](REFERENCE.md#commsrs), [mcp](REFERENCE.md#workspaces-links-mcp-settings-quickopen-recents-naming-view_state)). The Mastermind ("kai") is [here](REFERENCE.md#the-mastermind--the-coordinator-inside-agent-communication). |
| `workspaces`, `links`, `settings`, `quickopen`, `recents`, `naming`, `view_state` | Roots, linked terminals, settings, palette, Recents, view-state. |

Cross-module topics: [status feed](REFERENCE.md#the-status-feed-v02), [Mastermind](REFERENCE.md#the-mastermind--the-coordinator-inside-agent-communication), [Codex MCP injection](REFERENCE.md#codex-mcp-injection), [chat-mode seam](REFERENCE.md#chatrs--the-chat-mode-seam), [agent integration](REFERENCE.md#agent-integration-and-view-persistence).

## State owners

A chat session's truth spans several `AppState` locks; keep them coherent ([→](REFERENCE.md#state-maps-you-must-keep-coherent)).

| Lock | Holds |
|---|---|
| `state.chat` | Live driver registry; dead entries stay visible, so presence ≠ alive, and a sleeping chat is alive with no process (`ChatInfo::has_process`). |
| `state.agents` | `AgentRecord`: the identity both surfaces share. |
| `state.chat_recipes` | Respawn recipe per id; removed when the session ends, except a PTY successor keeps it one round trip. |
| `state.chat_switching` | Ids mid view-switch or startup cleanup; one switch per id; the exit path keys on it. |
| `state.session_workspaces` | Session id to workspace. |
| `state.worktree_setups` | `StartGate` of a chat opened before its worktree exists; view switch, rewind and fork answer 409 until the checkout ends. |

## Invariants / gotchas

- Only `GET /api/v1/sessions?for_update=true` may report an empty list for idle restorable
  sessions. Keep the normal roster intact. An unavailable probe or a conflict (409: a plugin job, an agent
  install or update, a sign-in in progress) defers the remote restart. Include command watchers even after the shell has returned to a prompt.
  Use a separate `ps -o` for each column in both Unix process checks. On older procps a comma after `=` can silently turn the remaining fields into a header. Both read the table through `compute::process_table` (`/bin/ps`, else `/usr/bin/ps`, never PATH; its own 2 MiB bound).
  Only Linux shell work can qualify for the independent job exception: a shell's children and every other process in the session the shell leads, a job reparented to init included (the session column is asked of Linux's `ps` only; macOS's has none, and there the child and group rules decide alone). Check group membership, descendants, ignored hangups and open descriptors. Unknowns and agent children still block.

- **Windows is a native host.** Its conventions (spawn through `proc::command`, trees through `proc::spawn_tree`, `wire_path`, `home_dir`, `may_touch`, `cfg(unix)` with a real Windows arm) are in the rule [windows.md](../../.claude/rules/windows.md). Where the job is containment (a plugin job's limits, a prelude capture), `TreePolicy::contain` starts the child suspended and resumes it once adopted and limited ([native app](../../docs/features/native-app.md#windows)).
- Check `agents::chimaera_mcp_enabled` on launch or respawn before adding Chimaera’s MCP connection and permission rules. The host setting is per provider. **Automatic** also skips the connection when the host has Claude Code’s exclusive `managed-mcp.json`. Claude launch files come from `agents::write_claude_launch_files`.
- **Extension reports whitelist fields; never turn an unknown slash command into a discovery prompt** ([→](REFERENCE.md#native-extension-adapters)).
- **Connector reports carry names and statuses only; sign-in is a bounded in-memory job, never a terminal session** ([→](REFERENCE.md#connector-inventory)).
- **A managed install never runs a shell script and never writes into a package a session may be running.** Only `runtimes::activation` reads or writes `agents/bin/<agent>`: resolve it with `activation::resolve`, never `read_link` (on Windows it is a pointer file), and remove a package with `activation::remove_unused_tree`, never `remove_dir_all` ([→](REFERENCE.md#runtimesrs)).
- **Agent-plugin installs pass metadata as arguments, never spliced into shell source; `background: true` runs the same script as a bounded per-agent job (`plugins/agent_install.rs`, jobs merged into the agent-plugins report; on Windows the job starts the agent's commands itself and is the only path), else a visible terminal whose exit trap, not its title, reports the outcome** ([→](REFERENCE.md#agent-plugin-installs)).
- **An agent-plugin change clears the probe cache and advances the `agent_plugins` epoch; an explicit refresh never broadcasts** ([→](REFERENCE.md#agent-plugin-change-pushes)).
- **Per-session runtime files go under `state.runtime_dir()`, never `chimaera_core::runtime_dir()` directly.** For a daemon the two are the same folder. A test's state has its own under its data dir (`AppState::new`, `cfg(test)`), so a test run writes nothing into the developer's real runtime dir, which a running daemon shares. A daemon's Chromium profile stays on the process-wide one on purpose (node-local, short enough for its sockets); a test state's engine gets the state's folder (`Browsers::new`).
- **Auth every new route** ([→](REFERENCE.md#auth-every-new-route)).
- **Kill-then-respawn is not atomic** ([→](REFERENCE.md#kill-then-respawn)).
- **A login shell that ran out of time is hung up on, never killed first** (`launcher::end_shell_group`: SIGHUP, a grace, then SIGKILL; spawned through `default_signals`, since a detached daemon's ignored SIGHUP is inherited): an rc tool killed mid-work leaves its lock behind (`pyenv rehash`), and every later shell start waits out the tool's own timeout. A restart's restore asks for its agents once, patiently (`warm_for_restore`) ([→](REFERENCE.md#launcherrs)).
- **Chat sessions survive disconnect AND a daemon restart** ([→](REFERENCE.md#chat-sessions-survive-disconnect-and-restart)).
- **`close-all` / `shutdown` must stop chat drivers too** ([→](REFERENCE.md#close-all-and-shutdown)).
- **~150 MB RSS, no unbounded buffers, no blocking fs on the reactor (`spawn_blocking`)** ([→](REFERENCE.md#resource-discipline)).
- **In chat mode the protocol is authoritative for the whole lifecycle** ([→](REFERENCE.md#chatrs--the-chat-mode-seam)).

## Checks

```sh
just check
just chat-smoke       # CLI bump or driver edit (billed); -acp for ACP
```

Note smoke runs in the PR ([gate](REFERENCE.md#chat-smoke-gate)). Verify runtime changes live (**verify-app**).

## Neighbours

[chimaera-agent](../chimaera-agent/AGENTS.md) + [PROTOCOL.md](../chimaera-agent/PROTOCOL.md) · [chimaera-remote](../chimaera-remote/AGENTS.md) · [chimaera-pty](../chimaera-pty/AGENTS.md) · [chimaera-core](../chimaera-core/AGENTS.md) · [plugin-api](../chimaera-plugin-api/AGENTS.md) · [web-ui chat](../../web-ui/src/lib/chat/AGENTS.md). Features: [catalog](../../docs/features/README.md), [chat-mode](../../docs/features/chat-mode.md), [plugins](../../docs/features/plugins.md).
