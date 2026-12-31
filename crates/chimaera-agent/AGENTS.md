# chimaera-agent — the structured-agent engine

Orientation for coding agents. This crate is the **chat surface's back half**:
it drives coding-agent CLIs through their *structured* protocols (not a PTY) and
turns them into one normalized, seq-numbered, replayable event stream. Read this
before touching the crate; read the [`PROTOCOL.md`](PROTOCOL.md) index and the
driver's topic file under [`protocol/`](protocol/) before touching a driver. The parent map is the repo-root [AGENTS.md](../../AGENTS.md); deep
rationale is in the [architecture guide](../../docs/agent-guides/architecture.md)
(`### Agent integration`). All detail, by topic: [REFERENCE.md](REFERENCE.md).
Native wire facts live only in `PROTOCOL.md` and `protocol/`; neither file here
repeats them.

## What this crate is (and is NOT)

- **IS**: an id-keyed registry of live structured sessions. Each session is a
  driver task (a child process + protocol translation) feeding a *pump* that
  assigns sequence numbers, journals every event, and fans out to attached
  clients. Reconnects replay the gap from the journal.
- **IS NOT**: HTTP, WebSockets, auth, workspaces, or PTYs. Those live in
  `chimaera-server`. This crate speaks `AgentEvent`/`AgentCommand` and knows
  nothing about the daemon around it. Keep it that way.

## The one flow to hold in your head

```
child stdout ─▶ driver (claude.rs / codex.rs / acp.rs) ─▶ AgentEvent ─▶ mpsc(events)
                                                                   │
                            ChatManager pump (lib.rs::absorb) ◀────┘
                                   │ assigns seq, folds ChatInfo
                                   ├─▶ Journal::append  (durable JSONL + ring)
                                   └─▶ broadcast::Sender (live fan-out)
                                            │
   client attach ──▶ ChatManager::attach ──┴─▶ replay (journal) + live (broadcast)
   client command ─▶ ChatManager::command ──▶ mpsc(commands) ─▶ driver ─▶ child stdin
```

The **seq number is the contract**: assigned once in `Journal::append`, so the
journal, the live broadcast, and every client agree. A reconnecting client sends
its `last_seq`; `attach` returns everything after it (replay) plus a live
receiver whose tail may overlap (consumers dedupe by seq). This is the same
gap-replay idea as the PTY transport, realized for structured streams.

## File map

