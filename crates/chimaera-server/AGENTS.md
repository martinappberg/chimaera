# chimaera-server — the daemon's HTTP/WS surface + business logic

Orientation for coding agents. This crate is the daemon: every HTTP route, every WebSocket, and the logic behind them. It embeds `web-ui/dist` and serves it. Not here: chat drivers and journal (`chimaera-agent`), PTYs (`chimaera-pty`), SSH (`chimaera-remote`). Parent map: [AGENTS.md](../../AGENTS.md). Design: [architecture guide](../../docs/agent-guides/architecture.md). Rules: [daemon.md](../../.claude/rules/daemon.md). Detail: [REFERENCE.md](REFERENCE.md), a section per module, then each module's header doc.

## Module map

| Module | What it owns |
|---|---|
| `lib.rs`, `state.rs`, `router.rs`, `assets.rs` | Wiring, `AppState` + `lock()`, the route table, embedded UI files. |
| `lifecycle.rs`, `job_host.rs`, `ledger.rs` | Daemon `run()`, the cluster lease, the job's host process, restart snapshot/restore. |
| `api/`, `exec.rs` | REST by resource; `run_exec`, the shared type-a-command helper. |
| `persist.rs`, `session_view.rs` | Atomic small-JSON writes; the session-row JSON builders (`pty_row` / `switching_row` / `finish_row`; their tests write `session-rows.json`, [reference](REFERENCE.md#session_viewrs)). |
| `ws.rs`, `ws/frames.rs` | PTY, chat, events sockets; **every daemon→UI frame is built in `frames.rs`**, whose tests write the wire fixtures ([reference](REFERENCE.md#wsframesrs)); `native_ui` frames for Claude Mods. |
| `chat.rs` | Chat-mode glue: which driver runs, what surrounds its lifecycle. |
| `claude_store.rs`, `goal_outcome.rs` | Where a Claude transcript lives; how a `/goal` ended. |
| `operation.rs`, `agent_setup.rs`, `agent_auth.rs` | Per-agent bounded jobs: installs, sign-in (also `plugins/agent_install.rs`: agent-plugin installs in the background). |
| `launcher.rs` | argv assembly, binary detection and resolution, role prompts. |
| `shell_env.rs` | The interactive login shell's environment, captured once per process and laid over every agent spawn ([reference](REFERENCE.md#shell_envrs)). Its values are secrets: never log them. |
| `agent_state.rs`, `agents.rs`, `spawn.rs` | Pure agent state; hook ingest and writers (the per-session Claude `--settings` file also carries `autoCompactEnabled`: the reopened conversation's pick, else `agents.autoCompact` On/Off, and `env.CLAUDE_AUTOCOMPACT_PCT_OVERRIDE` from `agents.autoCompactAt`, via `chat::claude_compaction` → `agents::Compaction`; `refresh_settings_compaction` brings a reused file up to date); PTY spawn (a Codex TUI gets the threshold as `-c model_post_turn_compact_threshold_percent`, `launcher::push_codex_compact_at`). |
| `git/` | Read-only git: repositories, session tracker, diffs, history. |
| `fs.rs` + `fs/`, `embed.rs`, `notebook.rs` | Filesystem service and previews (`fs/row_index.rs`: table row offsets; `fs/zip_splice.rs`: byte-exact Office package edits — replace, add, remove — behind `fs/package`, which only replaces); link targets; notebook pages. |
| `fs_watch.rs`, `doc_check.rs`, `drafts.rs`, `agent_docs.rs` | Disk monitor; dialect checker; draft mirror; "teach agents" docs. |
| `proxy.rs`, `browser_open.rs` | Browser-pane reverse proxy; the agent `open_browser` tool. |
| `agent_browser/` | The agent browser's `browser_*` MCP tools (`tools.rs`) over two engines: the app engine drives a pane view in a connected app window through the `/ws/events` request channel (`app_engine.rs`, `channel.rs`), the Chromium engine a headless browser over `--remote-debugging-pipe` (`chromium.rs`, `cdp.rs`); a file on the host opens as a ticketed `/raw/` page (`file_page.rs`); pages, shared panes, take-over and the reaper in `mod.rs` ([reference](REFERENCE.md#agent_browser), [feature](../../docs/features/agent-browser.md)). |
| `download.rs`, `upload.rs` + `upload/chunked.rs`, `voice/` | Ticketed downloads; streamed uploads (the one-request routes, and the chunked, resumable transport the UI uses: [reference](REFERENCE.md#uploadrs)); dictation relay. |
| `notices.rs`, `update.rs` | The notice feed; the self-update reporter. |
| `runtimes.rs`, `runtime_retention.rs`, `agent_updates.rs` | Managed agent runtimes, their cleanup, release awareness. |
| `environment.rs`, `compute.rs` | Environment preludes; Slurm awareness and `/compute`. |
| `timeline.rs`, `episodes.rs`, `history/` | The Timeline, what writes it (an episode's `evidence.outputs`: the files its turn produced that a person opens, confirmed off the reactor, [reference](REFERENCE.md#episodesrs)), per-session history. |
| `subagents.rs`, `recents_archive.rs`, `knowledge.rs` | A subagent's transcript; archived Recents; the Knowledge snapshot. |
| `plugins/` | The plugin host: lock, catalog, trust, runtime, platform, jobs; a compile is its own task no waiter cancels, and an agent never waits past `OFFER_WAIT` (8 s) for a build's offer: kept in memory and on disk by `offers.rs` (`<data dir>/plugin-offers/<sha256>.json`, the raw answer re-checked against the manifest on load, healed after the first compile, swept to installed builds), else provisional from the manifest; a call waits `COMPILE_WAIT` (40 s) then says the plugin is still starting ([reference](REFERENCE.md#plugins)); `mod.rs` `same_behaviour` decides whether two manifests differ only in words (an exhaustive destructure of `Manifest`; the plugin-lock workflow merges a bump by itself only then, through `chimaera plugin caps --against` → `capabilities::describe_bump`); `lead.rs` is what agents are handed of active plugins' guidance (the lead budget and its fair split, the cut mark, the roster line) and what an author is told about it (`chimaera plugin caps` through `lead::measure` and `runtime::detached_offer`, `GET /plugins/{pid}/guidance` behind the same trust gate as every call); `browser.rs` offers the agent browser's Chromium engine a plugin's `provides.browser` program; `web.rs` is web views — a 0.3 plugin's bundle, page grants, data tickets and keys, `/web`, `/webdata`, `/lib`, and the CSPs of plugin and agent pages ([feature](../../docs/features/web-views.md)); 0.4: `web_calls.rs` (a plugin's calls to its page: the window showing the node over the window request channel, else `web_headless.rs`, the same page in the agent browser's Chromium, never on a login node), `reveal.rs` (a view beside the calling session, a `plugin_reveal` frame, 4 a minute); 0.5: `package.rs` (`package-read` / `package-write`: hash-checked against `expect`, descriptor-confined, macro-free Office packages only, XML-parsed macro/Strict checks, PowerPoint kinds only, ≤ 16 streamed parts, 1 GiB per 10 min per plugin and workspace, 2 reads at a time, one write at a time daemon-wide; `HostState::host_work` keeps its host time off the guest budget), `holds.rs` (owner files and the app's `POST fs/hold`, `held` / `watch-hold` / `hold-ended`), the `status/1` surface (`surfaces.rs`, `api = "0.5"` or later) and its button route (`screens::status_action_route`).; 0.6: `packs.rs` (`tool-read`: a data pack's bytes, ≤ 8 MiB a call, 600 a minute per plugin and workspace, 2 readers at a time taken before the shared file-work permits, descriptor-confined from the slot's `current` name with no link followed, only while the installed record carries the declared sha256; a pack's slot keeps one version: reads share a gate per pack, an install, Remove or sweep holds it alone and only renames while it does, old versions are removed afterwards beneath the slot's descriptor and a sweep takes only a pack's own versions by their record, Remove is one rename of the slot to `.gone-…` in the plugin's folder and a removal after; so nothing is removed under a read, by a link or outside the plugin's tools folder), data tools in `platform.rs` (`kind = "data"`, `[[tools.packs]]`, no programs, `platform = "any"`) and `toolchain.rs` (the slot `{tool}+{pack}`, `unpack_data`: no links, plain files only, execute bits stripped, 512 MiB / 65,536 entries / 16 MiB a file; the pack routes), the `data` atom (privileged; the comment above `PRIVILEGED_KINDS` says what would let it be sandboxed), and `active.rs` (`package-write` refuses a write that adds an embedded object or control, an external relationship other than an http(s) or `mailto:` hyperlink a click or hover refers to, a run-program, macro, file or unknown action, or a DDE field that the starting package holds nowhere (a repeat is not an addition; a chart may bring its own macro-free data workbook): counted on parsed, decoded XML, never substrings; an unscannable new part is refused). |
| `agent_probe.rs` + `agent_probe/` | Ask agents: plugins, skills, connections, extensions, usage. Answers are stale-while-revalidate with one joined probe per answer and `partial=true` reads that fill in as agents finish (`answers.rs`); each probe's CLIs run in one captured login-shell + prelude environment (`probe_env.rs`) ([reference](REFERENCE.md#agent_probers)). |
| `comms.rs`, `mcp.rs` | Agent communication; the per-session MCP endpoint and tiers. An `@agent:<session id>` is the user's reference to another agent (the comms paragraph says so; `comms::mention_target` lets `to` / `agent` take it as written). Chat instructions require a final task-tool update before replying; no user refresh action or inferred completion. Core tool `annotations` come from `mcp::tool_annotations` (`READ_ONLY_TOOLS` get `readOnlyHint`; `read_messages` is never idempotent, it settles what it shows); a new read-only tool belongs on that list (PROTOCOL.md Pass 53). Active plugins' guidance leads the `initialize` instructions inside a budget of its own (`plugins/lead.rs`: 2048 bytes shared fairly, a cut marked with the plugin's guide tool, two or more plugins named in one first line): Claude Code keeps only the first 4096 characters and Codex shows little but the opening. A chat's plan paragraph follows the lead and takes none of its budget; it must still end inside those 4096 (`mcp::tests`). `update_plan` (Claude and Antigravity chats) takes the whole list or `{advance: true}`, stepping a bounded per-session copy (`PLANS`); every reply names the step in progress. `open_items` (every chat, `agents.openItems.enabled`, default on) journals the whole list of what waits on the user (up to 5; each a question and its `pick`, the recommendation, with optional `why`, `because` and up to 5 `options`) as `OpenItems`, stamped `raised_ms`/`updated_ms` from a bounded per-chat copy (`OPEN_ITEMS`), with a `closed` record of what the call settled (an item sent `state: "decided"`, or one it left out) ([reference](REFERENCE.md#workspaces-links-mcp-settings-quickopen-recents-naming-view_state)). The Mastermind is off unless `mastermind.enabled`: agent-facing uses go through `workspaces::agent_mastermind` ([reference](REFERENCE.md#the-mastermind--the-coordinator-inside-agent-communication)). |
| `workspaces`, `links`, `settings`, `quickopen`, `recents`, `naming`, `view_state` | Roots, linked terminals, settings, palette, Recents, view-state. |

Cross-module topics: [status feed](REFERENCE.md#the-status-feed-v02), [Mastermind](REFERENCE.md#the-mastermind--the-coordinator-inside-agent-communication), [Codex MCP injection](REFERENCE.md#codex-mcp-injection), [chat-mode seam](REFERENCE.md#chatrs--the-chat-mode-seam), [agent integration](REFERENCE.md#agent-integration-and-view-persistence).

## State owners

A chat session's truth spans several `AppState` locks; keep them coherent ([→](REFERENCE.md#state-maps-you-must-keep-coherent)).

| Lock | Holds |
|---|---|
| `state.chat` | Live driver registry; dead entries stay visible, so presence ≠ alive. |
| `state.agents` | `AgentRecord`: the identity both surfaces share. |
| `state.chat_recipes` | Respawn recipe per id; removed when the session ends, except a PTY successor keeps it one round trip. |
| `state.chat_switching` | Ids mid view-switch or startup cleanup; one switch per id; the exit path keys on it. |
| `state.session_workspaces` | Session id to workspace. |
| `state.worktree_setups` | `StartGate` of a chat opened before its worktree exists; view switch, rewind and fork answer 409 until the checkout ends. |

## Invariants / gotchas

- **Windows is a native host.** A path the daemon sends to the UI goes through `chimaera_core::paths::wire_path` (`C:/x`; unchanged on Unix), a spawned tree through `chimaera_core::proc` (a Job Object on Windows), a `HOME` read through `paths::home_dir`. Unix-only code is `cfg(unix)` with a Windows arm, never a silent no-op ([native app](../../docs/features/native-app.md)).
- **Extension reports whitelist fields; never turn an unknown slash command into a discovery prompt** ([→](REFERENCE.md#native-extension-adapters)).
- **Connector reports carry names and statuses only; sign-in is a bounded in-memory job, never a terminal session** ([→](REFERENCE.md#connector-inventory)).
- **Agent-plugin installs pass metadata as arguments, never spliced into shell source; `background: true` runs the same script as a bounded per-agent job (`plugins/agent_install.rs`, jobs merged into the agent-plugins report), else a visible terminal whose exit trap, not its title, reports the outcome** ([→](REFERENCE.md#agent-plugin-installs)).
- **An agent-plugin change clears the probe cache and advances the `agent_plugins` epoch; an explicit refresh never broadcasts** ([→](REFERENCE.md#agent-plugin-change-pushes)).
- **Per-session runtime files go under `state.runtime_dir()`, never `chimaera_core::runtime_dir()` directly.** For a daemon the two are the same folder. A test's state has its own under its data dir (`AppState::new`, `cfg(test)`), so a test run writes nothing into the developer's real runtime dir, which a running daemon shares. The Chromium profile stays on the process-wide one on purpose (node-local, short enough for its sockets).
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
