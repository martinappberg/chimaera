# chimaera-agent — reference

The detail behind the chimaera-agent map, indexed by topic. Start at the map:
[AGENTS.md](AGENTS.md); each section here is the canonical home of its facts, and
the map links to it. Native wire facts (frame shapes, version behavior, the dated
passes) live only in [`PROTOCOL.md`](PROTOCOL.md) and its [`protocol/`](protocol/)
topic files; a cell here names a Pass only to say where the wire behavior is
recorded.

## File map, in full

Native UI is a separate transient lane: `ChatManager::native_ui` → driver →
Claude controls → bounded broadcast. It never takes a journal seq. Each
authenticated view owns an attachment; render trees, modules and callback
handles must be discarded on disconnect. See the [Mods feature](../../docs/features/claude-mods.md).

| File | What it owns | Start here when… |
|---|---|---|
| `native_ui.rs` | Bounded Claude Mod controls, per-window response routing, host callback ownership, status snapshots and timeouts. | native Mod panes, render hooks, composer/clipboard callbacks. |
| `lib.rs` | `ChatManager`: the session registry + pump task (`absorb`) + `spawn`/`attach`/`command`/`kill`/`remove`; keeps an internal unused-startup bit (prior journal, Init or admitted Send clears it) so the server can close empty failed launches without losing work; owns the 32 MiB / 64-message retained-Send budget across its channel and the drivers' pending FIFOs (each reservation pairs with its driver echo, which is how `command_as` stamps a daemon-sent message's `UserMessage.origin`; a `SendIfRunning` pairs by its caller-minted key, so one settled with no echo can't lend its origin to the next send). `annotate` journals a daemon-authored event (`AgentMessage`) through the pump's own queue (a weak sender: the channel still closes when the driver drops its). Also folds each session's `Carryover` — what dies with the process (bridge, ultracode, running turn, background work) — for the server's ledger (`carryover()`; `input_activity()` pairs it with whether a send is still queued, the server's idle-at-Init check). `ChatInfo.steers_running` (daemon-internal) folds whether the driver's capabilities list `send_if_running`; agent communication steers a message into a busy chat by it (PROTOCOL.md Pass 65). `Carryover` also keeps the pending wakeup (lost on a restart, so it counts as interrupted work), the jobs and the goal; `ChatInfo.next_wake` / `goal` fold the schedule and goal for the session row, `ChatInfo.plan` (`PlanBrief {done, total, current, next, steps}`: the step in progress, the one `advance` would pick after it, and the first `PLAN_BRIEF_STEPS_MAX` (16) steps as `{text, status}`, each text cut at `PLAN_BRIEF_STEP_MAX` (120), which the dashboard unfolds under a chat's row) / `open_items` the task list and the daemon-journaled open items (both cleared on `Exited`, and seeded from `Journal::reopened` when `SpawnSpec.resumes`; `Reopened` drops both at a `Forked` marker, and a spawn that does not resume journals empty `OpenItems`/`Plan` level-sets when the journal still held them, so a later resume never brings back an earlier conversation's), and every spawn journals `Schedule {carried jobs}` + `Goal {carried goal}` ahead of the driver (`SpawnSpec.carried_jobs` / `carried_goal`, only when `SpawnSpec.resumes`; a Claude respawn the ledger did not seed falls back to `Journal::reopened`; a respawn of an id whose previous journal is still alive — its pump draining the writer after `Exited` was already broadcast — continues that same `Journal` (one writer, one ring, continuous seq) through the manager's weak per-id map, so the carried state and the next seq never depend on what the writer had flushed). And the running turn's main-thread wait (`main_wait()`: the turn's start + its open `cross_turn: false` calls classed `Subagent`/`Command`/`Tool`; codex's collab `wait` by `codex::COLLAB_WAIT_TITLE`, claude's synthesized `task:` rows excluded) — off the wire, read by agent communication (PROTOCOL.md Pass 44). | adding session lifecycle, changing fan-out, touching `ChatInfo`, or command admission. |
| `driver.rs` | The `AgentAdapter`/`Mapper` traits, `SpawnSpec` (incl. protocol-side `initial_model`, `initial_ultracode`, `agent_version`, `rollback_turns`, native `fork_at`, quiet `portable_context`, and codex's `developer_note`), `DriverIo`, `DriverExit`, handshake/kill timeouts and pre-Init startup progress; `StartGate` (`SpawnSpec::start_gate`: the child's spawn waits, showing the gate's line, until the embedder says its folder exists — a refusal is the startup's visible error, a close ends it at once, and the handshake budget starts after); the harness `run_driver` (journals the probed version on `Init` + a non-fatal drift log line when no whole token of it equals `tested_version()`, surfaces startup-failure as a visible event, and drives the `tick`/`drain_pending` mapper hooks). | adding a new agent, changing spawn inputs, exit classification, or the version/startup/teardown harness. |
| `model.rs` | The normalized `AgentEvent` / `AgentCommand` types (ACP-shaped), including bounded slash catalogs, native skill input blocks, the latest-wins `RemoteControl` event + `SetRemoteControl` command, `UserMessage.origin`, and the transcript surfaces (`ToolSummary`, `SubagentFinished`, `TurnTokens`, `ActivityLine`, `SubagentInfo` — a subagent's handle, served model and kind, latest-wins per row; `BackgroundTask.monitor/ambient/model`); loops and goals (`Schedule` level-set, latest-wins `Goal` with its one-shot `ended`, `TurnCause`, the `SetGoal`/`PauseGoal`/`ResumeGoal`/`ClearGoal` commands; Pass 47); `ModeSwitch.sign_in` (the server's marker for a relaunch on a new sign-in; additive), agent communication's `AgentMessage` (journal-only), the daemon's `OpenItems` level-set (journal-only, `OpenItem` — `question` and `pick`, optional `why`/`because`/`options` of `OpenOption {name, note?}` — + the `OPEN_ITEM*` caps; its `closed` [`ClosedItem`] records what one call settled and is never folded) and `SendIfRunning` (join the running turn or settle `Dropped`, never open one), the `agent`/`mastermind` origins and `page` (`ORIGIN_PAGE`: a send the user made with a click in a page the agent embedded — the one origin a window may ask for, `chimaera-server` `ws.rs` `asked_origin`), `comms_title_suffix` (both drivers name a comms call's target); authoritative command-ingress validation, `Usage`, the delta `Coalescer`, and the size caps (`COMMAND_*`, `cap_output`, `cap_head_tail`, `DIFF_*_BUDGET`, `BG_*`; `cap_slash_catalog` bounds every driver's composer catalog by rows and serialized bytes, Pass 63); `plan_reanchor_note`, the plan an agent is handed back after a compaction (each step with its tool status word, cut to `PLAN_NOTE_STEP_MAX`, folded under `PLAN_NOTE_MAX`; `None` with no step left; Pass 69). | adding an event/command kind, or a cap. |
| `autonomy.rs` | Claude's self-resuming work, from its frames (PROTOCOL.md Pass 47): `ScheduleTracker` (the pending `ScheduleWakeup` and the session jobs from their tools' calls and structured results; CronList is the whole truth; `on_cli_turn` names what fired a turn the CLI opened itself and spends or advances it — by the CLI's own `wakeup_source` (`FireSource`, 2.1.310) when the init advertises it, else by what is due; carried jobs seed it after `--resume`; a recurring job ends when its `CronCreate` result's `maxAgeMs` says, 30 days from 2.1.330, else 7 days, Pass 63) and `GoalTracker` (`/goal`'s replies set/clear/adopt, a synthetic Stop-hook frame whose brackets hold the condition counts a check). Pure; the driver journals what it returns. | loops, wakeups, jobs, Claude goals. |
| `cron.rs` | A 5-field local-time cron (`parse`, `next_after`, Claude's stable per-job jitter `jitter_offset_ms` / `next_run_ms`) over `localtime_r`, stepping minutes DST-safely with a two-year bound. | a job's next run. |
| `claude.rs` | The Claude Code driver: bidirectional `stream-json` + the `control_response` protocol, incl. the Remote Control bridge (`remote_control` control + `system/bridge_state`, `SpawnSpec.remote_control` at-start), auto-compact (the threshold: `ContextUsage.auto_compact_at` from `effective.env.CLAUDE_AUTOCOMPACT_PCT_OVERRIDE` against `get_context_usage` `autoCompactThreshold`, Pass 55; `SetAutoCompact` → `apply_flag_settings {autoCompactEnabled}`; `AutoCompact` from the `get_settings` `effective` read-back, confirmed by `get_context_usage` `isAutoCompactEnabled` while it reads on, which names an environment variable holding it off in `disabled_by`; the read after a pick carries `picked`; a reopened conversation's pick rides the server-written `--settings` file, never a handshake apply; compaction completes on `compact_boundary`, which carries the trigger, PROTOCOL.md Pass 50), the initialize offer flags, the tool-family titles, narration classification (a thinking block's signature says whether it is prose — held briefly until known; a block the hold already let out as thought is retracted into prose by a later narration verdict, `ThoughtRetracted`; `signature_is_narration`), per-batch tool labels, the hidden rows (the Task family and TodoWrite feed the plan; chimaera's own `mcp__chimaera__update_plan` — `CHIMAERA_PLAN_TOOL` — and `mcp__chimaera__open_items` draw no row, the daemon journals that plan and those items itself), the subagent/background/monitor lifecycle, the limit event's `windows` (every request's `unifiedWindows`: session + weekly) and `usage_windows` (the `get_usage` parser the /usage panel and the daemon's Agent-settings read share), and `note_subagent` (the served model from the hidden `parent_tool_use_id` frames and `tool_use_result.resolvedModel`); feeds `autonomy.rs` (schedule tools, an unminted `command_lifecycle started` while idle = the CLI's own turn, with its `wakeup_source`, `/goal` replies, synthetic Stop-hook frames); on `interrupt_requeue_taken_v1` writes waiting messages with `requeue_if_interrupted_within_ms` and holds one the CLI just took in (`Taken`) until a Stop can no longer put it back, and names the Stop's turn (`for_user_message_uuids`; a `spared` receipt disarms the watchdog) (PROTOCOL.md Pass 53); a ✕ the CLI answers `cancelled: false` while it still holds the message unqueued (`held_cancels`) is sent again on that message's `queued` frame, and `system/session_writes_lost` becomes one Notice (Pass 59); `system/commands_changed` replaces the slash catalog mid-session (`Catalog`), and `system/init`'s `plugin_errors` / `mcp_server_errors` are each one Notice said once per text (Pass 63). Pinned to `TESTED_CLAUDE_VERSION`. | claude protocol work. |
| `acp.rs` | Shared ACP v1 adapter for Grok Build, Google Antigravity and Cursor CLI (`cursor-agent acp`; a failed `authenticate` becomes the adapter's `sign_in` hint, Cursor's blocking `cursor/*` extension requests are refused with a visible Notice, its `cursor/update_todos` is the plan card — merged by id, answered `accepted` — and its `updateTodos` / Grok's `todo_write` / `agy acp`'s `update_steps` rows draw nothing; ACP's stable `usage_update` is the context window for any agent, a prompt response's `usage` the turn's tokens (`turn_usage`: `agy acp`, agy-acp 1.4.5) and `session_info_update {title}` the `SessionTitle` (Pass 65); after each completed Grok turn the adapter asks `_x.ai/session/info` (context) and `_x.ai/billing` (`grok_billing_usage`, the weekly credit window; deduped; a refusal is silent); a `tool_call_update` that renames a row — Cursor's "MCP: tool", Grok's "use_tool" — re-emits its `ToolCall`; a finished shell call with no `content` draws its `rawOutput` — agy `combinedOutput`, Cursor `stdout`/`stderr`; a model id that bundles its thinking level, agy-acp 1.2.1's `gemini-3.8-flash-high`, is sent as the model plus `thought_level` it now is, Pass 61; Antigravity runs as the CLI's `agy acp` (`ANTIGRAVITY_CLI`) or the deprecated standalone server (`ANTIGRAVITY`, `is_agy_standalone_server`; kept working, new Antigravity work targets `agy acp`, Pass 65): both servers' questions are question cards — `agy acp`'s `elicitation/create` form (advertised to it alone), 1.4.5's `interaction_*` permission request — other `agy acp` forms are MCP-style form cards or declined, a permission's diff goes to its row first, Antigravity rows read `Read:`/`Edit:`/`Write: <file>` / `Agent: <Role>` / `<server>: <tool>` (`call_mcp_tool`, Pass 73) with `command` and `ToolRenderData`, `update_steps` maps directly to `AgentEvent::Plan`, the shell preamble is cut, and `agy acp` takes a mid-turn Send into the running turn (`steers`), Pass 62; `ANTIGRAVITY_CLI` and `CURSOR` advertise launch-gated `ACP_BYPASS_MODE` ("Full access", #527) and pin it while `SpawnSpec.launch_bypass` is set): runtime catalogs/capabilities, approval replies — incl. `SpawnSpec.mcp_auto_approve` answered at the permission request in each agent's live-captured MCP-call shape (`mcp_call`, PROTOCOL.md Pass 45, Pass 62, Pass 73; allow-once only, exact shape only) — queued turns (Send now joins every waiting message into one prompt, `Queued.joined`, Pass 60), cancellation and deferred conversation-copy forks. Grok advertises no modes, so the adapter offers Normal / Full access while Grok lists `/always-approve` — the switch is a `session/prompt` that occupies the session like a turn (sends queue behind it, it waits for a running turn), confirmed only by a zero-token reply; a handshake restore is not a pick (`restoring`). | ACP protocol work. |
| `cursor_launcher.rs` | Cursor CLI's Windows launcher (`cursor-agent.cmd` / `.ps1`) run as the package's own `node.exe index.js`: `install` hands `redirect` to `chimaera_core::proc::redirect_launchers` (the daemon's `AppState::new`, the test bed and `acp_live`), so every spawn that names the launcher, a terminal's included, starts node directly with the `.ps1`'s `CURSOR_INVOKED_AS` and `NODE_COMPILE_CACHE`. `None` on Unix. | Cursor on Windows: a start that goes through cmd.exe or PowerShell quoting. |
| `elicitation.rs` | Bounded MCP form schema normalization and typed reply validation shared by Claude/Codex. Input requests are distinct from tool approvals; accepted values are never added to resolution events. | MCP forms, URL requests, nested objects, or input bounds. |
| `capabilities.rs` | Normalized session controls and compatibility defaults for legacy Claude/Codex journals. | adding UI capabilities. |
| `codex.rs` | The Codex driver: `codex app-server` JSON-RPC 2.0 (`SpawnSpec.auto_compact_at` opens each thread with `model_post_turn_compact_threshold_percent`, and `CompactThreshold` puts it on the meter, Pass 55; a completed compaction injects the spawn's `developer_note` and the plan note of the last `turn/plan/updated` again, `reanchor`, Pass 69), thread/turn/steer lifecycle (a steer codex read as its turn finished, with no answer, is owed one input-less `turn/start`; PROTOCOL.md Pass 54; a `turn/start` Codex joined into a turn the interrupt watchdog closed adopts that turn, `adopt_running_turn` + the `start_ack` grace, Pass 56; Send now carries the user steers Codex read but never answered into the turn it opens — `steers_awaiting_reply` → `resend_on_redrive`, or an input-less answer turn — Pass 60), native `update_plan` enabled in thread-open config (Pass 48), cwd-scoped `skills/list` + native skill inputs, questions, approvals (incl. the `{permissions, scope}` profile reply) + default auto-review, the clock (`currentTime/read`), a `-32601` refusal (+ one Notice) for every other server request, model/mode settings, the account's usage limits (the sparse `account/rateLimits/updated` codex sends each turn, merged; `account/rateLimits/read` on `/usage` only — a read at turn end kept the app-server from letting an immediate resume take the thread, PROTOCOL.md Pass 46), Remote Control status relay, reasoning summaries (`turn/start.summary: "auto"` unless configured), collab-stint finishes on both multi-agent runtimes (v2 `subAgentActivity` markers; v1, which the model's metadata picks for gpt-5.6-luna and any model without metadata, reports every call — `spawnAgent` included — as a `collabAgentToolCall` and names the child by its `thread/read` nickname; PROTOCOL.md Pass 51), `commandActions` exploration rows, thread goals (`thread/goal/*` → `Goal`, usage throttled to 10 s; read at thread open; `TurnCause goal` on server-started turns; clear-then-set; the user's Stop pauses an active goal; `sleep` items draw a row), and the child-thread reads (`thread/read` for a subagent's model at row open; `on_query` → `thread_to_events` replays a child's turns through an offline mapper for the subagent view). Pinned to `TESTED_CODEX_VERSION`. | codex protocol work. |
| `journal.rs` | Per-session append-only JSONL + bounded replay ring + the native-id→session index (+ each conversation's own model/effort/mode, so a reopen comes back as it was) + the per-agent-kind `AgentPrefsStore` (last model/effort/mode the user picked, `prefs.json`) + `reopened()`, the last `Goal`, `Schedule`, plan brief and open items the journal holds and the waiting messages nothing settled, folded in memory on every append (what a claude respawn starts from, and what every spawn settles `dropped`; never a file read) + dir pruning (`prune_dir`: history oldest-first, never a `keep` id — `ChatManager::prune_journal_dir` adds its live registry; the server adds every agent session — incl. one between processes — and holds the prune until boot restore settles). The gap-replay crown jewel. | anything touching durability, replay, seq numbering, or what a new chat starts with. |
| `transcript.rs` | Bounded offline import of Claude's native transcript into normalized events, reusing the live driver's block helpers so a reopened TUI conversation can seed a chat journal; only `user`/`assistant` records (classified by a top-level-only parse) are parsed or count toward the tail budget, so 2.1.300's per-request `api-request*` records cannot crowd the conversation out; `import_subagent_transcript` reads one subagent's own file (`<session>/subagents/agent-<id>.jsonl`) from a stable 1 MiB-stepped window so a live view can append instead of reloading. Blocking reads must run off the reactor. | importing native conversation history. |
| `subagent.rs` | Reading one subagent's conversation: `SubagentTranscript` (events + `epoch` window stamp + model), `DriverQuery` (an ephemeral read the daemon asks a LIVE driver — `Mapper::on_query`, `ChatManager::subagent_transcript`; never journaled), `valid_agent_id`. | the subagent view's data path. |
| `ndjson.rs` | Line-oriented JSON transport over child stdio (`JsonlChild` and its split halves), with per-line length caps and cancel-safe line reads; each child leads its own process group, which shutdown (and a dropped guard) SIGKILLs so a launcher's native child cannot outlive it. Shared by the structured drivers. | transport/framing, process spawn. |
| `bin/fake-claude.rs` | A scripted fake that speaks enough of the claude wire to exercise ordinary permission turns plus deterministic `background`, `question`, `plan`, `subagent`, `showcase` (every 2.1.281 transcript surface in one turn — narration, labels, a finished subagent, a background command + Monitor and their closes, a monitor-woken turn; `FAKE_SHOWCASE_PAUSE_MS`/`_SETTLE_MS` slow it for a live UI check), `loop` (2.1.300 `/loop` and `/goal` frames: a wakeup that really fires as an unsent-command turn, named by 2.1.310's `wakeup_source`, an interval job, a goal with a failed check, "Stop the loop."; `FAKE_LOOP_DELAY_MS`/`_TICKS`), hang, and failure modes. | writing a hermetic driver/registry or live-UI test. |
| `bin/fake-login.rs` + `tests/fake_login.rs` | A stand-in for the CLIs' sign-in surfaces: Claude's `--version`, `auth status --json`, `auth login`, `mcp list` (one `fakesrv` needing auth), `mcp login --help`/`--no-browser -- <name>`, and agy's `models` and `-p` login. Every login refuses a stdin that isn't a terminal (exit 2, as the real CLIs do; the MCP one stdout too), prints a long page URL, takes the code (`FAKE_LOGIN_CODE`, default `fake-code`) or a callback URL with `code=` on one line, and lands a file in `FAKE_LOGIN_STATE` (default its own folder) that the status commands read. Never a chat driver. | driving the daemon's sign-ins live with no account (set an agent's custom executable to it). |
| `tests/wire_contract.rs` | Golden tests of the `SeqEvent`/`AgentEvent`/`AgentCommand` wire shapes, and `chat_events_fixture`, which writes every `AgentEvent` variant to `web-ui/src/lib/net/fixtures/wire/chat-events.json` for the web UI's consumer test (`crates/chimaera-wire-fixtures`; an unlisted variant is a compile error there). | adding or changing an event; a fixture diff is the contract change. |
| `tests/manager.rs` | Hermetic end-to-end tests via `fake-claude` (no network, no billing). | regression-proofing a change. |
| `tests/live.rs` | The `just chat-smoke` suite against the real Claude/Codex CLIs. Ignored by ordinary `cargo test`; live runs need auth/network and bill turns. | verifying native protocol facts. |
| `tests/acp_live.rs` | `just chat-smoke-acp`, against official Grok/Antigravity/Cursor executables named by `CHIMAERA_TEST_GROK` / `CHIMAERA_TEST_AGY_ACP` / `CHIMAERA_TEST_CURSOR`; ignored by ordinary tests and bills turns. | verifying ACP protocol facts. |

## Model selection and custom models

Model selection and custom model input are separate capabilities:
`custom_model` defaults false on older snapshots and unknown adapters; only
the Claude/Codex adapters grant it. ACP remains catalog-only. Codex model
picks wait for `thread/settings/update` acknowledgement before becoming
`ModelSwitched` picks; older runtimes fall back only for advertised models.
Effort carried to an explicit model must be supported by its current catalog,
including at startup. An unlisted model keeps its native controls.

## Bounded allocations

**Bounded allocations, always.** The daemon must stay light on shared
HPC hosts (target ~150 MB RSS), including compute allocations and an
explicitly allowed login-node deployment. Every channel is bounded; the journal ring and file are
capped; per-line reads are capped in `ndjson.rs`; oversized events are
*replaced*, not stored (an oversized user message is cut to fit, head and
tail kept, so it stays in the transcript with its delivery id). Event caps live **at event construction** (`model.rs`)
so a giant tool input never reaches the journal, the ring, or a client;
every `AgentCommand` is validated before enqueue so WS and programmatic
callers share the same allocation budgets. `ChatManager` then reserves every
Send until its `UserMessage`/`UserMessageUpdate` says the driver consumed or
dropped it, bounding repeated individually-valid commands too.

## Never block the async pump

**Never block the async pump.** `Journal::append` is `async` and yields under
backpressure; the writer thread does the blocking fs. Never hold the `info`
mutex across an `.await`, and never do blocking fs on the pump's worker
(spawn_blocking it — see `absorb`'s index write).

## The seq is monotonic and gap-free

**The seq is monotonic and gap-free per session.** Don't reset it, don't skip
it, don't reorder it. `open` repairs a crash-torn tail rather than reusing a
seq; `attach` clamps a client whose `last_seq` is ahead of the journal head
(stale → replay from 0). If you change `SeqEvent`'s serialization, keep `seq`
the first key (the write-path scan and a `debug_assert` depend on it).

## Wire formats are pinned, not trusted

**Wire formats are pinned, not trusted.** Claude/Codex's wires are
unversioned; ACP negotiates protocol v1, but CLI behavior can still drift.
Every driver pins a tested CLI version (`TESTED_*_VERSION`). A native-driver
or CLI change requires **`just chat-smoke`**; ACP changes also require
**`just chat-smoke-acp`** against the affected real agents. Live runs bill
turns; hermetic tests cannot catch upstream drift. Record new wire facts in
their [`protocol/`](protocol/) topic file the moment you learn them, then add a
dated entry to [`protocol/passes.md`](protocol/passes.md).

## Drivers share one normalized contract

**Drivers share the same normalized contract.** They implement the same
trait and model. For caps, turn-end resets and unhandled-frame cases, audit
the other adapters too. Provider capabilities may differ; never manufacture
controls a protocol does not support.

## Adding a new agent (the happy path)

1. Implement `AgentAdapter` in a new module; spawn a `JsonlChild`, translate the
   native protocol into `AgentEvent`s, consume `AgentCommand`s, classify exit as
   a `DriverExit`. Reuse `ndjson.rs` for framing — do not re-roll a line reader.
2. Emit only normalized `model.rs` events. If you need a new event kind, add it
   there (stable serde tags) so every surface gets it for free.
3. Implement `tested_version()` + `kind()` (no default impl) and pin the tested
   CLI version; the harness journals the launcher-probed version on `Init` and
   warns (never blocks) on drift from your pin — see [version detection](protocol/cross-agent.md#version-detection). Override `tick`/`drain_pending` if your driver has time-driven
   work or asks/queued sends whose reply route dies with the process (otherwise
   they no-op). Add a `tests/live.rs` case behind the same env gate; record the wire
   facts in the topic file, then a dated entry in `protocol/passes.md`.
4. The server (`chimaera-server`) decides *which* adapter to spawn — this crate
   just runs the one it is handed.

## Gotchas

### Hooks are unreliable in chat mode

Hooks are unreliable under structured mode (claude `UserPromptSubmit` never
fires for stdin `user` messages; `Stop` misses). The **protocol is
authoritative** for the session lifecycle in chat mode — derive state from
events, not hooks. Claude Code runs no `http` hook for `SessionStart`, so the
server's SessionStart entry is a command hook (PROTOCOL.md Pass 69).

### Codex startup hooks and delivery

Codex `turn/started` precedes its blocking startup hooks and does not prove the
opening input reached native history. `hook/started|completed` exposes synchronous
SessionStart/UserPromptSubmit progress; `userMessage.clientId` confirms delivery.
An interrupt before that confirmation warns the user to resend the original input.

### Background work dies with its process

Background work is cross-turn but process-owned. Every successful driver
spawn journals an empty `BackgroundTasks` level-set before its first event;
this is the crash/restart boundary that keeps a reused journal from reviving
tasks that died with the previous daemon process. The same boundary settles
every waiting message the journal left unsettled (`Journal::reopened().waiting`)
`dropped`: it lived in the dead process's queue, and no later driver knows its
id, so its bubble would otherwise wait forever.

### A resumed Claude session's id

Take a resumed claude session's native id from `system/init`: older CLIs
forked a NEW id on `--resume`, 2.1.283 keeps it (PROTOCOL.md Pass 33). Never
pin `--session-id` with `--resume`. Codex resumes in-protocol (the id survives).

### Stopping a driver

Every stop we initiate SIGTERMs the child before closing stdin
(`ChildGuard::terminate`; then the grace, then SIGKILL), and a daemon stop
runs it for every live driver (the server's `stop_all_for_exit`) instead of
the runtime's drop-time SIGKILL. Claude's Bash shells and Monitors are
detached, so only its SIGTERM handler ends them; a bare stdin close leaves
the shell running and wakes a turn when the Monitor stops (PROTOCOL.md
Pass 32). What the process held is `Carryover`; the server snapshots it
BEFORE the stop, because the teardown journals the bridge off and an empty
background set.

Windows has no SIGTERM. `terminate_pid` sends Ctrl+Break into the child's
own hidden console instead, and `ChildGuard` sends it only when the driver's
`stops_on_ctrl_break` says the agent handles it like SIGTERM (Claude). Codex
dies on a break with `0xC000013A`, and it and the ACP agents already exit on
the stdin close (PROTOCOL.md Pass 80). Without the break, Claude sat out the
whole grace with a background shell running and was ended by the job.

### A session outlives its process

An idle session's process can be stopped while the session stays registered
(`ChatManager::sleep`): `ChatInfo.alive` stays true and `asleep` is set, so
`contains(id)` and `alive` both hold for a session with no process. Ask
`ChatInfo::has_process()` before stopping or waiting on one; `kill` returns
false for a sleeping session and no exit will follow. `ChatSession::busy()`
is the only place that decides whether a session is idle enough to stop: a
new kind of pending work belongs there. Commands for a sleeping session are
held, never refused, and `AgentCommand::while_asleep` (an exhaustive match)
says which of them start a process. `asleep` is set when the stop is asked
for, so the same holds while the old process is still going
(`is_stopping`). A sleeping session replaced under its id gives up what
it held through `take_held`, for the successor; `fail_wake` ends a sleeping
session once and says whether it did. The sleep's stop is the ordinary stop
above, on Windows too: Ctrl+Break for Claude, the stdin close, then the Job
Object ends what is left, windowed programs excepted. For the host's own
check of programs left running, `first_turn_since_spawn` gives when the
running process's first turn started (new with each process), and on
Windows `tree_view` a question-only handle on its Job Object. The whole contract:
[cross-agent.md](protocol/cross-agent.md#sleep-and-wake).

### Remote Control is process-owned

Remote Control is process-owned on both wires: claude's bridge dies with the
driver (teardown journals the Off), codex's lives on its app-server DAEMON
(a per-session app-server only reports `disabled`; no enable RPC exists).
The `RemoteControl` event is latest-wins and a fresh `Init` resets it.

### Portable branch context

Portable branch context is spawn initialization, never a synthetic `Send`:
Claude reads the runtime prompt file from argv; Codex carries top-level
`developerInstructions` on thread open. Opening a branch must stay idle. ACP has no system-context field: it holds the copy until the first real user prompt; the server recovers an undelivered copy from the fork marker after restart. Where the agent cuts long prompts off the end (`AcpAdapter::prompt_text_cap`, Antigravity), the copy is fitted beside the user's words at send time by leaving out whole rows (`model::fit_fork_context`), so the cut does not take the message. A message too long to leave room even for the bare frame goes alone, and the copy stays held for the next one (`ForkContextConsumed` follows only a prompt that carried it).

### Dead ProtocolError sessions

`DriverExit::ProtocolError` sessions are kept in the registry *dead* so the UI
can show the failure — remove them deliberately, don't assume `contains(id)`
means alive.