One line each; the full ownership per file, with a "start here when…" column, is
in the [reference](REFERENCE.md#file-map-in-full).

| File | What it owns |
|---|---|
| `lib.rs` | `ChatManager`: the session registry, the pump (`absorb`), `spawn`/`attach`/`command`/`kill`/`remove`, the retained-Send budget, `annotate`, the folded `ChatInfo` and `Carryover`, `main_wait()`; a session outlives its process: `sleep`, `busy`, held commands and the wake hook ([detail](REFERENCE.md#a-session-outlives-its-process)). |
| `driver.rs` | The `AgentAdapter`/`Mapper` traits, `SpawnSpec`, `StartGate`, `DriverExit`, and the `run_driver` harness (version drift, startup failure, `tick`/`drain_pending`). |
| `model.rs` | The normalized `AgentEvent`/`AgentCommand` types, `wire_paths` (every path an event carries in wire form `C:/x` on Windows: the live pump, seeded journals, imported and subagent transcripts), command-ingress validation, `Usage`, the delta `Coalescer`, every size cap, and `plan_reanchor_note` (the plan a compacted agent is handed back). Some events are journal-only, appended by the daemon and emitted by no driver (`OpenItems`, `ThreadSuggestion`: [cross-agent.md](protocol/cross-agent.md#thread-suggestions)). |
| `native_ui.rs` | Claude Mod controls: a transient, bounded lane per window that never takes a journal seq ([Mods feature](../../docs/features/claude-mods.md)). |
| `autonomy.rs` · `cron.rs` | Claude's loops, wakeups, jobs and goals (pure trackers the driver journals); a DST-safe 5-field local-time cron (the system time zone on Windows). |
| `claude.rs` | The Claude Code driver: `stream-json` + `control_response`; a turn left open is ended by the interrupt watchdog or an idle `cancelled` lifecycle frame (`abort_open_turn`). Pinned to `TESTED_CLAUDE_VERSION`. |
| `codex/voice.rs` | Private voice signaling on the active Codex thread. The originating window owns the receiver. Dropping it stops voice on the next driver tick. |
| `codex.rs` | The Codex driver: `codex app-server` JSON-RPC 2.0. Keeps Send now input pending across slow interrupts and distinguishes final prose from turn completion. Reports unavailable Chimaera MCP tools, re-injects the developer note and plan after a compaction, offers "Allow for this session" on an MCP ask that lists it, and re-lists skills on `skills/changed`. Pinned to `TESTED_CODEX_VERSION`. |
| `acp.rs` | The shared ACP v1 adapter for Grok Build, Google Antigravity (`agy acp` and standalone) and Cursor CLI, including `call_mcp_tool` / `update_steps` mapping, launch-gated Full access (Grok: `session/resume` with `_meta.yoloMode`, no relaunch), Grok mid-turn messages by `_x.ai/interject` (built, off until its unprobed cases run live), "Allow for this session" on MCP asks that offer no lasting allow, and recovery when an agent rejects Chimaera’s MCP registration. |
| `acp/schedule.rs` | The tasks an `agy acp` agent scheduled: titles, next runs, which one a run answers. `acp.rs` reads where model calls end and shows an answered turn as waiting (`TurnWaiting`), never as ended on a timer ([wire](protocol/acp.md#antigravity-schedules)). |
| `cursor_launcher.rs` | Cursor CLI's Windows launcher (`cursor-agent.cmd` / `.ps1`) run as the package's own `node.exe index.js`; `install` hands `redirect` to `chimaera_core::proc::redirect_launchers` (the daemon's `AppState::new`), so every spawn that names the launcher, a terminal's included, starts node directly. `None` on Unix. |
| `elicitation.rs` | Bounded MCP form schemas and typed reply validation (Claude/Codex); distinct from tool approvals. |
| `capabilities.rs` | Normalized session controls + compatibility defaults for legacy journals. |
| `journal.rs` | Append-only JSONL + replay ring + native-id index + `AgentPrefsStore` + `reopened()` + dir pruning. The gap-replay crown jewel. |
| `transcript.rs` · `subagent.rs` | Bounded offline import of Claude's native transcripts (off the reactor); one subagent's conversation (`DriverQuery`, never journaled). |
| `ndjson.rs` | Capped line-JSON transport over child stdio; each child lives in a `chimaera_core::proc::ProcessTree` (a process group on Unix, a Job Object on Windows, where stop is Ctrl+Break into the agent's own console for a driver that asks (`Driver::stops_on_ctrl_break`: Claude), close stdin, the grace, then end the tree, sparing the programs with windows the agent opened (`ProcessTree::end_except_windowed`, on a blocking thread; the Ctrl+Break too); the job is kill-on-close until then, so a daemon killed outright takes its agents with it and a restart's resume never finds the old agent still running). |
| `bin/fake-claude.rs` | The scripted fake claude for hermetic and live-UI tests; `FAKE_ENV_DUMP=<file>` appends its argv and environment there, to check what a launch hands an agent; `FAKE_REPLY_TEXT=<markdown>` replaces its canned reply. |
| `bin/fake-login.rs` | A stand-in for agent CLIs' sign-in surfaces (Claude `auth`/`mcp`, agy's `login` and `models`) whose logins refuse a non-terminal stdin, for live checks of the daemon's sign-ins (an agent's custom executable). |
| `tests/` | `wire_contract.rs` (golden shapes + the `chat-events.json` fixture), `manager.rs` (hermetic), `live.rs` / `acp_live.rs` (`just chat-smoke` / `just chat-smoke-acp`, billed). |

## Invariants (breaking these is a review failure)

1. **Bounded allocations, always:** every channel bounded, caps at event
   construction in `model.rs`, every `AgentCommand` validated before enqueue,
   every Send reserved until consumed ([detail](REFERENCE.md#bounded-allocations)).
2. **Never block the async pump:** no `info` mutex across an `.await`, no
   blocking fs on the pump's worker ([detail](REFERENCE.md#never-block-the-async-pump)).
3. **The seq is monotonic and gap-free per session;** `seq` stays `SeqEvent`'s
   first key ([detail](REFERENCE.md#the-seq-is-monotonic-and-gap-free)).
4. **Wire formats are pinned, not trusted:** a driver or CLI change needs
   `just chat-smoke` (ACP: `just chat-smoke-acp`); record wire facts in
   `protocol/` + `protocol/passes.md` ([detail](REFERENCE.md#wire-formats-are-pinned-not-trusted)).
5. **Drivers share the same normalized contract:** audit the other adapters too;
   never manufacture controls ([detail](REFERENCE.md#drivers-share-one-normalized-contract)).

- **Model selection and custom model input are separate capabilities;** only
  Claude/Codex grant `custom_model`, ACP stays catalog-only ([detail](REFERENCE.md#model-selection-and-custom-models)).

## Adding a new agent

Implement `AgentAdapter` over `ndjson.rs`, emit only `model.rs` events, pin
`tested_version()`, add a live test; the server picks the adapter
([steps](REFERENCE.md#adding-a-new-agent-the-happy-path)).

## Common gotchas

- **The protocol is authoritative in chat mode,** not hooks ([detail](REFERENCE.md#hooks-are-unreliable-in-chat-mode)).
- **Codex `turn/started` doesn't prove delivery;** `userMessage.clientId` does ([detail](REFERENCE.md#codex-startup-hooks-and-delivery)).
- **Every spawn level-sets background work empty and settles leftover waiting
  messages `dropped`** ([detail](REFERENCE.md#background-work-dies-with-its-process)).
- **Take a resumed claude session's id from `system/init`;** never pin
  `--session-id` with `--resume` ([detail](REFERENCE.md#a-resumed-claude-sessions-id)).
- **Every stop SIGTERMs (Windows: Ctrl+Breaks Claude) before closing stdin;** snapshot `Carryover` before the
  stop ([detail](REFERENCE.md#stopping-a-driver)).
- **Remote Control is process-owned** on both wires ([detail](REFERENCE.md#remote-control-is-process-owned)).
- **Portable branch context is spawn initialization, never a synthetic `Send`**
  ([detail](REFERENCE.md#portable-branch-context)).
- **A sleeping session is alive with no process;** ask `ChatInfo::has_process()`
  before stopping or waiting on one ([detail](REFERENCE.md#a-session-outlives-its-process)).
- **A `ProtocolError` session stays in the registry dead;** `contains(id)` is not
  "alive" ([detail](REFERENCE.md#dead-protocolerror-sessions)).
