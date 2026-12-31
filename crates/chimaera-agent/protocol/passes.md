# Agent protocol history: dated passes

This file is the dated history of the agent wire protocols. You never need it for orientation. The current contract is in the topic references ([claude-code.md](claude-code.md), [codex.md](codex.md), [acp.md](acp.md), [mods.md](mods.md), [cross-agent.md](cross-agent.md)) behind the [index](../PROTOCOL.md).

The `## Pass N` headings below are the targets of every "PROTOCOL.md Pass N" reference in code and docs. Dated sections without a pass number keep their date in the heading.

Each section is the original record, kept whole and in date order. Its "ADOPTED", "superseded" and "not adopted" notes describe the state on that date. Where a later pass changed a fact, the topic references hold the current one.

## Original file header (title and sources legend, last updated at Pass 44)

The pre-split file was titled "Agent protocol facts (live-verified + extension-mined)". Its header read:

The wire formats this crate speaks are unversioned. This file records what we KNOW, how we know it, and what we have not adopted yet. Re-verify with `just chat-smoke` whenever a CLI updates; pins live in `claude.rs` / `codex.rs` (`TESTED_*_VERSION`).

Sources:
- **live**: probed against the real CLIs (claude 2.1.206, codex 0.142.5; codex 0.144.2 from Pass 16 on; claude 2.1.259 + codex 0.153.0 from Pass 30 on; claude 2.1.280/2.1.281 + codex 0.156.1 from Pass 31 on; claude 2.1.283 + codex 0.157.1 from Pass 33 on; claude 2.1.289 + codex 0.160.0 from the October refresh; claude 2.1.300 + codex 0.162.1 from Pass 43 on, Pass 44 too).
- **official schema/docs**: Codex's upstream `codex-rs/app-server/README.md` and the version-specific output of `codex app-server generate-ts` / `generate-json-schema` (the preferred shape inventory for the installed pin; live probes still establish ordering and conditional behavior).
- **vsix**: mined from the official VS Code extension bundles (Anthropic.claude-code 2.1.204, openai.chatgpt 26.5623.141536 — the extensions are GUIs over these same protocols).

## Pass 2 (2026-07-08 — vsix): extension mining

### Claude: slash-command execution model

The extension hardcodes NO command list — the palette mirrors the CLI's reported catalog (`claudeConfig.commands`, each `{name, description, argumentHint, aliases}`; plugin duplicates invoke via a namespaced `plugin:name` alias). Everything is sent to the CLI as `/name` prompt text except: `/remote-control|/rc` (client-side toggle), `/context` and `/usage` (open native panels). **Slash sends bypass the message queue.** Command results round-trip as user-message text wrapped in `<local-command-stdout>`/`<local-command-stderr>`. The permission-mode cycle is `default → acceptEdits → plan` (+ `auto` when `autoModeAvailability` is `"available"`); thinking toggles via `setThinkingLevel("off"|"default_on")`.

### Claude: permission dialog semantics

Accept → `{behavior:"allow", updatedInput, updatedPermissions}`; the "always" button re-stamps `permission_suggestions` with a user-chosen destination — cycler over `localSettings` ("this project (just you)", .claude/settings.local.json) / `userSettings` ("all projects") / `projectSettings` ("this project (shared)") / `session` ("this session", unsaved). Suggestion types: `addRules`, `addDirectories`, `setMode`. Deny → `{behavior:"deny", message, interrupt}` with the directive constant ("The user doesn't want to proceed… STOP what you are doing and wait…", `interrupt:true`); feedback-denials append the user's reason with `interrupt:false`. Plan approvals: "Yes, and auto-accept" / "No, keep planning"; plan comments ride `updatedInput.{userFeedback,userComments}`.

> **Deny → abort (needs live re-verify in chat-smoke).** Because the standard deny carries `interrupt:true`, the CLI ABORTS the turn — it emits an `is_error:true` result (→ `TurnAborted`), NOT a success result. `fake-claude` now mirrors this. UNVERIFIED: `on_result` clearing the `queued_sends` FIFO on any `is_error` result assumes the CLI drops its native stdin queue with the aborted turn (each cleared uuid now also emits `UserMessageUpdate{dropped}` — see pass 8 — so the journal records the drop); the driver also defensively opens an implicit turn if a stream/assistant/tool frame arrives with `turn_active == false`, so a wrong assumption degrades to a correct boundary instead of a phantom turn. Confirm the real queue-after-abort behavior and delete this note.

### Claude: checkpoints / rewind (superseded by pass 4 — now built)

Checkpoint key = the USER MESSAGE UUID. Control request `{subtype:"rewind_files", user_message_id, dry_run}` → `{canRewind, filesChanged[]}` (dry-run feeds the confirm dialog). The conversation side forks: `--fork-session --resume-session-at <uuid>` where the uuid is the message PRECEDING the selected user message. To support this, our journal must record the CLI's message uuids.

### Codex: the settings/model/effort truth

`turn/start` carries the full per-turn config: `{threadId, clientUserMessageId, additionalContext, input, environments, cwd, approvalPolicy, approvalsReviewer, sandboxPolicy, permissions ( ":read-only" | ":workspace" | ":danger-full-access" ), runtimeWorkspaceRoots, model, serviceTier, effort, multiAgentMode, summary, personality, outputSchema, collaborationMode, attachments}`. `thread/settings/update {threadId, ...settings}` changes them mid-thread — the extension probes it and falls back to per-turn fields on method-not-found. Efforts: `minimal|low|medium| high|xhigh` (+gated `max`/`none`/`ultra`); default model `gpt-5.5`, default effort `medium`. Wire param is `effort` (webview calls it reasoningEffort; collaborationMode.settings uses snake_case reasoning_effort). Thread start/resume/fork responses return the effective top-level `reasoningEffort`; `thread/settings/updated {threadId, threadSettings:{effort, ...}}` is the authoritative read-back after a settings change. Chimaera seeds thread open from its persisted per-conversation/latest choice or Codex's `config/read` value, seeds the effort chip from the open response, applies selections through `thread/settings/update`, and journals the read-back. The explicit `turn/start.effort` remains the compatibility path when settings/update is absent. Plan mode must update both the top-level `effort` and its nested `collaborationMode.settings.reasoning_effort` or the stale nested value can win. **`model/list` `{includeHidden, cursor, limit}` → `{data:[{model, defaultReasoningEffort}]}` — adopt for the model picker instead of a curated list.** `collaborationMode/list` → plan/default modes (`{mode, settings:{model, reasoning_effort, developer_instructions}}`).

### Codex: approvals, fully

Decision is a STRING-OR-OBJECT union: `"accept"` | `"acceptForSession"` | `"decline"` | `{acceptWithExecpolicyAmendment:{execpolicy_amendment}}` | `{applyNetworkPolicyAmendment:{network_policy_amendment}}`. Approval kinds: exec, patch (`item/fileChange/requestApproval`, params carry `{itemId, grantRoot?, reason?}`), network ("allow this host…"). File-change approvals accept only accept/acceptForSession/decline. UI wording: "Yes" / "Yes, and don't ask again this session" / "Yes, and don't ask again for commands that start with {cmd}".

Pass-4 corrections (adopted): `availableDecisions` does NOT exist in the current extension — the CLIENT composes object decisions from request params: exec approvals carry `proposedExecpolicyAmendment` (array of command tokens; invalid if joining them would contain a newline) and network approvals are regular `item/commandExecution/requestApproval`s with `networkApprovalContext.host` + `proposedNetworkPolicyAmendments` (pick the `action:"allow"` entry, send it back VERBATIM inside `applyNetworkPolicyAmendment.network_policy_amendment` — snake_case key, camelCase amendment). File-change approvals resolve their diff by `itemId` against the already-streamed fileChange item.

### Codex: fileChange item

`{type:"fileChange", id, status: inProgress|completed|failed|declined, changes:[{path, diff, kind:{type: add|delete|update, move_path?}}]}` — `diff` is FULL CONTENT for add/delete, unified hunks for update (`move_path` = rename). Live patches stream via `item/fileChange/patchUpdated` `{itemId, changes}` (wholesale replace) — **ADOPTED**: the driver re-runs the fileChange upsert on each patchUpdated so `item_locations` and the Edit card stay current, and an approval arriving after it names the right files. Reasoning deltas stream via `item/reasoning/textDelta` and `item/reasoning/summaryTextDelta`.

### Codex: notification inventory beyond ours

`turn/plan/updated`, `turn/diff/updated`, `item/plan/delta`, `item/commandExecution/{outputDelta,terminalInteraction}`, `item/mcpToolCall/progress`, `item/tool/requestUserInput`, `serverRequest/resolved`, `model/rerouted`, `thread/name/updated`, `thread/compacted`, plus the full webview method allowlist (thread/fork, thread/rollback, thread/compact/start, permissionProfile/list, fuzzyFileSearch, gitDiffToRemote, …) — see the mining transcripts.

## Pass 3 (2026-07-08 — vsix, spec completion): extension mining

### Claude: usage + context (adopted)

`{"subtype":"get_context_usage"}` → response `{model, totalTokens, rawMaxTokens, percentage, categories:[{name,tokens,isDeferred}], memoryFiles:[{path,tokens}], agents:[{agentType,tokens}]}` (camelCase). `{"subtype":"get_usage"}` (SDK marks it EXPERIMENTAL) → `{subscription_type, rate_limits:{five_hour, seven_day, seven_day_sonnet, seven_day_opus, …: {utilization, resets_at}, model_scoped:[{display_name, utilization, resets_at}]}}` — utilization is 0–100 HERE, but the streamed `rate_limit_event` uses a 0–1 fraction and epoch-seconds `resetsAt`. Labels: five_hour="session limit", seven_day="weekly limit", per-model "weekly {name}".

### Claude: thinking toggle (adopted)

Binary: `{"subtype":"set_max_thinking_tokens","max_thinking_tokens":31999, "thinking_display":"summarized"|null}` (on) / `max_thinking_tokens: 0` (off). No tiers in this build; spawn-time equivalent is `--thinking`.

### Claude: mentions/attachments wire format

File mentions ride the PROMPT TEXT: `@{rel}`, `@{rel}#L{a}-{b}` (also `#{a}-{b}` / `:{a}` accepted). Selection context is a separate text block: `<ide_selection>The user selected the lines {a} to {b} from {path}:\n{text} \n\nThis may or may not be related to the current task.</ide_selection>`; terminal grabs are `<terminal name="N">…</terminal>` blocks. Images: standard base64 image blocks; text files as `document` blocks with `title`.

### Claude: subagents + queueing truth

Subagent status frames: `system/task_started {task_id, task_type, description, prompt}`, `system/task_progress {task_id, last_tool_name?, summary?, usage:{total_tokens, tool_uses, duration_ms}}`, `system/task_notification` (close, with verdict — see below). The official client HIDES parent_tool_use_id-tagged transcript frames — the visible surface is the Task tool row ("Agent: {description}"). No client-side message queue exists: mid-turn user frames go straight to stdin (the CLI queues); `{"subtype":"cancel_async_message","message_uuid"}` un-queues. Slash sends bypass queueing.

Live-verified at 2.1.207 (probe 2026-07-15, `-p --output-format stream-json` stdout): **the subagent tool itself was renamed `Task` → `Agent`** (the tool_use block's `name`; input still carries `description` + `prompt` — drivers must match both names), the task frames grew richer, and background work now rides the same lane. `task_started` carries `tool_use_id` (exact binding to the spawning tool card — the old opaque-key/description-match caveat is solved wire-side) plus `subagent_type` for agents; `task_type` values seen: `local_agent` (Task subagent), `local_bash` (backgrounded Bash — binary mining also names local_command/local_workflow/remote_agent). `task_notification` is a rich close: `{task_id, tool_use_id, status ("completed"|"failed"|"stopped"), output_file, summary, usage:{total_tokens, tool_uses, duration_ms}}`. New subtypes on the same wire: `task_updated {task_id, patch:{status, end_time}}` (patch semantics) and `background_tasks_changed {tasks:[{task_id, task_type, description}]}` — a REPLACE-the-set signal (empty array = none left). The driver binds by tool_use_id when present (description fallback for older CLIs) and honors the notification verdict. The background lane (non-`local_agent` task_started + task_updated + background_tasks_changed + the notification close) feeds the normalized `background_tasks` level-set event and the chat UI's background tray. **Correction (Pass 23): `task_started` alone does NOT mean background** — a foreground Bash emits an identical one. Only `background_tasks_changed` adopts; `task_started` enriches.

**Background frame ORDER, live-verified 2.1.207** (raw `-p stream-json` probe, backgrounded `sleep 8`): at spawn, `background_tasks_changed` (set WITH the task) arrives immediately BEFORE `task_started` — same instant. At settle, the removal precedes the verdict by ~10 ms: `background_tasks_changed {tasks:[]}` → `task_updated {patch:{status: "completed", end_time}}` → `task_notification {status, summary ("Background command … completed (exit code 0)"), output_file}` — then a fresh `system/init` and a bare no-turn `result` (the CLI telling the model). So a driver that forgets a task at the set-change drops the verdict: chimaera parks removed-but-unverdicted tasks in a bounded departed buffer and folds the close from the notification (the only frame carrying summary + output_file). No `task_progress` fires for background tasks.

**stop_task is generic over the task registry** (binary mining + LIVE-VERIFIED 2.1.207: a `stop_task {task_id}` with a running local_bash key killed the shell and produced `task_notification {status:"stopped", summary: <the description>, output_file}`; a natural finish produces `status:"completed", summary:"Background command \"…\" completed (exit code 0)"`): the control's schema is `{subtype:"stop_task", task_id}` described plainly as "Stops a running task"; the handler resolves the id from the SAME registry that holds every task type (local_agent, local_bash, remote_agent, …) and dispatches a per-type kill driver ("Unsupported task type" error otherwise). `not_found`/`not_running` errors are acked as SUCCESS (`{}`), so a stop racing the task's own finish is harmless; the kill emits a `task_notification {status:"stopped"}`. So the background tray's kill button sends the native background task_id through the existing stop_task control — no separate shell-kill control needed (the `{task_id, shell_id}` shape seen in earlier mining is registry-internal state, not a distinct control). The `background_tasks` CONTROL (Ctrl-B parity) is the other direction: `tool_use_id` present backgrounds that one task, ABSENT backgrounds all foreground tasks (Bash commands and subagents); each backgrounded tool call returns a "running in the background" tool_result immediately and settles later via task_notification.

### Codex: model/list + settings + steer (partially adopted)

`model/list {includeHidden, cursor, limit}` → `{data:[{model, hidden, isDefault, defaultReasoningEffort, supportedReasoningEfforts: [{reasoningEffort, description}]}]}` — the model picker's source of truth. `thread/settings/update {threadId, model|effort|collaborationMode| permissions|personality|serviceTier|multiAgentMode}` with feature-detect fallback to per-turn `turn/start` fields (our current behavior IS the fallback path). `turn/steer {threadId, clientUserMessageId, input, expectedTurnId}` — on mismatch parse the live turn id from the error and retry. collaborationMode: `{mode: plan|default, settings:{model, reasoning_effort, developer_instructions}}`. `personality`: friendly|pragmatic. `summary` is hardwired "none". No `review/*` RPCs exist (tolerate `enteredReviewMode`/`exitedReviewMode` items silently). Sandbox RPC spelling is camelCase (`workspaceWrite`), config spelling kebab-case. Composer agent modes (UI → wire): read-only→(:read-only, on-request), auto→(:workspace, on-request), full-access→(:danger-full-access, never; confirm dialog), guardian→approvalsReviewer guardian_subagent; approvalPolicy may be a granular OBJECT, not just an enum. Superseded for the current 0.144.2 surface by Pass 18: Chimaera exposes `auto_review`, while retaining `guardian_subagent` only as accepted upstream vocabulary.

## Pass 4 (2026-07-08 — vsix, adoption pass): extension mining

Everything below is IMPLEMENTED in the drivers; live assertions ride `just chat-smoke`.

### Claude: checkpoints/rewind (adopted)

The user-message uuid is CLIENT-MINTED: the extension writes `{type:"user", uuid: crypto.randomUUID(), session_id:"", parent_tool_use_id: null, message:{…}}` to stdin — our driver does the same, so every send has a checkpoint anchor before any frame returns. `rewind_files {user_message_id, dry_run}` → `{canRewind, filesChanged[], insertions, deletions, error?}` restores FILES on the live channel (no restart; the extension then inserts "Code rewind successful"). The conversation side forks with the uuid of the message PRECEDING the selected user message (inbound assistant/user frames carry `uuid` — the driver tracks the last one seen); the extension rewrites transcripts client-side, but the CLI's `--fork-session --resume-session-at <preceding-uuid>` flags exist in the bundled SDK and are what chimaera uses (live-verified via chat-smoke + playground). Fork EXCLUDES the selected message; rewind_files uses the selected message's OWN uuid. **Checkpointing is OFF under `-p` unless the spawn env carries `CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING=true`** (the SDK's `enableFileCheckpointing` option; live: every rewind_files answers `{"canRewind":false,"error":"File rewinding is not enabled."}` without it). Checkpoints track the FILE tools (Write/Edit) only — a Bash-created file reports `filesChanged:[]` and survives the rewind (live). The rewind UI's file list is therefore honest about exactly what will revert.

### Claude: adopted control shapes

- `generate_session_title {description, persist:false}` → `.title`; the extension fires it at the FIRST user send with description = message text (ours does too; result feeds the workbench naming chain as an ai-title).
- `mcp_status {}` → `{mcpServers:[{name, status: connected|failed| needs-auth|pending|disabled, scope, config, error?, tools:[{name, annotations}]}]}` (own IDE server filtered out). `mcp_toggle {serverName, enabled}`, `mcp_reconnect {serverName}`, `mcp_authenticate {serverName, redirectUri}` — params are camelCase.
- `rate_limit_event` frame: `{type, rate_limit_info:{status ("allowed" clears; "rejected" = blocked), rateLimitType (five_hour|seven_day| seven_day_opus|seven_day_sonnet|seven_day_overage_included|overage), utilization (0-1), resetsAt (epoch s), overageInUse}}`. No client-side thresholds — render whatever non-allowed arrives.
- Queueing: NO client queue exists — mid-turn user frames go straight to stdin and the CLI queues them (live-verified: two results, in order). `cancel_async_message {message_uuid}` exists in the SDK; the extension never calls it, but ours DOES now, for the `CancelQueued` command — see Pass 12 for the un-queue reliability.
- Subagents: `task_started {task_id, task_type, description, prompt}`, `task_progress {task_id, description?, last_tool_name?, summary?, usage:{total_tokens, tool_uses, duration_ms}}`, `task_notification` = close with verdict. task_id is an OPAQUE key — but since 2.1.207 the frames also carry `tool_use_id`, so chimaera binds exactly when present and falls back to description-matching (older CLIs), synthesizing an "Agent:" row when no Task card matches. Maps wipe on `result`; an errored/interrupted turn first closes still-open rows as failed. See "Claude: subagents + queueing truth" for the full 2.1.207 shapes (status enum, task_updated, background_tasks_changed).
- Permission destinations: rule/suggestion field is `destination` (localSettings|userSettings|projectSettings|session|cliArg); cycler order is that list minus cliArg; the chosen destination re-stamps every suggestion EXCEPT setMode (which keeps its own). Labels: "this project (just you)" / "all projects" / "this project (shared)" / "this session".
- Thinking: extension-persisted state, not read back from the CLI; spawn flags are `--max-thinking-tokens 31999 [--thinking-display summarized]` or `--thinking disabled`; mid-session = `set_max_thinking_tokens`.
- `post_turn_summary` is UNUSED by the extension (routed, never consumed) — chimaera maps it anyway (`SessionStatus`, latest-wins; pass 17): the rail's status line + attention flag.

### Codex: adopted wire facts

- Images ride `input`: `{type:"image", url:<data URL>}` (or `{type:"localImage", path}` when a shared fs exists — we use data URLs). `turn/start` also carries `clientUserMessageId` (client-minted uuid).
- `skills/list {cwds:[cwd], forceReload:false}` returns cwd-keyed entries with `skills:[{name,description,shortDescription?,interface?,path,scope,enabled}]`. Enabled rows become a bounded composer catalog; selecting an exact skill token adds the native `UserInput` variant `{type:"skill",name,path}` beside the preserved text input. See Pass 26.
- `turn/steer {threadId, clientUserMessageId, input, expectedTurnId}`; on mismatch the live turn id is parsed from the error text (``expected active turn id `x` but found `y` ``) and retried ONCE. Used whenever a turn is in progress (the composer's type-through).
- `initialize` MUST declare `capabilities:{experimentalApi:true}` or `thread/settings/update` answers -32600 "requires experimentalApi capability" (live). The extension also declares `mcpServerOpenaiFormElicitation` and `requestAttestation:false` — we deliberately do not (they change elicitation frames we don't render).
- `thread/settings/update {threadId, ...settings}` FLATTENED camelCase keys (model, effort, collaborationMode, permissions, personality, multiAgentMode); feature-detect fallback on -32601 / "method not found" / "unknown method|variant" → the fields ride each `turn/start` instead. `thread/settings/updated` returns the full effective `threadSettings`; use its nullable `effort` as the selector read-back rather than trusting only client-held state.
- Approval-mode table (adopted): read-only → permissions ":read-only" + approvalPolicy on-request; auto → ":workspace" + on-request; full-access → ":danger-full-access" + never. `permissions` (profile id) and `sandboxPolicy` are mutually exclusive on the wire — we send profiles. approvalPolicy enum: untrusted|on-failure|on-request|never (granular mode sends an object). Plan mode = collaborationMode `{mode:"plan", settings:{model, reasoning_effort, developer_instructions}}` (snake_case INSIDE settings). Pass 18 adds Auto review → `:workspace` + on-request + `approvalsReviewer:"auto_review"`; every mode arm explicitly resets reviewer and collaboration mode so switching cannot leave hidden sticky state.
- `item/commandExecution/outputDelta {itemId, delta, threadId, turnId}` — plain string, appended live (we cap the stream at TOOL_OUTPUT_HEAD; the completed item's aggregatedOutput replaces it).
- Items: `mcpToolCall {server, tool, arguments, status, result (MCP CallToolResult), error, durationMs}`; `webSearch {query, action:{type, url}}`; `contextCompaction`; `enteredReviewMode`/`exitedReviewMode` render nothing (`sleep` draws a "sleep: 5m 00s" row since Pass 47). Plans: `turn/plan/updated {plan:[{step, status: pending|inProgress|completed}], explanation}` is the todo list; `item/plan/delta` streams the PROPOSED plan markdown (plan mode).
- `thread/name/updated {threadId, threadName}` (codex names threads itself → feeds chimaera naming); `thread/name/set {threadId, name}` to write one.
- Context meter math: `tokenUsage.last.totalTokens` (min'd against `modelContextWindow`) — NOT the cumulative total. No baseline subtraction.
- Rate limits: `account/rateLimits/updated` params are ignored by the extension; the source of truth is `account/read {refreshToken:false}` → `{rate_limit:{primary_window,secondary_window:{used_percent (0-100), limit_window_seconds, reset_at (epoch s)}, limit_reached}, plan_type, credits}`. UI warns at >=90, blocked at >=100.
- `turn/interrupt {threadId, turnId}`; "no active turn to interrupt" is a benign race, treated as already-interrupted.
- `error` notification: `{error:{message, codexErrorInfo}, willRetry, threadId, turnId}` — willRetry renders as a transient notice.

## Pass 5 (2026-07-08 — live probe + vsix): models, effort, ultracode

- **The `initialize` control response is the account model catalog**, not just the command list: `models:[{value, displayName, description, resolvedModel, supportedEffortLevels (low|medium|high|xhigh|max), supportsEffort, supportsAutoMode, supportsFastMode, supportsAdaptiveThinking}]` plus `account{subscriptionType,…}`, `agents`, `available_output_styles`. `value` is what `set_model` accepts; `system/init`'s `model` field reports the RESOLVED id, so current-model matching must check both. Haiku reports no effort levels (no knob).
- **Effort**: read via `get_settings` → `applied.{effort, ultracode, model}`; set via `apply_flag_settings {settings:{effortLevel}}` — session-scoped (never persisted to settings files from here). The chips re-read after every apply instead of trusting the request.
- **Ultracode**: settings flag (`apply_flag_settings {settings:{ultracode:bool}}`), "xhigh effort plus standing dynamic-workflow orchestration", session-scoped by design ("interactive toggles never persist it" — schema docstring). Gate: model supports xhigh && workflows not disabled. Live: enabling forces applied.effort to xhigh; disabling keeps the elevated effort until reset.
- **/effort, /ultracode, /workflows, /model, /mcp are NOT in the -p slash catalog** (dialog commands) — native UI interception is the only path. **Superseded at 2.1.259 (Pass 30): `/model`, `/effort`, `/mcp`, `/usage`, `/context`, `/fast`, `/compact` ARE in the catalog now** — the composer's native interception still wins for the ones chimaera renders itself. The "ultracode" PROMPT KEYWORD still works in chat mode (workflowKeywordTriggerEnabled, default true): it opts that turn into the Workflow tool, whose runs render as ordinary tool cards. /workflows the PANEL is TUI-only; the official extension has no equivalent either.
- codex model/list with `includeHidden:false` (the extension's own choice) IS the complete account list — two models on a plus plan is correct.

## Pass 6 (2026-07-08 — vsix, model-switch edge cases). ADOPTED.

The "asked Fable a biology question and got rerouted" family — every frame that can change the serving model mid-conversation:

### Claude

- `system/model_refusal_fallback` `{direction: "retry"|"revert"|"sticky", original_model, fallback_model, content (the CLI's own banner text), request_id?, api_refusal_category? (e.g. "bio"|"cyber"), api_refusal_explanation?, retracted_message_uuids[], uuid, session_id}` — safety flagged the reply; the CLI switches to fallback_model, WITHDRAWS the flagged output (retry/revert), and retries there. Driver: ModelSwitched{retract_current_turn} + Notice(content) + fresh Init (chip follows truth); the client drops the turn's trailing prose. The `switchModelsOnFlag` setting gates the auto-switch ("When off, your session will pause instead").
- `system/model_consent_fallback` `{choice: "consent"|"switch_default"|…, fallback_model, persisted_as_default}` — Fable required usage credits; the CLI switched to the default model. Mapped the same way.
- assistant frames may carry `supersedes: [uuids]` — the message REPLACES earlier output (refusal retries). Driver emits MessagesSuperseded before the new content; the client drops trailing prose instead of appending a duplicate.
- `system/status` `{status, permissionMode?, compact_result?, compact_error?}` — CLI-initiated mode changes (plan exits, applied setMode suggestions) ride `permissionMode`; compaction starts with `status:"compacting"` and settles with `status:null` plus `compact_result:"success"|"failed"` (a failure also carries `compact_error`). The compacting/result lifecycle was live-verified against 2.1.212 with manual `/compact`; it maps to the shared journaled `ContextCompaction` lifecycle rather than an optimistic client state.
- `system/compact_boundary` `{compact_metadata:{trigger, pre_tokens}}` — successful auto/manual compaction marker, including the pre-summary token count. It completes that same lifecycle (the overlapping success status is deduped), and the UI preserves the token count in its completion notice.
- `user_dialog_request` (dialogKinds `fable_overage_consent_prompt`, `refusal_fallback_prompt`) only flows when the client declares `supportedDialogKinds`; we don't, so the CLI resolves these itself per settings — the fallback frames above still tell us what happened.
- NOT mapped, deliberately: `prompt_suggestion`, `system/task_summary` (unused by the extension too).

### Codex

- `model/rerouted` `{threadId, turnId, fromModel, toModel, reason}` — reasons include safety reroutes (`highRiskCyberActivity`). Driver: ModelSwitched + the extension's divider wording ("Your request was routed to {toModel}.") + fresh Init. NOTE: the field names are fromModel/toModel — the first guess (`params.model`/`params.to`) was wrong and silently missed reroutes; fixed with this pass.
- Tolerated silently (as the official client does): `model/verification`, `model/safetyBuffering/updated`, `turn/moderationMetadata`, `enteredReviewMode`/`exitedReviewMode`/`sleep`, `imageGeneration`, `planImplementation` items.

## Pass 7 (2026-07-08 — vsix, the long tail). ADOPTED.

### Claude

- **AskUserQuestion** is a normal `can_use_tool` request (tool_name "AskUserQuestion"); input `{questions:[{question, header, options:[{label, description?}], multiSelect}]}`. Answer = permission ALLOW with `updatedInput:{questions (echoed), answers}` where `answers` is keyed by the QUESTION TEXT and each value is the chosen labels joined ", " (free text rides as a label; "Other" is client furniture). Esc = the standard directive deny. Chimaera renders a QuestionCard, not a permission card. Related setting: askUserQuestionTimeout (60s/5m/10m/never auto-continue).
- **request_user_dialog**: declared via `supportedDialogKinds` on the `initialize` request (we declare refusal_fallback_prompt + fable_overage_consent_prompt — declared kinds MUST be answered or they park). CLI→client control_request `{subtype:"request_user_dialog", dialog_kind, payload (camelCase), tool_use_id}`; answer `{behavior:"completed", result}` / `{behavior:"cancelled"}`. Result strings: overage `consent`|`switch_default`; refusal `retry_fallback`| `edit_prompt`. Outcomes echo later as model_consent_fallback / model_refusal_fallback system frames (pass 6).
- **Parked-prompt redelivery**: the initialize response can carry `pending_permission_requests` / `pending_user_dialog_requests` (full request envelopes) — replayed through the mapper at handshake so a reattached client shows the cards instead of a wedged session.
- **prompt_suggestion** `{type, suggestion}`: idle-composer suggestion (official: placeholder + Tab; ours: a click-to-insert chip). Cleared on send. Setting: promptSuggestionEnabled.
- **background_tasks** `{tool_use_id}` → `{backgrounded}`: backgrounds a RUNNING TOOL CALL (Ctrl-B parity) — not a list call despite the name. **stop_task** `{task_id}` stops a subagent. Both adopted as commands.
- **system/task_summary**: shape/consumer NOT FOUND anywhere (the SDK routes it, nothing reads it) — tolerated.
- Other CLI→client control subtypes seen: hook_callback, mcp_message, elicitation, oauth_token_refresh, host_auth_token_refresh; plus `{type:"keep_alive"}` frames. Unanswered prompts may be settled by another attached client or the CLI's park deadline.

### Codex

- **item/tool/requestUserInput** (server→client REQUEST): `{threadId, turnId, itemId, questions:[{id, header, question, isOther?, options?:[{label, description}]}], autoResolutionMs?}`. Answer by rpc id: `{answers:{<questionId>:{answers:[string,…]}}}` (empty `{answers:{}}` = skip; the official client auto-sends empty after autoResolutionMs). No multiSelect on this method. Rendered as a QuestionCard.
- **serverRequest/resolved** `{threadId, requestId}`: the server settled its own request (timeout / another client / interrupt) — withdraw the matching approval/question card.
- **imageGeneration** items `{id, status, revisedPrompt, result, savedPath?}` — savedPath is a FILESYSTEM PATH (preferred; result may be URL/data-URL/raw base64). Mapped to a tool row whose location opens the image in the native preview; the completed re-emit upserts by id (clients must upsert tool rows, not duplicate).
- **model/safetyBuffering/updated** `{threadId, turnId, model, showBufferingUi, fasterModel?, reasons[], useCases[] (bio/cyber…)}` — "additional safety checks" latency notice (once per turn).
- **thread/status/changed** status union: active{activeFlags: waitingOnApproval|waitingOnUserInput}|idle|notLoaded|systemError — our running/attention states already derive from turn + request events.
- **summaryPartAdded**: official handler is a no-op; sections are really delimited by summaryTextDelta's `summaryIndex`. We insert a thought paragraph break.
- **steered** is NOT a wire type: steering acceptance = an extra `userMessage` item completing inside an in-progress turn (we already echo the send; the item is ignored — no dupes).
- **item/autoApprovalReview/{started,completed}** `{reviewId, targetItemId, action, review:{status: inProgress|approved|denied| timedOut|aborted, riskLevel?, rationale?}}` — the guardian reviewer's verdicts. Adopted in Pass 18 as bounded normalized tool-card updates; the payload is upstream-marked unstable, so unknown actions degrade generically.
- item/mcpToolCall/progress: confirmed ignored by the official client too.

## Pass 8 (2026-07-10 — normalized-wire additions): delivery + user-stop

Additive fields/events on OUR normalized model (`model.rs`), pinned in `tests/wire_contract.rs`; all defaults serialize to nothing, so pre-upgrade journals replay and failure aborts stay byte-identical on the wire.

### UserMessage delivery: `id` + `queued` + `user_message_update`

`UserMessage` now carries the client-minted uuid the driver already stamps on the outbound frame (`id` = claude's checkpoint uuid / codex's `clientUserMessageId`) plus `queued: bool` — true when the agent has NOT consumed the message at echo time. A later `{"type":"user_message_update","id","state":"sent"|"dropped"}` resolves it. Replay is self-correcting: the journal carries the queued echo and the update through the same reducer, so queued-then-sent renders exactly once and queued-never-sent replays dropped.

Emission points, per driver (**superseded by Pass 38 for both drivers**: a mid-turn send is now read at the agent's next step and resolves `sent` when it is read — claude on `command_lifecycle started`, codex on the steer's `userMessage` item):

- **claude** — a mid-turn send echoes `queued:true` and its uuid joins a FIFO (`queued_sends`); the CLI queues the stdin frame natively. When the running turn's result lands, the oldest uuid resolves `sent` — and NOTHING more: the turn boundary opens LAZILY (`ensure_turn`, on that message's first real frame), never a synthetic `TurnStarted` per queued pop. See Pass 11 — the eager synthetic open was the "stuck running" bug, because the CLI produces FEWER results than rapid queued sends. An `is_error` result drops the CLI's queue with the turn: every queued uuid resolves `dropped` before the `TurnAborted`. A coalesced SURPLUS the CLI never runs as its own turn resolves `sent` on the idle-flush (Pass 12), never stuck "queued". `cancel_async_message` un-queueing is now adopted for the `CancelQueued` command (Pass 12).
- **codex** — a mid-turn send echoes `queued:true` and joins Chimaera's FIFO; app-server has no queue RPC because queuing is client policy. Each completed, interrupted, or failed turn promotes exactly the oldest entry into a fresh `turn/start`; later entries remain queued. `SteerQueued{id}` is the explicit native-style promotion into the RUNNING turn and maps to `turn/steer`; it resolves `sent` on the RPC answer. A steer that fails for good (after the one expectedTurnId retry while a turn is still active) resolves `dropped` next to the Error notice. See Pass 21.
- Fresh-turn sends on both drivers echo `queued:false` (field omitted) and never get an update. Transcript-seeded UserMessages carry no `id`.

### TurnAborted `interrupted: bool` — the structural user-stop signal

`TurnAborted` gains `interrupted: true` when the driver positively knows the abort was user-initiated; consumers (the session-rail state machine in chimaera-server `chat.rs`, the chat UI notice) render those as a quiet "interrupted" instead of an error, keying on the flag — the old reason-string matching survives only for pre-upgrade events.

- **claude** — the CLI's `is_error` result carries a free-text (often absent) `result` string that NEVER reliably says "interrupt", so the driver records the one deterministic fact it has: it sent the `interrupt` control request. The flag arms on `AgentCommand::Interrupt` and is consumed at EVERY result (and cleared on opening a fresh turn), so a raced/stale interrupt cannot mislabel the next turn's genuine failure. When armed and the result string is absent, the reason falls back to "interrupted" (not "turn failed"). The deny-with-`interrupt:true` permission path deliberately does NOT set the flag — whether a directive deny should read as a quiet stop is a rail-semantics call for the maintainer.
- **codex** — `turn/completed` with `status:"interrupted"` (which only follows a `turn/interrupt` RPC) maps to `interrupted: true`, reason stays codex's own word "interrupted"; `turn/failed` stays `interrupted: false`.

## Ask lifecycle (questions + permissions) (2026-07-10)

The reply route for every ask (question / permission / dialog) is a per-driver-process pending map, while the ask itself is journaled and replayed forever. Three rules reconcile those lifetimes; both drivers implement all three:

- **Every reply gets a definitive outcome.** A command whose `request_id` no pending map knows (the ask predates this driver process — respawn, toggle, resume) emits `QuestionResolved` (empty answers) / `PermissionResolved{option_id:"expired"}` plus a `Notice`, never a silent drop. The journaled resolution un-wedges every attached client and every future replay.
- **Driver teardown drains pending asks** (`Mapper::drain_pending`, called by the harness right before `Exited`): each pending question resolves with empty answers, each pending permission/dialog resolves `expired` — so no journal ever ends on a dangling ask. A still-parked claude prompt is re-delivered as a fresh request by the next handshake (`pending_permission_requests`), so nothing answerable is lost.
- **`QuestionResolved` carries the user's answers** (`answers: {question_id: [labels]}`, serde-defaulted — additive; empty = resolved without an answer: cancelled/expired/old journal). Clients fold the question + chosen labels into the transcript; replay rebuilds it.
- **`QuestionRequest.expires_at_ms` is an optional absolute Unix deadline**, derived from codex `autoResolutionMs`. The driver remains authoritative; clients only present the countdown. Old journals omit it and replay with no deadline, while new journals never restart the clock on reconnect.

`option_id` vocabulary on `PermissionResolved`: driver option ids on a user decision, `"cancelled"` when the agent withdrew its own ask (claude `control_cancel_request`, codex `serverRequest/resolved`), `"expired"` when the reply route died (teardown drain / stale reply).

Related: claude's `AskUserQuestion` tool_use no longer emits a `ToolCall` row (the QuestionCard is the surface; a bare "AskUserQuestion" row with a stuck spinner was noise) — codex's `requestUserInput` parent item never produced one. `ChatInfo.pending_permission` and the server's `NeedsPermission` rail state now cover questions too.

## "The harness blocked me" — what it is and what surfaces (2026-07-10)

When the agent's prose says a "harness" blocked it, that blockage usually happened BELOW chimaera's event layer and no permission card can exist:

- **claude's own hook layer** (e.g. a repo's destructive-command PreToolUse guard) denies the tool call inside the CLI; the wire carries only the failed tool_result. Chimaera cannot (and should not) synthesize a card from prose — the tool card's failure output is the record.
- **codex full-access** maps to approvalPolicy `"never"` (the official extension's exact table, kept deliberately): codex auto-declines instead of asking, so no `requestApproval` exists. The driver now emits a once-per-turn Notice naming the mechanism ("full access never asks — switch to auto mode to be asked") when a declined item lands in full-access mode. Remapping full-access to an asking policy would diverge from the mined table — a product decision, not taken here.
- **claude unknown dialog kinds** are answered `cancelled` (result strings for unmined kinds are unknown — cancel is the safe floor) but now with a visible Notice naming the kind.
- **claude unknown control_request subtypes** (hook_callback, mcp_message, oauth refreshes…) are deliberately left unanswered — the CLI parks them until its own deadline or another client settles them, and an error reply could break flows that rely on that fallback — but a once-per-subtype Notice names what is waiting.

## Pass 9 (2026-07-10 — permission-UX parity). ADOPTED.

Plan approvals and deny-with-feedback, closing the two biggest permission gaps vs the official clients.

### Claude: ExitPlanMode is a plan approval, not a tool permission

- The plan proposal is an ordinary `can_use_tool` request with `tool_name:"ExitPlanMode"`; `input.plan` is the plan MARKDOWN (live). The driver maps it to a `PermissionRequest` whose additive `plan` field carries the (capped) markdown — the client renders a plan-approval card, and `input_preview` drops the `plan` key so the journal never stores the text twice.
- Options mirror the official card, verbatim and in order: **"Yes, and auto-accept edits"** / **"Yes, manually approve"** / **"No, keep planning"**.
- Approval = `{behavior:"allow", updatedInput}` where updatedInput echoes the input; optional user comments ride `updatedInput.{userFeedback,userComments}` (both fields, same text — the extension's shape; live: the CLI accepts the injected keys and the turn completes). The CLI exits plan mode itself — the mode change rides `system/status` (pass 6).
- "Yes, and auto-accept edits": chimaera sends the allow, then a `set_permission_mode acceptEdits` control request in the same step (a verified control; its ack → ModeChanged). The extension re-stamps a `setMode` permission_suggestion instead — we deliberately use the explicit control so the behavior doesn't depend on which suggestions the CLI happened to attach.
- "No, keep planning" is the deny path: bare = the directive constant with `interrupt:true` (model stops, still in plan mode, waits); with comments = the feedback-denial below, so the model revises the plan immediately.

### Claude: feedback-denials (live-verified)

`{behavior:"deny", message: <directive constant> + "\n\nThe user's feedback: " + <reason>, interrupt:false}` — the tool errors (is_error tool_result) but the turn is NOT aborted: it runs on and ends with a SUCCESS result (contrast the bare deny's `interrupt:true` → is_error result → TurnAborted). The driver journals the reason as a `UserMessage` event, since the model really received it.

### Codex: decline has no message field — feedback steers

The app-server decision union carries no free-text slot, so a decline with feedback answers the rpc with `{"decision":"decline"}` and then delivers the reason as user input into the still-running turn via the normal `turn/steer` path (buffered/turn-started like any send). Same UX as claude's feedback-denial, realized per this protocol's capability.

### Wire additions (daemon↔UI, strictly additive)

- `PermissionRequest.plan: Option<String>` — present ⇒ plan-approval card.
- `AgentCommand::Permission.feedback: Option<String>` — deny reasons and plan-approval comments; absent/empty = the bare decision.

## Pass 10 (2026-07-10 — live probe 0.142.5 + vsix 26.623.101652): codex rewind, compact, question timeouts. ADOPTED.

### Codex: thread/rollback (live-verified)

`thread/rollback {threadId, numTurns}` → result `{thread:{…}}` (the updated thread object; same shape as thread/start's). Drops the LAST `numTurns` turns from the thread in place — the thread id survives, and a follow-up turn confirms the model no longer sees the rolled-back content. Works immediately after `thread/resume` (the rewind-respawn path). **An overcount does NOT error — it silently clamps** (numTurns:99 on a 2-turn thread empties it), so the count must be exact: an overcount would eat good turns. The extension's own uses: edit-last-message = rollback 1 on the live thread + re-send; fork-from-turn = `thread/fork` (thread/start-shaped params, `ephemeral` flag) then rollback `total - target - 1` on the fork.

Chimaera's rewind: codex Checkpoint events anchor turn-OPENING sends only (steers join a running turn; rollback can't cut mid-turn). The server truncates the journal at the anchor, counts the dropped `TurnStarted` events, and respawns with `thread/resume` + `thread/rollback` of that count. Known seam: turns run outside the journal (TUI-interleaved via the view toggle) are invisible to the count — the rollback is only as complete as the journal. `thread/resume` also answers `initialTurnsPage` (null in our probes — likely needs a paging param) and a settings echo (approvalPolicy, permissions, reasoningEffort, …).

### Codex: thread/compact/start (live-verified)

`thread/compact/start {threadId}` → `{}` ack. The compaction then runs AS ITS OWN TURN: `thread/status/changed active` → `turn/started` → `item/started`/`item/completed` of a `contextCompaction` item → `turn/completed`. **No `thread/compacted` notification fires on 0.142.5** (it exists in the extension's routing table, but the item is the real signal). The item pair maps to the shared journaled `ContextCompaction` started/completed lifecycle; the deprecated notification is a completion fallback and is deduped if a future CLI emits both.

### Codex: question auto-resolution (adopted)

`item/tool/requestUserInput`'s `autoResolutionMs` is honored driver-side: at the deadline the driver answers `{answers:{}}` (the official client's empty-skip), withdraws the card (QuestionResolved), and drops a visible notice. The normalized request also carries an absolute `expires_at_ms` so the QuestionCard can present the remaining time without moving authority into the browser or restarting the clock on replay. Claude needs no equivalent — its `askUserQuestionTimeout` runs CLI-side and unanswered prompts settle via the park deadline.

### Codex: misc notifications seen live (tolerated silently)

`thread/started` (first turn/start), `thread/goal/cleared` (after rollback; mapped since Pass 47), `mcpServer/startupStatus/updated`, `remoteControl/status/changed`. `userMessage` items carry `clientId` (null unless the client sent `clientUserMessageId`). `account/rateLimits/updated` params here were `{rateLimits:{limitId, primary:{usedPercent, windowDurationMins, resetsAt}, secondary:…}}` — still ignored (account/read is the source).

## Pass 11 (2026-07-11 — turn-boundary robustness): the "stuck running" fix

Two turn-boundary corrections. Both change only WHEN normalized turn events are emitted, never their wire SHAPE (`tests/wire_contract.rs` unchanged).

### Claude coalesces rapid queued sends — fewer results than sends (live)

> **Superseded for claude by Pass 13.** The lazy-open + per-result FIFO pop below was a best-effort *guess* at what the CLI's opaque coalescer did, and it could strand a middle message or fire a phantom turn. Pass 13 stops dumping queued sends mid-turn entirely (hold-until-flush), so the CLI never coalesces *our* sends and the guess is gone. The `was_active` guard and the interrupt watchdog below still stand. Kept here as the historical record of why.

**Confirmed live: three rapid mid-turn sends produced only TWO turns.** The CLI queues mid-turn stdin frames natively (Pass 4), but when several arrive in quick succession it COALESCES them — it runs fewer follow-up turns, and emits fewer `result` frames, than there were messages. The count is not fixed (it depends on timing); the invariant is "results ≤ queued sends".

Consequence for the old driver: it opened a synthetic `TurnStarted` for EACH queued message the instant the previous `result` landed (eager open). When the CLI coalesced N sends into M<N results, the surplus synthetic turns never got a result — `turn_active` stuck true and the UI stuck on "running"/"starting" forever.

**Fix — lazy queued-turn open + a `was_active` guard** (`claude.rs` `on_result`):

- A queued pop resolves `UserMessageUpdate{sent}` ONLY. It does NOT mint a `TurnStarted`. The turn boundary opens LAZILY through `ensure_turn` when that message's first real stream/assistant/tool frame arrives — and a real turn always streams content, so a genuine turn still opens exactly once.
- `on_result` captures `was_active = self.turn_active` BEFORE clearing it, and emits the turn-END event (`TurnCompleted` on success, `TurnAborted` on `is_error`) — plus the once-per-turn `get_context_usage` refresh — ONLY when `was_active`. A bare/coalesced result that opened no turn thus emits no phantom turn-end. The queued-drop (`is_error` → `dropped`) and the `sent` resolution happen regardless of `was_active` (the CLI dropped/ accepted its native queue either way).

Net: normal turns are byte-identical (content → `ensure_turn` fired → `was_active` true); coalesced/bare results resolve delivery without a phantom turn. Codex was already lazy here (turns open on `turn/started`), so only claude changed.

### Interrupt watchdog (both drivers) — stop ALWAYS recovers

Interrupt-when-idle is a no-op on both wires: claude's `interrupt` control acks nothing about the turn, and codex answers "no active turn to interrupt" (Pass 4). A turn wedged with no result / no `turn/completed` therefore had no escape — pressing stop did nothing.

**Fix — a grace deadline armed on `AgentCommand::Interrupt`**, counted down on the harness `tick` (`INTERRUPT_GRACE_TICKS` ≈ 1.5s of `COALESCE_INTERVAL_MS` ticks, in `driver.rs`). When it expires with a turn STILL open, the mapper synthesizes the abort the CLI never sent: `TurnAborted{reason:"interrupted", interrupted:true}` + the queue drops (claude `queued_sends`, codex `drain_queued_sends()`) + turn state cleared. Idle-guarded, so interrupting nothing stays a no-op.

Why a deadline and not the ack: a GENUINE interrupt lands its real end (claude's `is_error` result / codex's `turn/completed{interrupted}`) well within the grace, and that end DISARMS the watchdog through the per-turn reset (`on_result` / `reset_turn_state`) — so a live turn is never double-aborted. A fresh turn opening (`ensure_turn` / claude fresh-send / codex `turn/started`) also disarms it, so an idle-armed grace can't abort the next legitimate turn. claude gained a `tick` override; codex extended its existing `tick` (which also runs `expire_questions`). Symmetric.

Belt-and-suspenders for the rare race where a real end lands JUST after the watchdog fired: both turn-end paths now no-op when the turn is already closed. claude's `on_result` already gated on `was_active`; codex's `turn/completed` / `turn/failed` gained the same `was_active` guard — so a late real end never emits a second `TurnAborted`/`TurnCompleted`.

## Pass 12 (2026-07-11 — queued-message lifecycle): idle-flush + CancelQueued

> **Superseded for claude by Pass 13.** The idle-flush existed only to reconcile a *coalesced surplus*; hold-until-flush produces no surplus, so claude's idle-flush is deleted. claude's `CancelQueued` no longer sends `cancel_async_message` (a held message never reached the CLI — cancel is a local removal). The wire additions (`UserMessageState::Cancelled`, `AgentCommand::CancelQueued`) and codex's behavior are unchanged.

Two maintainer decisions on the queued (faded) user bubble. Both are strictly additive on the normalized wire (`UserMessageState::Cancelled` appended; `AgentCommand::CancelQueued` appended — `tests/wire_contract.rs` pins both), so pre-upgrade journals replay and old clients are unaffected.

### Idle-flush: a coalesced surplus resolves `sent`, never stuck "queued"

Because claude COALESCES rapid mid-turn sends (Pass 11 — fewer `result` frames than messages), a surplus queued uuid is never popped by a result and its bubble would stay faded "queued" forever (until teardown drops it). The maintainer kept the native coalescing (NOT client-side sequential delivery), so the fix is at resolution time: once the driver is IDLE with the queue still non-empty, the CLI has drained/coalesced it — the messages reached stdin the instant they were written — so resolve every remaining uuid `sent`.

- Mechanism: a tick-counted grace (`IDLE_FLUSH_GRACE_TICKS` ≈ 1.5s in `driver.rs`), armed in the harness `tick` when `!turn_active` and the queue is non-empty, reset while a turn is active or the queue empties. On expiry every remaining queued uuid → `UserMessageUpdate{sent}`. Guarded so a genuinely in-flight next turn preempts it (a real turn opening disarms it via `ensure_turn`/fresh-send on claude, `turn/started` on codex); a premature flush would only mark `sent` early, which is the message's correct terminal state anyway (an idle driver has no live turn left to abort it). The is_error/interrupt DROP path is unchanged — an aborted turn still drops its queue.
- Historical mechanism (superseded for Claude by Pass 13 and for Codex's queue policy by Pass 21): claude flushes `queued_sends` → `sent` (they were written to stdin already); codex RE-DRIVES a stranded `queued_sends` entry as a fresh turn (a codex buffer was never sent, so it is DELIVERED, not declared sent unseen) — the defensive rescue for the one seam where a turn ends under a pending `turn/start`.

### CancelQueued: pull back a still-queued message

`AgentCommand::CancelQueued{id}` (client frame `{type:"cancel_queued", id}`, deserialized straight to the driver — no server switch) + the resolution `UserMessageState::Cancelled`. A cancelled message NEVER happened: the UI drops the bubble from both the pending stack and the transcript, and replay agrees (the journaled `UserMessage{queued}` + `UserMessageUpdate{cancelled}` fold to nothing).

- **claude**: if `id` is still in `queued_sends`, remove it and send the CLI a `{"subtype":"cancel_async_message","message_uuid":id}` control request, then emit `Cancelled`. If it is no longer queued (already popped `sent`, or idle-flushed), emit a `Notice` ("too late to cancel") — it can't be un-said.
- **codex**: if `id` is still in the next-run `queued_sends` FIFO, remove it and emit `Cancelled`. If an explicit Steer RPC is already in flight, emit the "on its way" Notice; a resolved id gets the replay-stable tombstone described in Pass 14. Symmetric intent, per-protocol capability.

### `cancel_async_message` reliability — LIVE

The subtype is defined in the bundled SDK but the official extension never calls it, so its real un-queue effect was unverified. `tests/live.rs` (`claude_cancel_async_message_behavior`, chat-smoke) queues a distinctively- answered message mid-turn, sends the cancel for its uuid, and reports whether the message still ran.

> **Observed (chat-smoke, claude 2.1.206): it UN-QUEUES.** The probe queued "Reply with exactly: CANCELME" behind a running turn, sent `cancel_async_message` for its uuid, and drained to idle — result: ONE turn completed, the CANCELME reply NEVER ran (`results=1, queued_message_ran=false`). So the real CLI honors the control request and drops the named message from its native queue, contrary to the "SDK-defined but never called" mining note. This makes claude's `CancelQueued` a true cancel, not just a local relabel.
>
> Best-effort by design regardless: the driver marks the bubble `Cancelled` locally and journals the resolution whether or not the CLI honors the request, so the UI stays honest and deterministic. We do NOT rewrite the queue model on the strength of it — a future CLI that stops honoring the control degrades to a local-only relabel (the message would still run, but the journaled `Cancelled` keeps replay consistent), and the live probe would catch the regression.

## Pass 13 (2026-07-11 — claude queued sends: hold-until-flush). ADOPTED.

The maintainer hit it live: several messages queued behind a running turn came back with a MIDDLE one stranded "not delivered" while its neighbours delivered, plus a phantom turn "responding to an empty message." Root cause was structural, not a missed edge case. Passes 11–12 let the driver **dump every queued send to stdin immediately** and then *reverse-engineer* what the CLI's opaque coalescer did — pop one queued id `sent` per `result` (FIFO), with an idle-flush timer mopping up the surplus. That reconciliation is a guess with no ground truth:

- The first `result` after queuing is the END of the pre-existing turn, yet the FIFO pop marked a queued id `sent` off it — off by one.
- The CLI coalesces rapid sends into FEWER results than messages, so the id↔result mapping drifts; timing decided which id stranded.
- The DROP paths (`is_error`/interrupt/kill) drain the WHOLE queue, so a send that arrived after a mid-sequence abort could strand while its neighbours went through — exactly the "middle one not delivered."

**Fix — hold, don't dump.** A send that arrives while a turn is active is now HELD in `queued_sends` (`VecDeque<(uuid, stdin content)>`) and is **not written to the CLI**. When the running turn's `result` lands, `on_result` flushes the whole held batch: writes each message to stdin AND resolves each `UserMessageUpdate{sent}` in that one step. Determinism replaces the guess:

- Delivery is tied to OUR write, not to counting the CLI's results — so the result count is irrelevant and no id can strand. If the CLI later coalesces the flushed batch, every message is already `sent`; we don't care how many results come back.
- No mid-turn stdin write means the delivered bubble lands AFTER the turn's `TurnCompleted` (the store appends at the current end), never spliced into the still-streaming turn — and the CLI never receives our sends mid-turn, so it can't coalesce them into a bare result or a phantom empty turn.
- This is also more faithful to the official client, whose queued messages wait for the current turn to finish rather than steering into it. **[Wrong for claude 2.1.283 — see Pass 38: the CLI reads a queued message at the agent's next step. Hold-until-flush survives only as the fallback for a CLI without `msg_lifecycle_v1`.]**

Deleted with the guess: the per-result FIFO pop, the **idle-flush** (+ `idle_flush_grace`, `IDLE_FLUSH_GRACE_TICKS` usage in claude — the const stays for codex), and the `cancel_async_message` round-trip in `CancelQueued`. `CancelQueued` on a held message is now a pure local removal (`Cancelled`, no CLI frame — nothing reached the CLI to un-queue); once flushed+`sent` the bubble loses its ✕, and a late cancel finds nothing held → `Notice`. The abort paths (`is_error`/interrupt watchdog/`drain_pending`) still drop the held queue `dropped` — now HONESTLY, since a held message was never sent. **[Superseded by Pass 14: only `drain_pending`/an unshipped flush still drop — a live abort now flushes the queue, and the late-cancel Notice became a tombstone `Cancelled`.]** The `was_active` guard and the interrupt watchdog (Pass 11) are unchanged. The wire SHAPE is untouched (`tests/wire_contract.rs` green); only the TIMING of the same normalized events changed.

**[Superseded by Pass 21: Codex's native UX separates queue-for-next-run from explicit Steer; this paragraph had mistaken the RPC primitive for the whole client policy.]** Codex is deliberately NOT changed. Its native model is `turn/steer` — inject into the RUNNING turn — with a per-message RPC answer, so it already maps each send deterministically and never coalesces/strands. Holding would DIVERGE from codex-native (the maintainer's "keep native" applies per agent: claude queues-then-runs, codex steers). A steered codex bubble genuinely joins the running turn, so its `sent` mid-turn is honest. The two drivers stay symmetric in *intent* (a queued send is never lost and never splices a claude turn), asymmetric in *mechanism* because the two agents' protocols differ.

Tests: hermetic `queued_sends_flush_together_on_turn_end`, `several_held_sends_all_resolve_sent_and_none_strand` (the multi-message case), `queued_send_flushes_with_no_client_attached` (the flush is daemon-side, off the CLI's result — a hidden/closed tab can't stall it), `cancel_queued_removes_a_held_send`, `a_flush_whose_write_never_ships_is_dropped_on_teardown`, and the updated `bare_result_*` guard; live `driver_rapid_queued_sends_settle_idle` now also asserts every held id resolves `sent`. `just chat-smoke` re-run for the driver change.

**Flush all-at-once (maintainer's choice), and its accepted edges.** When the turn ends the WHOLE held batch flushes in one step (all written, all `sent`), rather than one-per-turn. The maintainer chose batched over one-at-a-time (2026-07-11), accepting two edges:

- *Grouped ordering.* Several queued bubbles render together, then their responses — `[q2, q3, resp2, resp3]`, not interleaved `[q2, resp2, q3, resp3]`. A consequence of resolving the batch on the single turn-end result. Not a splice (all `sent` land after that turn's `TurnCompleted`, before any next-turn frame).
- *Stop-during-batch.* Only the first flushed message opens a turn; the rest sit in the CLI's native queue. Marking them `sent` on OUR write is honest (delivered to the CLI), but if the user interrupts the first, the CLI drops the siblings and they stay `sent` with no reply. One-at-a-time would instead keep them held and drop them "not delivered". Accepted for batched mode.

**Write-confirmation (`flushing`).** `on_result` empties `queued_sends` into the flush step (writes + `sent`) BEFORE `deliver` performs the write. A `WriteFailed` (child wedged/died right after its result) would drop the `sent` events with the queue already empty — stranding the ids "queued" forever (`drain_pending` had nothing to drop). Fix: the flushed uuids are staged in `flushing`, cleared on the next frame (reaching `on_frame` again means `deliver` returned Ok), and dropped by `drain_pending`. A drop for an already-`sent` id is a reducer no-op.

**Known narrow edge (not fixed).** Cancelling a HELD message that is another held message's checkpoint `preceding`, then forking at that successor, resolves the fork anchor to the cancelled (never-written) uuid — the held-cancel makes its absence from the native transcript deterministic. Needs ≥2 held sends with no intervening assistant/user frame, a cancel of the earlier, then a fork at the later. Low severity; the preceding-chain is not repaired on cancel.

## Pass 14 (2026-07-11 — stop preserves the queue; ✕ dismisses). ADOPTED.

Live testing of Pass 13 surfaced the wrong default: pressing **Stop** with messages queued dropped the whole held queue "not delivered" — a wall of un-dismissible red bubbles, and the user's typed messages silently un-sent. Maintainer decision: **a stop (or a failed turn) ends only the CURRENT turn — the queued messages still deliver, in full.** Dropping-on-abort was inherited from the pre-Pass-13 world, where the CLI owned the queue and genuinely discarded it on interrupt; with the driver holding the messages it is an unforced choice, and the wrong one. `dropped` now means *genuinely undeliverable* — the agent process died (teardown) or the flush's write never shipped — and nothing else.

**claude.** `on_result` flushes the held queue at EVERY turn end: the is_error branch no longer drops — it emits `TurnAborted` (when a turn was open), then falls through to the same flush as a completion, so the delivered bubbles land after the abort marker. The interrupt watchdog does the same on firing (best-effort write against a possibly wedged child — a failed/timed-out write tears the driver down and the `flushing` stage drops the batch honestly). `drain_pending` (process death) is the only remaining `dropped` producer.

**codex. [Superseded by Pass 21 for the FIFO mechanics; the stop-preserves-queue decision remains.]** The live-abort paths (`turn/completed{interrupted}`, `turn/failed`) no longer call the drop-drain: the first buffered send re-drives as a fresh turn (the rest steer into it on its `turn/started`), and in-flight steer RPCs stay tracked — codex is alive on these paths, so a steer that landed before the abort resolves `sent` off its ack, and one that missed re-drives off its error answer (the pre-existing `on_response` steer-error arms; the Pass 12 "never resurrect after a stop" special-case is deliberately REVERTED — the resurrection is now the point). Called after `reset_turn_state`, which would otherwise clobber the re-drive's `turn_pending` window. The interrupt watchdog and teardown still drop: the watchdog firing means codex stopped answering, so a re-driven `turn/start` would just strand "queued" against a wedged process.

**CancelQueued is now the universal pull-back/dismiss.** For a still-held (claude) / still-buffered (codex) send it removes it and emits `Cancelled`. For an id that already resolved it emits the same `Cancelled` as a TOMBSTONE: the reducer removes a `dropped` bubble (the ✕ on a "not delivered" bubble is this dismiss — replay-stable, since the tombstone is journaled) and no-ops for an already-`sent` id (seq order guarantees `sent` folds first — the delivered message can't be un-said). One codex exception: an id whose steer RPC is IN FLIGHT is mid-delivery (its resolution is still coming), so a tombstone would vanish a bubble the agent may consume — that one gets a Notice ("on its way"). The UI shows ✕ on every pending bubble, queued or dropped.

Tests: claude `interrupt_marks_abort_user_initiated_and_preserves_queue`, `interrupt_watchdog_aborts_a_hung_turn_after_the_grace` (flush, not drop), `bare_result_*` (error flush), `cancel_queued_after_delivery_is_a_reducer_noop_tombstone`; codex `user_interrupt_preserves_queued_steer_via_redrive`, `cancel_queued_mid_steer_is_a_notice`, `cancel_queued_after_resolution_is_a_tombstone`; e2e `interrupt_classifies_user_stop_and_queue_still_delivers`, `cancel_queued_after_delivery_is_a_reducer_noop_tombstone`; reducer vitest covers abort→flush ordering and the tombstone dismiss/no-op pair. Wire SHAPE untouched. `just chat-smoke` re-run for the driver change.

## Pass 15 (2026-07-16 — live probe 2.1.207: Workflow runs). ADOPTED.

A minimal ultracode-keyword Workflow (2 trivial agents, haiku, ~6¢) in `-p stream-json`, to see what the official rich workflow card is built from. Everything below is already on the 2.1.207 wire — no newer CLI needed (changelog through 2.1.211 adds no workflow frames; 2.1.211 does add `--forward-subagent-text`, opt-in subagent text/thinking in stream-json).

- **A Workflow run is a background lane end to end.** The `Workflow` tool_use (input `{script}`, the `meta` literal inline) returns immediately — tool_result is launch text ("Workflow launched in background. Task ID: … Transcript dir: … Script file: …"). Frames: `background_tasks_changed {tasks:[{task_id, task_type:"local_workflow", description}]}` → `task_started {task_id, tool_use_id, description, task_type: "local_workflow", workflow_name, prompt:<the script>}` → repeated `task_progress` → the Pass-known settle triple (`background_tasks_changed []` → `task_updated {status:"completed", end_time}` → `task_notification {status, output_file, summary, usage{total_tokens, tool_uses, duration_ms}}`).
- **`task_started` carries `workflow_name`** (the script's `meta.name`) — the official card's title. We don't read it.
- **`task_progress` carries `workflow_progress`** — the per-agent state the official card's "N agents" count and dot row render: an array of `{type:"workflow_agent", index, label, agentId, model, state ("start"|"done"), startedAt, queuedAt, attempt, promptPreview, lastProgressAt}` plus, once done, `{tokens, toolCalls, durationMs, resultPreview}`. Some `task_progress` ticks omit the array (aggregate `usage` only). **Today the driver drops ALL of it**: `task_progress` only lands on `task_rows` (subagent tool cards), and background lanes never get a row — the tray shows a static description + elapsed while the per-agent progress falls on the floor. `task_progress` carries `tool_use_id`, so a rich card could bind straight to the Workflow tool card.
- Also seen, unmapped: `post_turn_summary {summarizes_uuid, status_category (e.g. "review_ready"), status_detail, needs_action}` after each turn — dashboard/status material — since ADOPTED as `SessionStatus` (Pass 17).
- ADOPTION (same day, verified live against 2.1.211 in the isolated preview — three workflow runs, journal inspected): the driver folds `workflow_name` + `workflow_progress` into the `background_tasks` level-set (per-task agents capped at `WF_AGENTS_CAP`, newest kept; `agents_total`/`agents_done` counted over the whole wire list; re-emit on STATE TRANSITIONS only — the stored fields exclude per-tick churn) and lands "N/M agents done" ticks + a final `workflow "name" {status} · done/total agents · elapsed` line on the launching Workflow card via `tool_use_id`. New live facts from the adoption runs: agent `state` also takes `progress` (mid-run) and `error`; an agent() with no label gets a CLI-derived `{meta.name}:{index}` label; a workflow whose EVERY agent errors still closes `task_notification {status:"completed"}` (the card's honest 0/N is the tell); inner workflow agents' permission requests ride the ordinary `can_use_tool` control path mid-lane. `just chat-smoke` 16/16 on 2.1.211 + codex 0.144.2; TESTED_CLAUDE_VERSION bumped 2.1.207 → 2.1.211.
- HARDENED (same day, xhigh review pass): per-task agent cap 24 (= the client's dot-row budget) + a set-wide `WF_AGENTS_SET_BUDGET` (96) that sheds the oldest tasks' dot rows — the level-set event carries the whole set and the journal REPLACES an over-256 KiB entry with an Error, which would wipe the tray for every client; the budget keeps the worst case far under it. An explicit `workflow_progress: []` never wipes folded state (the wire omits the key on aggregate ticks; treat empty as absent). A trailing progress frame racing the settle removal patches the PARKED task's counts in place (silent — the imminent close prints them). Teardown (`drain_pending`) lands `workflow "name" interrupted · N/M agents` on card-bound runs. Whole-frame index dedupe via seen-set (totals stay honest past the cap). Whitespace-only `workflow_name` counts as absent. Driver-built elapsed gained the hours rung ("1h 20m 00s"), matching the client's `shared/time.ts` ladder.
- Codex counterpart (0.144.2 binary mine + docs, no live probe yet): collab tools `SpawnAgent`/`SendInput`/`ResumeAgent`/`CloseAgent`, thread-item `collabAgentToolCall`, activity variants `subAgentThreadSpawn`/ `subAgentActivity`/`subAgentCompact`, `SubagentStart`/`SubagentStop` hook events; app-server delegation config (disabled / explicit-request-only / proactive). Entirely unmapped in our codex driver — needs its own live probe before adoption.

## Pass 16 (2026-07-16 — live probe codex 0.144.2): multi-agent / collab. ADOPTED.

Codex ships multi-agent ("collab") support; 0.144.2 uses it out of the box when asked (raw app-server probes, three runs; no config needed). The model's tools are SpawnAgent/SendInput/ResumeAgent/CloseAgent (binary-mined names) — but the WIRE surfaces them as items on the parent thread plus whole extra threads, as follows.

### The connection multiplexes every thread — the one load-bearing fact

A spawned subagent is a REAL THREAD (its own thread id, rollout file, turns), and its ENTIRE transcript — `turn/started`, `item/*` (reasoning, agentMessage + deltas, commands…), `thread/tokenUsage/updated`, `thread/status/changed`, `mcpServer/startupStatus/updated`, `turn/completed` — streams interleaved on the SAME app-server connection, distinguished only by `params.threadId` (every `item/*` notification carries `threadId` + `turnId`). Observed order at spawn: the parent's `subAgentActivity` marker, THEN the subagent's `turn/started`; at answer: the subagent's final `agentMessage` + `turn/completed` land BEFORE the parent's `wait` item completes. A driver that doesn't scope by threadId renders the subagent's answer as the parent's prose and closes the parent turn on the subagent's `turn/completed`. The driver now gates every notification on `params.threadId` (absent or matching = the parent's; anything else feeds the subagent lane). `serverRequest/resolved` is exempt — JSON-RPC ids are connection-scoped, and a subagent-thread ask must still withdraw its card. Server→client REQUESTS (approvals, requestUserInput) also carry the subagent's threadId but answer by rpc id, so the existing card path already routes them correctly regardless of thread.

### Parent-thread items

- `subAgentActivity` — the spawn/input/close markers. Arrives as `item/completed` ONLY (no started). Shape: `{type, id (the collab CALL id, "call_…"), kind, agentThreadId, agentPath}`. `agentPath` is a namespace path whose last segment is the model's own name for the agent ("/root/agent_a"). Kinds seen live: `started` (spawn), `interacted` (send_input — the follow-up then runs as a NEW TURN on the agent's thread), `interrupted` (close/shutdown). Binary mining also names compaction and a catch-all variant (subAgentThreadSpawn/subAgentActivity/ subAgentCompact/subAgentOther) — unseen kinds are folded onto the row verbatim rather than dropped.
- `collabAgentToolCall` — a collab tool call as an item. Live, only `tool:"wait"` surfaces this way (started + completed pair); spawn/input/ close produce only the activity markers above. Shape: `{type, id ("call_…"), tool, status (inProgress|completed), senderThreadId (= the parent), receiverThreadIds[], prompt, model, reasoningEffort, agentsStates{}}` — the last four were null/empty in every probe (likely populated for targeted waits/spawns; shapes unprobed).

### Delegation config

The thread/settings surface calls it `multiAgentMode`; `thread/start`'s result echoes the default: `explicitRequestOnly`. Full enum, pinned by the server's own -32600 error text: `none | custom | explicitRequestOnly | proactive` (camelCase on the wire — "disabled"/"explicit-request-only" are rejected). `thread/settings/update {threadId, multiAgentMode}` accepts it live (0.144.2); it also rides `turn/start` per-turn (pass-2 mining). Not exposed in chimaera yet — the default already delegates when asked.

### Chimaera's mapping (claude-symmetric)

The subagent surface is claude's exactly: an `Agent: {name}` tool row (`ToolKind::Agent`, row id `agent:{agentThreadId}`, name = last agentPath segment) that the AgentsTray derives from. `started` opens the row; foreign-thread frames fold into its progress line ("{last} · N tools · M tokens" — claude's task_progress format; tokens from the agent thread's `tokenUsage`, throttled to ≥256-token moves; tools counted from its completed tool-ish items, label changes emitted on item/started); the agent thread's `turn/completed` closes the row ("answered" — it sits idle awaiting follow-ups; a deliberate stop closes quietly, like claude's stopped verdicts); `interrupted` closes it ("closed"). **A follow-up/resume to a CLOSED agent opens a NEW row** (`agent:{thread}#N`): the chat UI's tool-status guard is monotonic by design (a finished row never walks back to running — it exists to drop straggling subagent updates), so fresh work gets a fresh card instead of an update the client would rightly drop. Unseen `subAgentActivity` kinds open-or-note the row (an unmined spawn variant must not leave a subagent invisible). A subagent's `fileChange` items also record `item_locations`, so its approval card still names the touched files; its `error` notifications fold into the progress line. Subagent transcripts are hidden from the parent's (claude hides parent_tool_use_id frames the same way). The registry is process-scoped, not parent-turn-scoped: a delegated thread can keep working after the parent answers, and parent completion/abort is not a child close signal. Its own `turn/completed|failed` closes the row; driver teardown (`drain_pending`), where every subagent dies with the process, fails any still-open rows. Over the 32-row cap, closed rows are evicted first; when every slot is live the newest agents are NOT tracked (a synthetic close would lie) and a once-per-turn Notice says so. `wait` renders as an ordinary tool row ("waiting for subagents"), upserted-on-completed so an instant call without item/started still lands. Nested delegation (a subagent spawning its own) shows as that agent's "delegating" progress — no nested rows. No stop affordance: the collab tools are the MODEL's, and no client→server RPC to stop a single subagent is known (`turn/interrupt` on the subagent's thread/turn is unprobed) — the tray's stop stays claude-only. SubagentStart/SubagentStop HOOK events (binary-mined) are codex's hook system, not this wire — not consumed.

## Pass 17 (2026-07-16 — post_turn_summary → SessionStatus). ADOPTED.

`system/post_turn_summary {summarizes_uuid, status_category, status_detail, needs_action}` — the CLI's own post-turn one-liner about where the session stands. Mapped to the additive `SessionStatus {category, detail, needs_action}` event, folded LATEST-WINS into `ChatInfo` (`status_detail`/`status_category`/`status_needs_action`; the flag clears on `TurnStarted`, the line stays as context) and onto the session rows — the rail's second line, and `needs_action` lands the `idle_prompt` attention state on top of TurnCompleted's `finished` (the frame follows the `result`). `summarizes_uuid` is dropped (nothing keys transcript blocks by uuid).

Wire facts (live 2026-07-16):

- **`needs_action` is a STRING, not a bool** — captured frames carry `"needs_action": ""` (empty = nothing needed). The driver maps truthiness (non-empty string, or a literal bool `true` if the CLI ever switches); non-empty value semantics beyond truthiness are unprobed.
- **Emission is CONDITIONAL and version-unstable.** On 2.1.207 it fired after workflow-lifecycle turns (launch: "workflow 'probe' launched, 2 agents spawning"; completion: "workflow completed: …", both `status_category: "review_ready"`). On 2.1.211 it was NOT emitted for ANY probed turn — bare echo, Write-tool, background-Bash, or a full Workflow launch+completion (driven live through the daemon). On 2.1.259 it fired again for a plain one-word echo turn (`status_category: "review_ready"`, `status_detail: "starting task execution"`, `needs_action: ""`). Treat the frame as opportunistic: the mapping is additive and dormant when absent; nothing may depend on it arriving.
- The vsix routes the subtype but never consumes it — no client-side capability gates it, so its 2.1.211 silence looks like a server/CLI-side gate, not a missing initialize flag.

Tests: hermetic `post_turn_summary_folds_latest_wins_session_status` (fake-claude emits the summary after each successful result — empty then non-empty `needs_action`, distinct details for the latest-wins assert; the TurnStarted clear is asserted too). The live echo test listens 5s post-result and pins the shape IF a frame shows up — its absence is the expected outcome on 2.1.211 and is printed, not failed. Full `just chat-smoke` re-run against 2.1.211 (16/16) and the pin bumped 2.1.207 → 2.1.211.

## Pass 18 (2026-07-16 — live probe 0.144.2): codex MCP tool-call approvals are ELICITATIONS. ADOPTED.

Reachable only once chimaera started injecting `-c mcp_servers.chimaera.url` into codex chat spawns (before that, no MCP server ever existed for codex, so this path was dead). With approvals on (`on-request`), a codex MCP tool call does NOT raise `item/permissions/requestApproval` — it raises a server→client request **`mcpServer/elicitation/request`**:

```json
{"threadId","turnId","serverName":"chimaera","mode":"form",
 "_meta":{"codex_approval_kind":"mcp_tool_call","persist":["session","always"],
          "tool_description":"…","tool_params":{},"tool_params_display":[]},
 "message":"Allow the chimaera MCP server to run tool \"list_terminals\"?",
 "requestedSchema":{"type":"object","properties":{}}}
```

The response is the MCP elicitation shape with a REQUIRED `action` — **`{"action":"accept","content":{}}` runs the tool; `{"action":"decline"}` rejects it** (both live-verified). An approval-style `{"decision":"accept"}` fails server-side deserialization (`failed to deserialize McpServerElicitationRequestResponse: missing field 'action'` on codex stderr) and codex silently resolves the call as "user rejected MCP tool call" — the Allow button lies. `_meta.persist` advertises session/always variants; `{"action":"accept","content":{"persist":"session"}}` deserializes and runs, but whether it actually persists is unverified, so the driver offers only the once/decline pair (`codex.rs::on_server_request`, mined-frame test `mcp_elicitation_approval_answers_with_action_shape`). The binary also names `item/permissions/requestApproval` (`PermissionsRequestApprovalResponse {scope, strictAutoReview, …}`) — never observed live for MCP calls; left unmapped (falls to the generic approval arm). `just chat-smoke` re-run for the driver change: 16/16 (253s), plus the targeted live regression (allow → `list_terminals` runs) against a spawned codex chat.

## Pass 19 (2026-07-16 — live probes 0.144.2): the app-server elicits EVERY MCP tool call; nothing config-side gates it. ADOPTED (driver pre-approval).

Probed while making codex eligible as the workspace Mastermind (the ask/auto harness gating needed a codex-side pre-allow). Every result below is a live app-server probe against a real turn calling a chimaera tool:

- **`mcp_servers.<s>.default_tools_approval_mode`** (mined enum `auto | prompt | writes | approve`; upstream PR #17843's precedence is per-tool → server default → `auto`) and **`mcp_servers.<s>.tools.<t>.approval_mode`** both PARSE (bogus values name the enum) but are **ignored by the app-server**: with server-wide `auto`, the elicitation still fired. They appear to govern the TUI only.
- **`approval_policy = {granular = {sandbox_approval=bool, rules=bool, skill_approval=bool, request_permissions=bool, mcp_elicitations=bool}}`** (the `granular` AskForApproval variant; all five fields required) loads and runs — and `mcp_elicitations=false` still did not suppress the elicitation. Neither did a thread-level `thread/start {approvalPolicy:"never"}`.
- Conclusion: on the app-server surface, an MCP tool call ALWAYS raises `mcpServer/elicitation/request` toward the client. The native quieting is the `_meta.persist` mechanism (`["session","always"]`), whose accept payload is still unmined here.
- **`InitializeCapabilities`** is `{experimentalApi, requestAttestation, mcpServerOpenaiFormElicitation, optOutNotificationMethods}` (mined; the form-elicitation capability is untested — the simple accept/decline shape is what we speak).
- The elicitation params carry NO structured tool name — only `serverName` and the pinned `message` shape `Allow the <server> MCP server to run tool "<tool>"?` (plus `_meta.tool_description/tool_params`). The tool is the last double-quoted span.
- **`developer_instructions`** (a root config string, `-c` injectable) DOES reach app-server turns — a probe instructed via it echoed the expected ack token in its answer. This carries the Mastermind role prompt.

Adopted design: `SpawnSpec.mcp_auto_approve {server, tools: Option<Vec>}` — the embedder's standing consent (the Mastermind's user-picked ask/auto mode). The codex driver answers matching tool-call elicitations (`codex_approval_kind == "mcp_tool_call"`, same server, tool parsed from the message) with the verified `{"action":"accept","content":{}}` and surfaces everything else (other servers, genuine form elicitations, unparsable messages). Mined-frame test `mcp_elicitation_pre_approval_gates_by_tool_list`; live: ask-mode reads ran silent, `spawn_terminal` surfaced the native card in the dock and ran on Allow, auto mode ran both unprompted. `just chat-smoke` re-run after the driver change: 16/16.

## Pass 19 addendum (2026-07-17, review hardening — live-verified)

- **`mcp_servers.<s>.bearer_token_env_var` IS honored by the app-server** (unlike the approval-mode keys): configured via `-c` with a secret-free `url`, codex read the env var and sent `Authorization: Bearer <key>` — the daemon's `/mcp/{id}` accepted it and `list_terminals` returned real content. This is now how every codex chat spawn carries the per-session key (argv is world-readable in /proc on shared login nodes; the env is owner-only). Claude keeps key-in-URL inside its 0600 `--mcp-config`.
- The pre-approval tool-name parse is now anchored to the EXACT pinned message shape (`Allow the {server} MCP server to run tool "{name}"?`, name `[A-Za-z0-9_-]+`): the earlier last-quoted-span parse was injectable (a requested name `x" run tool "read_session` would have matched the allow list). Parse failure under a matching consent tracing-warns — pinned-shape drift is diagnosable, not a silent ask-mode degrade.
- The elicitation arm's `input_preview.params` is now capped via the shared `model::cap_preview` (promoted from claude.rs — driver symmetry): any configured MCP server reaches that arm, and an uncapped `tool_params` would ride the journal/ring whole.

## Pass 20 (2026-07-17 — codex 0.144.2 generated bindings + parity adoption). ADOPTED.

Generated TypeScript bindings from the pinned binary (`codex app-server generate-ts --experimental`) and a direct app-server capability probe close three deferred seams. The schema is upstream's own source for the unstable auto-review payload; the ordinary driver gate remains `just chat-smoke`.

### Create-time model is thread configuration

Both `thread/start` and `thread/resume` accept an optional `model`. Chimaera's server now carries the launch recipe's selected Codex model through `SpawnSpec.initial_model` into that open request. The driver reads the effective model from the open response (with the requested value as an older-binary fallback), so the first `Init` and Plan settings agree with what the user chose. Claude remains argv-configured; this field is deliberately Codex-only.

### Auto review and complete mode resets

`ApprovalsReviewer` is `user | auto_review | guardian_subagent` in 0.144.2. The user-facing Auto review mode sends `permissions:":workspace"`, `approvalPolicy:"on-request"`, `approvalsReviewer:"auto_review"`, and a null collaboration mode. Every other mode explicitly restores reviewer `user` and sets or clears collaboration mode as appropriate; Full access also restores its exact `never` policy. These redundant-looking fields are required state resets — `thread/settings/update` is a patch endpoint.

`item/autoApprovalReview/started|completed` carries a stable `reviewId`, an action union (command, execve, applyPatch, networkAccess, mcpToolCall, requestPermissions), and an upstream-marked **UNSTABLE** review object (`inProgress|approved|denied|timedOut|aborted`, optional risk/rationale). Chimaera maps it onto a bounded, upserted tool row. Denied is a completed safety verdict, not a failed tool; timeout/abort are failed. `guardianWarning {threadId,message}` becomes a visible Notice, except for the routine approval duplicates documented in Pass 25. Unknown future action variants degrade to a generic bounded row without changing Chimaera's stable wire.

### Question deadline presentation remains driver-authoritative

Codex's relative `autoResolutionMs` is converted once, on receipt, into both the driver's monotonic deadline and optional normalized `QuestionRequest.expires_at_ms` (absolute Unix milliseconds). The UI countdown is presentation only. The driver still sends the empty-answer skip, resolves the journaled ask, and emits the timeout notice. This preserves exact behavior through tab remount, WebSocket reconnect, daemon replay, and older journals that have no field.

## Pass 21 (2026-07-17 — Codex native queue vs explicit Steer). ADOPTED; default SUPERSEDED by Pass 38.

> Pass 38: the Codex TUI and desktop app STEER a mid-turn message by default (queueing for the next turn is the alternate action), and 0.157.1 does have an experimental app-server queue (`thread/queue/*`). Chimaera now steers on Enter and keeps this pass's FIFO for `SendAfterTurn`.

The official Codex manual names two distinct host actions while a run is active: **Queue** saves a follow-up for the next run; **Steer** adds it to the current run. Queued rows in the desktop app expose per-item actions, including Steer and delete. The app-server primitive is only the latter: `turn/steer {threadId, clientUserMessageId, input, expectedTurnId}` appends input to an in-flight turn. There is no app-server queue RPC — the client owns that policy and later uses `turn/start` for the queued follow-up.

Chimaera previously called `turn/steer` for every mid-turn Codex send. Its `queued:true` bubble therefore existed only until the RPC ack (usually milliseconds) and then jumped into the transcript, making queue and Steer the same action. The corrected mapping is:

- ordinary mid-turn `Send` → echo `queued:true`, hold in the driver's FIFO;
- any real turn end (completed, interrupted, or failed) → promote exactly the oldest FIFO entry into a fresh `turn/start`, resolving it `sent`; later items remain queued for later turns;
- additive `AgentCommand::SteerQueued{id}` → remove only that entry and issue `turn/steer`; a click during the `turn/start`→`turn/started` window records the intent until `expectedTurnId` is known;
- a turn end with one or more Steer RPCs still unresolved gates ordinary FIFO promotion. Accepted steers release the FIFO after the last acknowledgement; failed steers re-drive first in click order, so no late response can race a second concurrent `turn/start` or reorder the promoted messages;
- `CancelQueued{id}` still removes a held entry; process death/watchdog still resolves genuinely undeliverable held entries `dropped`; Stop never discards the FIFO.

A queued follow-up becomes a Codex rewind boundary only if it opens its own turn. The driver emits its `Checkpoint` at promotion, never at initial queue time (an entry explicitly steered later is not a whole-turn boundary). That makes the checkpoint non-adjacent to the original queued echo. Rewind truncation therefore keeps the completed previous turn, replaces the early echo at the same seq with a `Cancelled` tombstone, and cuts at the late checkpoint; replay has neither a phantom pending bubble nor a seq gap.

Hermetic coverage: `mid_turn_send_queues_until_explicit_steer`, `steer_clicked_during_start_window_waits_for_turn_id`, `queued_followups_open_one_fresh_turn_at_a_time`, `turn_end_waits_for_inflight_steer_before_fifo_promotion`, `settled_steer_releases_waiting_fifo_after_turn_end`, `failed_concurrent_steers_redrive_in_click_order`, the existing steer retry / stop / cancel cases, the additive wire-contract test for `{type:"steer_queued",id}`, and server `truncate_journal_neutralizes_early_queued_echo_at_late_checkpoint`. Live verification against Codex 0.144.2 exercised queued-row persistence, one-at-a-time FIFO promotion, and explicit Steer in the isolated web UI with no browser warnings; the `just chat-smoke` recipe passed 17/17 afterward.

## Pass 22 (2026-07-17 — live probe 2.1.212: the `Task*` task list). ADOPTED.

### Claude: `TodoWrite` was replaced by an INCREMENTAL task-list family

The todo list the plan panel renders now arrives as `TaskCreate` / `TaskUpdate` / `TaskList` / `TaskGet` (`TodoWrite` still ships on older CLIs and is unchanged). The shift that matters is **level-set → incremental**: `TodoWrite` carried the whole list on every call, so the driver was a pure translator; the new family creates one task and patches one by id, so the driver holds the list (`claude.rs::TaskTracker`) and re-emits it whole as `AgentEvent::Plan`. The wire event stays a full snapshot on purpose — the client reducer stays a replace and replay still converges on the last event.

**Task ids exist only in the RESULT text**, never in the tool input (probed, verbatim wording):

| Call | Input | Result |
|---|---|---|
| `TaskCreate` | `{subject, description, activeForm?}` | `Task #1 created successfully: Alpha step` |
| `TaskUpdate` | `{taskId, status?, subject?, description?, activeForm?, owner?, addBlocks?, addBlockedBy?}` | `Updated task #1 status` (field name varies; `deleted` for a delete) |
| `TaskList` | `{}` | `#1 [in_progress] Alpha step`<br>`#2 [pending] Beta step (scout)`<br>`#3 [pending] Gamma step [blocked by #1, #2]` |

So a create is held pending until its result lands, and an update applies on its result too — a failed call must not mutate our view. Ids are assigned in creation order starting at `1`, which is the fallback when the create result is unparseable.

- **`TaskList`'s result is the only full-state level-set on the wire**, and the only way a RESUMED session recovers a list it never saw created: no frame carries task state at startup (verified — `system/init` has none). Parsed as an authoritative resync for ids/status/blockers; subject/description/owner keep the values tracked from tool INPUTS, which are exact, since a row's subject may itself end in a parenthetical.
- **The harness reports only OPEN blockers** — a completed blocker silently drops out of `[blocked by …]`, and deleted tasks vanish from the listing. So accumulated `addBlockedBy` is filtered against still-open tasks at snapshot time; without that a finished dependency pins a stale "blocked by #1" on a task that is ready to run.
- **`TaskStop` / `TaskOutput` are NOT this family.** They are background-lane tools keyed by `task_id` (not `taskId`) and still render as ordinary rows — suppressing them would blank rows the background tray depends on.

## Pass 23 (2026-07-18 — live probe 2.1.212): a FOREGROUND Bash also emits `task_started`. ADOPTED.

**The bug this closes**: a slow foreground command (a `micromamba run … python …` the user was watching run) sat in the chat background tray labelled "background task running" for its whole runtime. It was never background work.

**The wire fact.** A long-running FOREGROUND `Bash` emits a `task_started` that is *identical in shape* to a backgrounded one — same `subtype`, same `task_type: "local_bash"`, same `{task_id, tool_use_id, description, session_id, uuid}` key set. Probed side by side (`-p stream-json`, one `run_in_background: true` sleep vs one foreground compute-bound `awk` loop):

| | foreground `awk` loop | backgrounded `sleep 20` |
|---|---|---|
| `background_tasks_changed` with the task | **never** | yes, immediately BEFORE `task_started` |
| `task_started {task_type:"local_bash", tool_use_id, description}` | yes | yes (byte-identical shape) |
| tool_result | the command's real output, inline | "running in the background", immediately |
| settle | `task_notification` | `background_tasks_changed []` → `task_updated` → `task_notification` |

So **`task_type` does NOT discriminate foreground from background, and nothing else on `task_started` does either.** The only signal is membership in a `background_tasks_changed` set: a genuinely backgrounded task is always announced in one, a foreground command never appears in one. `task_started` fires for foreground bash only once it runs long enough to be worth tracking (a fast `echo` produces none), which is exactly why this read as "long commands become background tasks".

**Adoption.** `background_tasks_changed` is now the SOLE authority for set membership; `on_background_started` was reduced to **enrichment only** — it folds `workflow_name`/`tool_use_id` (which only `task_started` carries) onto an already-adopted entry and IGNORES an unknown id. Nothing is lost, because both real background lanes are announced before their `task_started`: verified at 2.1.212 for `local_bash` (backgrounded) and for `local_workflow` (a Workflow run: `background_tasks_changed {local_workflow}` → `task_started {workflow_name}` → `task_progress`× → the settle triple). If a future CLI ever flipped that order the set change still adopts the task, just without those two fields — a degraded row, never a phantom one.

This supersedes the Pass 15 phrasing "the background lane (non-`local_agent` task_started + …) feeds the level-set": non-`local_agent` `task_started` still ROUTES away from the subagent Agent-row lane (a `local_bash` must never synthesize an "Agent:" row), it just no longer adopts.

**Ctrl-B still reaches the tray — live-verified 2.1.212.** The obvious worry about set-change-only adoption is the ⤓ "continue in the background" path, since that task's `task_started` already went by (as a foreground one) before the user backgrounds it. Probed end to end through the daemon: sending the `background_tasks` control for a running foreground Bash's `tool_use_id` produces a `background_tasks_changed` carrying the task, so it lands in the set exactly like a natively-backgrounded one, then settles through the normal triple. Sequence observed: `{"subtype":"background_tasks", tool_use_id}` → `background_tasks_changed {tasks:[{local_bash, …}]}` → "tool moved to the background" notice → (later) `background_tasks_changed []` → the verdict. So **every** transition INTO background work is announced by a set change — which is what makes the set change safe to treat as the sole authority.

**Live gate.** Full `just chat-smoke` re-run against 2.1.212 + codex 0.144.2: **18/18**, with a new claude case (`claude_foreground_bash_never_enters_the_ background_set`) pinning the counter-fact above. `TESTED_CLAUDE_VERSION` bumped 2.1.211 → 2.1.212.

Fixed alongside: `claude_background_task_lanes_start_and_settle` collected the settle frames only AFTER the turn's `result`, but a 5s task can settle inside the turn (turn length varies with the model's thinking) — the first loop discarded those frames and the second waited 60s for frames already gone. Both loops now collect them; presence is the contract, not which side of the `result` they land on.

## Upstream app-server integration guidance (audited 2026-07-18)

The official Codex app-server documentation now exposes two integration aids that post-date the original extension-mining workflow:

- `codex app-server generate-ts --out DIR` and `generate-json-schema --out DIR` emit schemas guaranteed to match that Codex binary. Run one as a free preflight whenever `codex.rs` changes, diff only the relevant v2 types, and keep the generated bulk out of the repository.
- App-server transport ingress is bounded. Saturation rejects a request with JSON-RPC code `-32001` (`Server overloaded; retry later.`); upstream asks clients to retry with exponential backoff and jitter. Chimaera's channels are already bounded, but targeted retry of this response is **not adopted**: adding it needs idempotency analysis per RPC, hermetic coverage, and the billed live smoke gate rather than a blanket resend.

These aids strengthen — and do not replace — the pinned-version + live-probe rule below. Schemas cannot prove notification order, whether a notification is conditional, or what a CLI does after cancellation/reconnect.

## Pass 24 (2026-07-19 — non-destructive conversation branches). ADOPTED.

Chimaera's old rewind endpoint mutates one live session: it stops the process, truncates that session's journal, and resumes the native conversation at an earlier point. A branch is a different operation. `POST /api/v1/sessions/{id}/fork` snapshots the normalized journal through a selected sequence, creates a distinct Chimaera session, and never stops or rewrites the source.

### Native same-agent boundaries

- **Claude:** the existing native path remains `--resume <source> --fork-session --resume-session-at <checkpoint_uuid>`. A delivered user message's checkpoint carries both its own UUID and the preceding message UUID. Branching from the user's message means editing it, so Chimaera excludes that message and resumes at `preceding_uuid`; branching after a Claude assistant response remains portable because the normalized assistant block does not expose its native UUID. The target journal is still seeded with the visible normalized prefix, but no transcript is resent to the model — native context is authoritative.
- **Codex:** generated bindings from the pinned 0.144.2 binary define `thread/fork {threadId, lastTurnId?, cwd?, model?, modelProvider?, approvalPolicy?, sandbox?, config?, baseInstructions?, developerInstructions?, personality?, ephemeral?}`. `threadId` is required; `lastTurnId` is inclusive and must name a completed turn (an in-progress turn is rejected). The response carries a distinct `result.thread.id`. Chimaera sends the selected model, cwd, and `ephemeral:false`, then treats the returned thread exactly like a normal opened thread. A final assistant message becomes native-forkable only after its parent `turn/completed` supplies that exact turn id.

The UI therefore gives the two message roles distinct semantics: an assistant action branches after the response with an empty composer; a user action branches before that prompt and restores its text as an unsent draft. It calls the path **native** only when the exact preceding boundary above is available.

### Portable cross-agent/fallback handoff

Cross-agent branches, source sessions without a reusable native id, and same-agent points the vendor cannot represent use one vendor-neutral handoff: copy the normalized visible journal prefix for replay, render a bounded transcript from user/assistant/tool/question/notice events, and install it on a fresh target. The render drops internal thinking, configuration, init, and lifecycle bookkeeping; an early `queued` echo is included only if a later update inside the selected cut says it was sent (otherwise both it and its checkpoint are removed from the copied branch). The copied visible prefix remains visible in the branch while the model-facing prompt is capped to a 32 KiB head plus a 184 KiB recent tail.

An additive `Forked {source_agent, source_seq, native}` event separates the copied prefix from the destination's own events. It is provenance, not merely a notice: after a portable import, copied checkpoint UUIDs and turn ids belong to the old vendor conversation and must never be offered back to the new native session. The UI clears their native affordances and stale transient work; the server independently refuses any native boundary at or below the latest portable marker. Native forks preserve prior native boundaries. This floor survives branch-of-a-branch chains.

Portable initialization is deliberately not an `AgentCommand` and creates no user event. Claude receives the bounded prompt from a mode-0600 runtime file via `--append-system-prompt-file`; Codex puts it in the thread start/resume/fork request's top-level `developerInstructions`. Both mechanisms initialize the destination before its first real user send, so opening a branch neither starts a billed turn nor manufactures the old “Continue from this fork point” row. The `Forked` marker lets resurrection reconstruct the same standing context after a daemon restart; native descendants inherit it as well.

The Codex live contract is pinned by `codex_fork_rollback_and_compact_surface`; hermetic coverage pins native boundary selection, portable journal seeding, quiet thread initialization, and removal of unresolved queued echoes. The adoption gate ran the full `just chat-smoke` matrix against the installed Claude Code and Codex CLIs: 18/18 passed, including a real Codex `thread/fork` that returned a distinct thread while the source remained usable for rollback and compaction.

The 2026-07-20 verification after rebasing this work over the chat-tab/history performance pass completed 11/19 cases successfully, including every Codex case. The other eight exercise Claude paths and could not complete under the account's weekly Claude limit (the end-to-end driver reported the limit and its reset time). This is an environment gate, not a replacement for the original 18/18 adoption result above.

## Pass 25 (2026-07-19 — codex auto-review duplicate verdicts). ADOPTED.

A real Auto review turn exposed a second notification for every approved tool: after the structured `item/autoApprovalReview/completed` verdict, app-server also emits `guardianWarning {threadId,message}` whose message begins `Automatic approval review approved …`. The structured event already produces the bounded tool row with action, risk, and rationale. Promoting the prose copy to `AgentEvent::Notice` duplicated that information, interrupted consecutive tool groups, and left a paragraph between each compact command row.

`GuardianWarningNotification` has only `threadId` and an unstructured `message` — no review id to correlate safely. Chimaera therefore filters only that exact host-authored successful-review prefix at a token boundary. Unknown wording, near-prefixes, unavailable-review messages, and adverse guardian warnings still become bounded visible notices. The structured lifecycle remains the single transcript representation of routine approvals.

The isolated verification binary's top-level `codex --version` reported 0.144.2, while its initialized app-server advertised `codex-cli 0.144.4` and triggered Chimaera's existing non-fatal version-drift notice. All five Codex live smoke cases still passed against that installation; this pass records the observed notification behavior without treating the wrapper/version mismatch as resolved.

## Pass 26 (2026-07-19 — generated schema + live probe codex 0.144.2): skills and review defaults. ADOPTED.

The pinned app-server's generated TypeScript schema and a direct initialized process probe agree on the missing composer surface:

- `skills/list` accepts optional `cwds: string[]` and `forceReload: boolean`. The live response is `{data:[{cwd,skills,errors}]}`; each `SkillMetadata` carries `name`, descriptions, absolute `path`, `scope`, and `enabled`.
- `UserInput` has a first-class `{type:"skill",name,path}` variant. Sending only the visible `/skill-name` text does not express the same protocol intent.
- `thread/start` and `thread/resume` both accept `approvalPolicy`, `approvalsReviewer`, and the legacy-compatible `sandbox` mode at open time.

**Adoption.** The handshake requests the enabled inventory for the session cwd after `model/list`. Failure or the two-second timeout is non-fatal; the chat still opens without Codex skill rows. Names, descriptions, paths, entry count, and per-send skill blocks are independently bounded; at most 64 catalog rows fit in the journaled `Init`, and at most eight de-duplicated native skill blocks ride one command. Before dispatch, the driver requires each native companion's exact name/path pair to match that session's advertised catalog, so non-browser clients cannot inject an unadvertised skill. The browser preserves the user's complete prose while adding those companion inputs.

Codex threads now open in the product's reviewer-assisted default: `sandbox:"workspace-write"`, `approvalPolicy:"on-request"`, and `approvalsReviewer:"auto_review"`. The mapper's first `Init` therefore reports `auto-review`, rather than claiming plain Auto until the user manually switches. Explicit mode changes remain complete state resets as established in Pass 20.

Model switches and server reroutes now emit only `ModelSwitched`; they no longer forge a second process `Init`. `Init` is a complete driver-process snapshot and expires stale asks, so using it as a generic model-refresh event could silently withdraw a live question or approval and retain omitted catalog state. The UI reducer correspondingly treats every real `Init` as authoritative: absent optional model/mode/catalog fields clear the prior process snapshot.

## Pass 27 (2026-07-20 — live probe codex 0.144.2): delegated agents outlive the parent turn. ADOPTED.

A direct app-server probe spawned one subagent whose task intentionally ran past the parent's answer. The parent `turn/completed` arrived first; the child thread continued emitting its own multiplexed frames and its `turn/completed` arrived later. Parent turn boundaries therefore cannot clear Codex's collab registry. The old mapper did exactly that, so it discarded every later child frame, the pinned Agents tray vanished, and rail/dashboard state claimed the session was finished while work was still running.

Codex collab `ToolCall` rows now carry additive `cross_turn:true`. The mapper keeps them until the child thread's own terminal frame (or driver teardown), and the UI's dropped-result reconciliation preserves those rows across parent turn completion/abort while retaining its ordinary dangling-tool cleanup. The manager folds live cross-turn agent ids together with Claude's background-task level-set into the existing bounded `background_running` count. Thus an idle parent with a working Codex child keeps the same off-screen-work cue in the rail and dashboard, while the attached chat shows the child's live progress in the pinned Agents tray. Hermetic mapper/reducer/count tests pin replay and upsert behavior; `codex_collab_subagent_can_outlive_parent_turn` pins the live ordering.

## Pass 28 (2026-07-20 — codex auto-review effort isolation). ADOPTED.

The generated 0.144.2 app-server schema defines `thread/settings/updated` with a required `threadId`. Auto-review runs its guardian as a separate thread, so a guardian's effective `low` effort belongs only to that thread and must never replace the parent chat's selector. Chimaera's existing foreign-thread gate already discards correctly scoped guardian settings; it now also rejects a malformed settings notification with no thread id instead of treating it as a parent update.

An isolated live run held the parent at `xhigh` while an escalated command went through auto-review, then remained `xhigh` after `/compact` and a browser reconnect. The journal contained only parent `EffortState(xhigh)` entries and no guardian effort event. Hermetic coverage pins both the correctly scoped foreign case and the unscoped defensive case.

## Pass 29 (2026-07-21 — codex effort survives reopen and honors new-thread config). ADOPTED.

A session on a production cluster exposed a different `low` failure after Pass 28. Its Chimaera journal recorded the parent changing from the model default `low` to `xhigh`, then recorded a parent `low` immediately after each app-server process restart. The native Codex rollout still contained earlier `turn_context.effort:"xhigh"`, but `thread/resume` returned `low` and the next turn's native context was genuinely `low`. This was not a guardian leak or a stale header: app-server persisted the conversation without rehydrating its selected effort.

The generated 0.144.x schema also defines `config/read {cwd?,includeLayers?}` and exposes `config.model_reasoning_effort`. The handshake now makes that optional, two-second-bounded read before opening a thread. Chimaera's own durable, 200-entry native-thread index carries the authoritative parent effort across daemon/app-server restarts and applies this precedence at open:

1. the resumed/forked native thread's last observed parent effort;
2. Codex's configured `model_reasoning_effort` for a brand-new thread, or a resumed thread whose legacy journal has no recoverable selection;
3. app-server's model default when neither exists.

The open request sends the chosen `effort` on `thread/start`, `thread/resume`, or `thread/fork`; the response remains the effective read-back shown in the header. Effort is conversation-local: changing or reopening one thread never changes another thread or the new-thread default. Init/effort writes are serialized through the index's blocking persistence lane so their atomic renames cannot commit out of order. Only Codex parent `EffortState` events feed this state; Pass 28's foreign and unscoped guardian filters remain the boundary. For pre-Pass-29 index entries, the first resume performs a bounded one-time migration from that Chimaera journal on a blocking worker: it ignores the bootstrap EffortState after every process `Init` and recovers the last later settings read-back. Thus an already-recorded explicit `xhigh` outranks the erroneous `low` that an old restart appended without blocking Tokio's reactor.

## Pass 30 (2026-09-06 — live probes claude 2.1.259 + codex 0.153.0): Remote Control, the 2.1.259 initialize surface, permission profiles, the new tool family. ADOPTED.

The pins had drifted 47 claude releases (2.1.212 → 2.1.259) and nine codex minors (0.144.2 → 0.153.0). Sources for this pass: free control-channel probes (claude `initialize`/`set_permission_mode`/`set_model`/`get_settings`; codex `initialize`/`model/list`/`thread/start`/`skills/list`/`account/read`/…), ONE paid claude turn (haiku, one word) to capture `system/init` and the Remote Control enable/disable round-trip end to end, the 0.153.0 generated schema (`codex app-server generate-ts`), and JS mined from the 2.1.259 binary and the Claude desktop bundle (both readable: the CLI's bridge code and the SDK host's `remote_control` request are plain JS chunks).

### Claude: the 2.1.259 `initialize` response

Keys: `commands` (61 here — `/model`, `/effort`, `/mcp`, `/usage`, `/context`, `/fast`, `/compact`, `/rename`, `/recap`, `/goal`, `/loop`, `/batch`, `/schedule`, `/agents`, `/ultrareview`, `/code-review`… — so the Pass 5 "not in the catalog" note is superseded), `models`, `agents`, `account`, `output_style`, `available_output_styles`, `pid`, `hooks_applied`, `analytics_disabled`, **`current_permission_mode`** (seeds the mode chip at the handshake — before this the chip waited for a `system/status`), `session_state` (`"idle"`), **`fast_mode_state`** (`off|cooldown|on`) + **`fast_mode_disabled_reason`** (`sdk_opt_in_required` here: fast mode needs an SDK-side opt-in whose control is unmined — NOT adopted), and the Remote Control offer: **`remote_control_available`** ("can be offered at all in this deployment: not hard-disabled by managed settings, not nested in a remote environment, first-party provider; absent (older CLI) → treat as available"), **`remote_control_auto_enable`** (the user's/org's auto-on verdict IDE hosts act on), `remote_control_auto_on_by_default`, `ide_rc_auto_enable_gate`.

Model catalog on a Max account: `default` (→ `claude-opus-5[1m]`, "Opus 5 with 1M context"), `opus[1m]`, `claude-fable-5-1[1m]` ("Fable 5.1"), `sonnet` (→ `claude-sonnet-5`), `haiku`; effort levels `low|medium|high|xhigh|max`; `supportsFastMode` on the Opus entries only. **`set_model` accepts every catalog `value` verbatim, brackets included** (`opus[1m]`, `claude-fable-5-1[1m]`, `fable`, `default` all acked; a bogus id answers `Model "…" is not a recognized model id`), and `--model 'opus[1m]'` spawns — so the server's argv charset guard now admits `[`/`]`. `set_permission_mode` accepts `acceptEdits, auto, bypassPermissions, default, dontAsk, plan`; `--permission-mode`'s help lists `manual`, which the control silently maps to `default` (`{mode:"default"}` came back) — the normalized catalog stays `default/acceptEdits/plan/auto/dontAsk`.

### Claude: Remote Control over stream-json — WORKS, ADOPTED

The official SDK hosts (VS Code, Desktop) drive Remote Control through the same control channel we speak. Mined request (desktop bundle + CLI, identical):

```json
{"subtype":"remote_control","enabled":true,"name":"chimaera · repo",
 "keep_session_on_exit":false}
```
(`reattach_session_id` and `work_secret` are the desktop's own re-dispatch plumbing — not sent.) Live round-trip on 2.1.259, from a plain `-p --input-format stream-json` process 5 s after `initialize`:

1. `system/bridge_state {state:"ready", uuid, session_id}` — BEFORE the ack;
2. the ack: `{session_url:"https://claude.ai/code/session_01…", connect_url:"https://claude.ai/code?environment=", environment_id:"", bridge_epoch:1, bridge_session_id:"cse_01…"}` — plus a `background_tasks_changed {tasks:[]}` re-announce at the same instant;
3. `system/bridge_state {state:"connected", bridge_epoch:1}` 0.2 s later;
4. `{subtype:"remote_control", enabled:false}` acks with `response: null` and emits no bridge frame within 5 s.

The bridge_state word is an open set (`ready`, `connected` seen; the code also spells `detail`). Refusals are the CLI's own sentences, worth showing verbatim: "Remote Control is only available with claude.ai subscriptions. Please use `/login`…", "…disabled by your organization's policy…", "…not available inside a cloud session", "…cannot be enabled from inside a remote session". `--sdk-url` is reserved for Anthropic's own bridge workers.

Adoption: `AgentCommand::SetRemoteControl {enabled, name?}` → the request above; `AgentEvent::RemoteControl {state: off|connecting|connected|error, session_url?, name?, detail?}` (latest-wins, like SessionStatus) journals the optimistic Connecting, the ack (link), every `bridge_state` transition (unknown words become a Notice), the refusal (Error + the sentence), and the Off at teardown — the bridge is process-owned. `Init` carries the two offer flags; `SpawnSpec.remote_control = Some(name)` (the daemon's `chat.remoteControlAtStart` setting) enables it right after the handshake, or says "not offered" where the CLI doesn't. `ChatInfo.remote_control_url` folds the link for the rail. `keep_session_on_exit` stays false so no claude.ai row outlives the driver.

**Bridge-injected messages (UNVERIFIED end to end).** A message typed on a phone enters the CLI's own queue (`onInboundMessage` → `bridgeOrigin:true`) and never crosses our stdin; the only wire trace can be the CLI's `user` frame. With `--replay-user-messages` our OWN sends echo back as `user` frames stamped `isReplay:true` (live) — so a text `user` frame that is not a replay, carries no tool_result, has no `parent_tool_use_id`, and whose uuid we never minted is treated as remote while (and only while) the bridge is Connected: `UserMessage {origin:"remote"}`. Whether the CLI emits such a frame for a phone-sent message (and whether a synthetic host-injected prompt would also match) is not yet probed — nothing was sent from a second device in this pass. Chimaera does NOT pass `--replay-user-messages`. Verify from a phone before trusting the tag.

### Claude: other 2.1.259 frames (paid probe)

- `system/init` gained `capabilities: ["interrupt_receipt_v1", "interrupt_cancel_queued_v1", "msg_lifecycle_v1"]`, `skills`, `plugins`, `terminal_slash_commands`, `messaging_socket_path`, `memory_paths`, `product_feedback_disabled`, `fast_mode_*`, and (2.1.219+) `mcp_server_errors [{name, type, message}]` — the `--mcp-config` entries it skipped as invalid (ADOPTED as one Notice).
- **`command_lifecycle`** (a new top-level `type`, gated by `msg_lifecycle_v1`): `{command_uuid, state: queued|started|completed| cancelled|discarded|refused}` — the fate of the inbound message whose uuid we minted. Tolerated (top-level fallthrough); the held-queue design needs no CLI-side lifecycle. `interrupt` now answers `{still_queued[], cancelled[]}` (`interrupt_receipt_v1`) — ignored, same reason.
- `system/hook_started` / `hook_response {output}` arrive WITHOUT `--include-hook-events` (SessionStart hooks at least). Tolerated.
- `system/status {status:"requesting"}` at turn start (was unprobed).
- `system/informational {content, level: info|notice|suggestion|warning, tool_use_id?, prevent_continuation?}` — the CLI's host-facing notices (hook "X says:" lines, pending model switches). ADOPTED as a Notice for every level but `info` (transcript-mode only in the official client).
- `system/local_command_output {content}` — a local slash command's output wrapped in `<local-command-stdout>`/`<local-command-stderr>`; the official client renders it as assistant-style text. ADOPTED as a Notice with the wrappers stripped.
- `rate_limit_event` grew `unifiedWindows {five_hour, seven_day}`, `overageStatus`, `overageDisabledReason`, `isUsingOverage`. Existing mapping unchanged.
- `result.usage.output_tokens_details.thinking_tokens`, `service_tier`, `inference_geo` — not consumed.
- New CLI→client control subtype `remote_control_work_secret {session_id}` (only after an enable that passed `work_secret`) — never sent by us, so it never fires; the generic unknown-subtype Notice covers it.

### Claude: the tool family the driver now titles

All present in the 2.1.259 binary: `Agent`, `Skill`, `Workflow`, `ToolSearch`, `MCPSearch`, `Monitor`, `Sleep`, `ScheduleWakeup`, `SendUserMessage`, `SendUserFile`, `SendMessage`, `ListAgents`, `ReportFindings`, `Artifact`, `CronCreate/Delete/List`, `EnterWorktree` / `ExitWorktree`, `RemoteTrigger`, `PushNotification`, `SuggestSkills`, `DesignSync`, `TeamCreate/TeamDelete`, `Config`, `PowerShell`, `LSP`, `TaskOutput/TaskStop`, `ReadMcpResourceTool/ReadMcpResourceDirTool/ ListMcpResourcesTool`, `mcp__<server>__<tool>`. `tool_kind` routes PowerShell → Execute, the search/MCP-search tools → Search, the MCP resource readers → Read; `tool_title` composes `Skill: /name args`, `Workflow: <meta name>` (parsed from the script head), `SendUserFile: a (+N more)`, `ScheduleWakeup: in 20m 00s · reason`, `ReportFindings: N findings`, `SendMessage → to: text`, `tool (server)` for MCP tools; `tool_locations` adds `files[]` (SendUserFile) and `filePath` (LSP) so the card's open/preview affordance works for them. Still generic (bare name): ListAgents, ExitWorktree, CronList, DesignSync.

### Codex 0.153.0: what the probe and schema say

- `initialize` result: `{userAgent, codexHome, platformFamily, platformOs}`. Immediately after: **`remoteControl/status/changed {status: disabled| connecting|connected|errored, serverName (hostname), installationId, environmentId}`** — Remote Control here is a property of the app-server *process*; on a per-session stdio app-server it reports `disabled`, the client protocol has NO enable RPC (the 0.153.0 `ClientRequest` union has no `remoteControl/*`; `RemoteControlEnableParams {ephemeral?}` exists only for the daemon's own control socket), and the switch is `codex remote-control start` / `codex app-server daemon enable-remote-control` + `codex remote-control pair`. ADOPTED as status relay only: the first non-`disabled` status starts journaling `RemoteControl` events; a `SetRemoteControl` on codex answers with a Notice naming those commands. Full Codex Remote Control would mean attaching chimaera to the shared daemon (`codex app-server proxy` / `--listen unix://`) instead of spawning a per-session app-server — a lifecycle change, not taken here.
- `model/list` (Pro): `gpt-6-astra` (default; efforts `low|medium|high| xhigh|max|ultra` — ultra = "maximum reasoning with automatic task delegation"; `serviceTiers [{id:"priority", name:"Fast", description:"2x speed, increased usage"}]`, `additionalSpeedTiers ["fast"]`, `multiAgentVersion "v2"`), `gpt-5.6-sol` ("reliable agentic workhorse"), …; new `Model` fields `upgrade`, `availabilityNux`, `modelSpecialty`, `inputModalities`, `supportsPersonality`. The picker passes the effort ladder verbatim (so `max`/`ultra` show); the Fast service tier (`thread/settings/update {serviceTier:"priority"}` / `turn/start .serviceTierForTurn`) is NOT adopted yet.
- `thread/start` result grew `runtimeWorkspaceRoots`, `instructionSources`, `activePermissionProfile`, `multiAgentMode`; the thread object `historyMode:"paginated"`, `canAcceptDirectInput`, `agentNickname`/ `agentRole`, `source:"vscode"`. `config/read` echoes `model`, `model_reasoning_effort`, `service_tier`. `permissionProfile/list` → `:read-only | :workspace | :danger-full-access`. `account/rateLimits/read` is the richer limits read (`rateLimitsByLimitId`, `rateLimitResetCredits`).
- **`item/permissions/requestApproval`** (server request): `{threadId, turnId, itemId, environmentId, startedAtMs, cwd, reason?, permissions: {network:{enabled}|null, fileSystem:{read[]|null, write[]|null}|null}}`. Its response is **`{permissions: GrantedPermissionProfile, scope: "turn"|"session", strictAutoReview?}`** — NOT the `{decision}` union: the old generic arm's decision reply would fail server-side deserialization and read as a refusal. ADOPTED: allow-for-turn / allow-for-session echo the requested profile back; Deny grants `{}` for the turn. Live emission not yet observed (schema-pinned shape; watch the first real one).
- `ThreadItem` union: `agentMessage, collabAgentToolCall, commandExecution, contextCompaction, dynamicToolCall, enteredReviewMode, exitedReviewMode, fileChange, functionCallOutput, hookPrompt, imageGeneration, imageView, mcpToolCall, plan, reasoning, sleep, subAgentActivity, userMessage, webSearch`. ADOPTED: `imageView {id, path}` → a Read row whose location opens the image; `dynamicToolCall {namespace?, tool, status, success}` → a generic row; `hookPrompt {fragments[{text, hookRunId}]}` → a "hook: …" Notice. `functionCallOutput`, `plan` stay silent (`sleep`: a row, Pass 47).
- New notifications: `warning {threadId?, message}`, `configWarning {summary, details?, path?, range?}`, `deprecationNotice {summary, details?}` (ADOPTED as bounded Notices; a deprecation is said once per summary — none fired during the probe), `hook/started|completed {run: HookRunSummary}`, `thread/queue/changed {threadId}` (a server-side queue exists now — `codex queue` — chimaera keeps its client FIFO), `thread/ reverted` + `thread/revert {threadId, beforeTurnId}` (alongside `thread/rollback`), `thread/goal/*` (mapped since Pass 47), `thread/environment/*`, `thread/realtime/*` (voice), `process/*`, `command/exec/*`, `fs/changed`, `skills/changed`, `app/list/updated`, `autoApprovalReview/ strictReviewRequired`, `model/verification`, `windows*` — all tolerated by the existing silent fallthrough. `UserInput` gained `audio`/`localAudio`/ `mention` variants; `TurnStartParams` gained `turnTrigger`, `toolOutput`, `serviceTierForTurn`. `InitializeCapabilities` gained `extensions`.
- `thread/start.approvalsReviewer` etc. unchanged; `MultiAgentMode` is now `{custom: string} | explicitRequestOnly | proactive` (`none` gone).
- **Rewind: `thread/rollback` is DEPRECATED and REFUSED on 0.153's default threads** (`historyMode: "paginated"`): `{"code":-32600,"message": "paginated threads do not support thread/rollback"}` — caught by the live suite, which means chimaera's Codex rewind (resume + rollback-by-count at the handshake, Pass 10) was silently broken on 0.153. The replacement is **`thread/revert {threadId, beforeTurnId}`** — "replace a paginated thread's durable history with the prefix before one turn; that turn and every later turn are excluded" (schema; the response's `thread.turns` is always empty, with `turnsBackwardsCursor`/`itemsBackwardsCursor` for `thread/turns|items/list`; a `thread/reverted {threadId}` notification follows). ADOPTED: the server's rewind scan now also records the FIRST dropped turn's native id (`DroppedTurns.first_turn_id` → `SpawnSpec.revert_before_turn`); the handshake sends `thread/revert` with it and falls back to `thread/rollback numTurns` only when the error says the method is unknown (a pre-revert binary). The live case now pins revert on a fresh thread and again after `thread/resume`.

#### Reopen: `thread/resume` reports the rollout's effort (live, 0.153.0)

- `thread/resume {threadId, cwd, model, effort}` answers with the rollout's own `reasoningEffort` and ignores the `effort` the request carried: a thread that ran `low` (set mid-thread through `thread/settings/update`) came back `xhigh` on reopen. Pass 29's "effort survives reopen" no longer holds on the open request alone. The driver now reconciles right after the handshake — when the conversation's indexed effort differs from the reported one it sends `thread/settings/update {effort}` like a header pick (flagged as the handshake's own, so it is not remembered as a preference) and the `thread/settings/updated` read-back settles the header. The same post-handshake replay carries the conversation's permission mode; `thread/resume` does restore the model (`model` in the result matched the thread's).

### Review hardening (same day, `/code-review xhigh`)

- **`Init` carries the bridge as a snapshot** (`remote_control: {state, session_url?, name?}`, same field names as the event). Claude re-emits `system/init` mid-process — after the first user message, after a background task settles, after a refusal fallback — and every consumer resets on Init; without the snapshot the chip, rail badge and link went blank on the first prompt while the bridge stayed up (caught in review; the hermetic manager test now sends a turn after enabling). A fresh process journals no snapshot, so a NEW process still starts clean.
- **A bridge blip keeps the record.** `bridge_state disconnected|error` no longer drops the live record (the CLI reconnects on its own and the claude.ai session is the same one): the state changes, the link/name are retained and re-emitted on `connected`; a stray Off/Error word with nothing live is ignored, repeats dedupe per state. The "Remote Control connected — pick this session up … at <url>" line and a refusal's sentence are journaled by the DRIVER as Notices (not synthesized by the client from a transition), so live and replayed transcripts agree.
- **One naming convention, owned by the driver:** callers pass the bare session name (the UI its display name — `session.name` on a chat row is the agent kind, which is why the first live check registered as "chimaera · claude"; the daemon "<display name> (<4-char id>)" at start) and the driver spells `chimaera · <name>`, capped. At-start applies only to spawns that CREATE a chimaera session (`ChatRecipe.remote_control_at_ start`: fresh, resumed-from-recents, resurrected) — a view-switch or rewind respawn keeps the user's off.
- **Remote-origin gate hardened:** `isMeta` / `isCompactSummary` frames, the transcript importer's `user_prompt_text` filter (command markup, `Caveat:` preamble) and `[…]` markers are rejected; the row and every new Notice flush buffered prose first (wire order). Still unverified from a phone.
- **Codex:** the handshake keeps the `remoteControl/status/changed` it would otherwise discard while lock-stepping (`HandshakeSideband`) and replays it through the mapper; unknown status words become a Notice (claude symmetry) instead of a silent Off; repeats dedupe; teardown journals the Off; `thread/revert` failures of ANY kind still try the count-based rollback (structured `is_method_not_found` on the JSON-RPC error object, not string matching), reporting the revert error if both fail; `item/permissions/requestApproval` denies are recognized by option id, so deny-with-feedback steers the reason like every other decline; `deprecationNotice` dedupe keys are truncated and capped at 32.
- **Server:** `control_only_switch_journal` admits `RemoteControl` lines; a rewind cut that lies BEFORE a portable branch marker is refused (its turn ids belong to the copied source, never to `thread/revert`); the live model catalog is recorded outside the session info lock and served with `ModelInfo`'s full serde shape. `--model default` (and any id) is accepted at spawn — the CLI validates models at the first request.

### Gate

Hermetic: claude mapper tests for the initialize extras, the RC ladder, the refusal, teardown Off, remote-origin gating, informational/local-command notices, `mcp_server_errors`, the tool titles; codex mapper tests for the permissions-profile reply shape, the status relay, warnings/deprecations, imageView/dynamicToolCall/hookPrompt; manager tests (`fake-claude` speaks the live RC round-trip) for toggle-journals-and-replays, the refusal, and Remote-Control-at-start; wire-contract pins for every additive shape; the server's fork-cut test pins `DroppedTurns.first_turn_id`.

Live: `just chat-smoke` against claude 2.1.259 + codex 0.153.0 — first run 18/20. The two failures: `codex_fork_rollback_and_compact_surface` was the genuine drift above (rollback refused on paginated threads) — the case now speaks `thread/revert` and passes; `claude_rewind_title_and_mcp_controls` failed its "tool ran" precondition once (the model answered without calling `Write` — model variance under the account's default `claude-fable-5-1[1m]` at xhigh, not a wire change) and passed on rerun. Pins bumped 2.1.212 → 2.1.259 and 0.144.2 → 0.153.0. The Remote Control enable/disable round-trip was additionally driven through the daemon + web UI in an isolated preview (chip → connecting → ack with session link → connected in 0.6 s; off; rail badge; `GET /api/v1/sessions` carrying `remote_control_url`).

## Pass 31 (2026-09-23 — live probes claude 2.1.280/2.1.281 + codex 0.156.1): narration, tool labels, subagent/background/monitor lifecycles, reasoning summaries. ADOPTED.

The trigger was a live Opus 5.5 session whose interim prose — the sentences between tool calls that the Claude apps show as ordinary text — rendered inside chimaera's collapsed thinking blocks. Sources: the live journal and on-disk transcript of that session (claude 2.1.280 on an HPC login node), three paid probes (Opus 5.5 narration turn $0.15, a Sonnet foreground-subagent turn $0.38, a Sonnet background-Bash + Monitor turn $0.30, one Haiku `--replay-user-messages` Monitor probe), the 2.1.259 vs 2.1.281 binaries' SDK schemas (the zod `.describe()` text is the SDK contract), and the Claude desktop bundle. Pins bumped 2.1.259 → 2.1.281 and 0.153.0 → 0.156.1.

### Claude: narration is prose shipped as a thinking block

Opus 5.5 (at least) no longer always emits the prose between tool calls as `text`: the server summarizes it and ships it as a `thinking` block. The block kind is a tag inside the `signature` envelope — base64 → protobuf field 2 → field 1 → string field 8: `"narration"` vs `"thinking"` (live signatures decode to `…B\tnarration…` / `…B\x08thinking…`). The CLI's own classifier (`dne`/`$Rt` in 2.1.281) walks exactly that path, fail-closed. 2.1.280+ also names them on the assistant frame's wrapper: `narration_block_indexes: [i…]` ("thinking blocks whose signature the server tagged block_kind 'narration' (server summaries of the prose between tool calls, not the model's own reasoning)… A listed block can have empty thinking text… give those ordinary thinking treatment"), plus a VS-Code-only `narration_hint: hidden|faint`. 2.1.259 has the classifier but not the wrapper field. The TUI renders a narration block as prose (with a faint "· summarized" hint on some models) and ordinary thinking only in transcript mode; the Claude apps render narration as plain assistant text. Interim prose still sometimes arrives as a normal `text` block — both occur in one turn.

Live stream order (Opus 5.5, `--include-partial-messages`): `content_block_start {thinking, signature:""}` → every `thinking_delta` in one ~10 ms burst → `signature_delta` (the tag) → the per-block `assistant` frame (with `narration_block_indexes: [0]`) → `content_block_stop`. Ordinary summarized thinking streams its deltas over seconds before its signature.

ADOPTED: the driver holds a streaming thinking block's text OUTSIDE the coalescer (the harness flushes that every tick) until the block is classified — by `signature_delta` (stream time), else by the per-block assistant frame (`narration_block_indexes`, else the decoded signature), else at `content_block_stop` (thought). A block still streaming after `THINKING_HOLD_TICKS` (~300 ms after its first text) or past 8 KiB is reasoning and flows as thought from then on, so real thinking is delayed by at most the hold. Narration joins the MESSAGE stream (its own paragraph break), reasoning the thought stream. A narration block a hold timeout already released as thought is also emitted as prose (the thought copy stays; the prose is what matters). Turn ends, the interrupt watchdog and teardown release a held block as thought. The non-streamed assistant path and the transcript importer (`transcript.rs`, which reads on-disk transcripts that carry signatures but never the wrapper field) classify the same way.

### Claude: per-batch tool labels (`tool_use_summary`)

`{type:"tool_use_summary", summary, preceding_tool_use_ids[], uuid, session_id, timestamp?}` — a small-model ("Label:") past-tense summary of one tool batch ("Listed files in directory", "Printed a.txt and b.txt", "Counted directory files"). Emitted only when the host sets `CLAUDE_CODE_EMIT_TOOL_USE_SUMMARIES` (the CLI's `gates.emitToolUseSummaries`; the Claude desktop app sets it behind a feature gate), only for the main thread (`!agentId`), and it lands about one model round late (after the next API call, or just before the `result`). Each label costs one small-model call on the user's account. ADOPTED: `AgentEvent::ToolSummary {summary, tool_ids}` (capped); the daemon sets the env for Claude chat spawns unless `chat.toolSummaries` is off (default on). The UI titles a tool group with its labels and keeps counting the still-unlabelled tail ("Listed files · running a command").

### Claude: subagent lifecycle (2.1.281)

`task_started` gained `is_backgrounded`, `spawn_depth`, `skip_transcript`, `ambient`; `task_updated.patch` gained `is_backgrounded` (a foreground agent moved to the background), `total_paused_ms`, `error`, and statuses `killed | paused`; `task_notification` gained `reason: "worker_restart"` and `resource_links`. A FOREGROUND subagent also closes with `task_notification {task_id, tool_use_id, status, output_file, summary, usage:{total_tokens, tool_uses, duration_ms}}` — and `summary` is the agent's clean final report (live) — right before its Agent `tool_result`. That tool_result now wraps the report in model-facing scaffolding: `"[Subagent hand-back] … The report follows:\n"` + every report line indented two spaces + `agentId: … (use SendMessage …)` + `<usage>…</usage>`; the frame's `tool_use_result.content` holds the clean report. Every running agent also drives `system/task_summary {detail}` — the CLI's spinner phrase ("Counting files"; `detail: null` clears it, after the result too).

ADOPTED: `AgentEvent::SubagentFinished {id?, label, status, result?, stats?}` once per subagent from `task_notification` (this turn's agents via `task_rows`; a backgrounded agent that outlived its turn via its `local_agent` lane) — a subagent's close never also yields a generic background-close notice. `stats` is "2 tools · 12.3k tokens · 4s". Agent rows show the report with the hand-back frame stripped (live and import). Progress lines prefer the frame's `description` ("Running wc -c") over the bare tool name. `task_summary` → `AgentEvent::ActivityLine {detail?}` (latest-wins); each API call's `message_delta.usage.output_tokens` (per call; the result's total is their sum) plus the running thinking estimate → `AgentEvent::TurnTokens {output}` — together the status line's "9s · 1.4k tokens · 1 running task · Measuring file sizes…".

### Claude: background commands and Monitor watches

A `Monitor` tool call rides the same `local_bash` lane as a backgrounded Bash (`task_started {task_type:"local_bash", tool_use_id, is_backgrounded:true}`); its tool_result is "Monitor started (task …, expires in 30s …)" and its close `task_notification {summary:'Monitor "<desc>" stream ended'}`. Each monitor EVENT is injected into the CLI's own queue as a user message `{origin:{kind:"task-notification"}, content:"<task-notification><task-id>…</task-id><summary>Monitor event: \"<desc>\"</summary><event>tick 1</event>…"}` and wakes the agent into a turn — but that message never reaches stdout, not even with `--replay-user-messages` (probed); a host sees only the unprompted reply. `background_tasks_changed` entries and task frames carry `ambient` ("Ambient/housekeeping task. Consumers should hide this from the inline transcript; it may still appear in a tasks panel"). A backgrounded command's close summary is the CLI's own sentence ('Background command "…" completed (exit code 0)').

ADOPTED: `BackgroundTask.monitor` (the lane's launching tool was `Monitor`), `BackgroundTask.ambient` and `BackgroundTaskClose.monitor` (all serde-defaulted); an ambient or `skip_transcript` close journals no close entry; `killed` is terminal. The UI folds closes into "finished" rows titled by the CLI's sentence, names watches in the tray ("Watching “build log” · 1 command in the background"), and marks a turn that opens with no user message since the last turn end ("Woke on a monitor event · “build log”", "Resumed on its own") unless a finished row already shows the cause.

### Claude: other 2.1.281 frames (tolerated)

New system subtypes, all falling through the existing silent arm: `turn_preempted {reason:"rapid_followup", preempted_by_uuid, preempted_message_uuids}` (the CLI stopped a turn for a rapid follow-up — chimaera holds queued sends until the turn ends, so it cannot trigger it), `peer_message_hold`, `turn_handoff_available`, `dev_intent`, `per_turn_effort_changed`, `cloud_session_delta`, `upgrade_relay_marker`. Assistant frames carry `timestamp`, `request_id`, `wire_tool_inputs`, `tool_use_meta` (MCP display names/icons), `subagent_type`/`task_description` (subagent-attributed frames, still hidden).

### Codex 0.156.1

Two raw app-server probes against codex 0.156.1 (ChatGPT auth, `clientInfo.name: "chimaera"`, the driver's thread-open tuple), plus the generated 0.153.0 → 0.156.1 schema diff and a sweep of ~250 local rollouts. Pin bumped 0.153.0 → 0.156.1.

#### Reasoning summaries were never requested

Chimaera Codex sessions had received zero reasoning summaries (0 of ~25k reasoning items in the rollouts) while Codex Desktop, on the same models and account, got them on roughly a third of items. The cause is the model catalog: every model in the 0.156.1 bundled catalog (gpt-6-astra/sol/luna, gpt-5.6-sol/terra/luna, …) declares `"default_reasoning_summary": "none"`, so a thread whose `summary` setting was never set asks the model for no summary at all. `config/read` reports `model_reasoning_summary: null` when the user never configured one, and the thread's settings echo (`thread/settings/updated.threadSettings.summary`) is `null` for such a thread. Live: 0 of 3 turns without a summary setting streamed `item/reasoning/summaryTextDelta`; 3 of 3 turns with `turn/start.summary: "auto"` did (one `summaryPartAdded` + deltas, and the completed `reasoning` item's `summary` array filled, e.g. `["**Calculating the result**"]`). A single `"detailed"` turn produced none, so summary emission stays model-dependent even when requested. `turn/start.summary` ("for this turn and subsequent turns") is echoed at once as `thread/settings/updated {summary: "auto"}`. The rollout `turn_context.summary` field reads `"auto"` for both chimaera and Desktop turns and is therefore NOT the value sent to the model — don't use it as evidence.

ADOPTED: every `turn/start` carries `summary: "auto"` (Codex Desktop's value) unless `config/read` shows the user set `model_reasoning_summary` themselves, in which case nothing is sent and the config rules. The handshake now always issues the (2 s-bounded) `config/read`, not only when no effort was carried. Existing thought-stream mapping (`summaryPartAdded` → paragraph break, `summaryTextDelta` → `ThoughtChunk`) renders them unchanged. Live pin: `codex_turn_summary_setting_is_applied` asserts the settings echo and reports the delta count.

#### Subagent finish: the `completed` activity marker

`subAgentActivity.kind` is `started | interacted | interrupted | completed` in the 0.156.1 schema. `completed` arrives on the PARENT thread about 2 ms after the child thread's own `turn/completed` (live; all 133 local rollout pairs with usable timestamps agree — the other 42 are 0.144.2 child rollouts whose events share one timestamp), with item id `subagent-completed-<uuid>` rather than a collab call id. In 0.156.1 the `started` and `completed` markers arrive as an `item/started` + `item/completed` pair (the driver acts on `item/completed` only). The driver used to route `completed` into its catch-all "unseen kind" arm, which re-opened the already-closed stint as a new running `Agent: x` row (`agent:{thread}#N`) that nothing ever closed until teardown failed it. Now `completed` is a no-op for a closed row, closes a row only when the agent's own turn is not known to be running (its thread frames never reached the connection), and never opens one; unmined kinds open a row only for an unknown agent and otherwise just note the word.

Each stint's open→closed edge now also journals one `SubagentFinished {id: "agent:{thread}[#N]", label: <agentPath leaf>, status, result, stats}`. `status` is `completed` (turn completed), `stopped` (the `interrupted` marker, or a child turn ending `interrupted`), or `failed`. `result` is the stint's last child `agentMessage` whose `phase` is `final_answer` or null (commentary is skipped), trimmed and capped at `SUBAGENT_RESULT_MAX`. `stats` is the stint's tools, tokens and elapsed time in claude's spelling. Driver teardown fails open rows but journals no finish line, the same as claude. Live 0.156.1 child final message: `{type: "agentMessage", phase: "final_answer", text: "Forty-two"}`. No child `thread/started` reached the parent connection in the probe (the only `thread/started` was the parent's own; the child's first frame was `thread/status/changed {idle}`, before the spawn marker), so `agentNickname`/`agentRole` on the child thread object are not available from the stream — labels stay the `agentPath` leaf. `collabAgentToolCall tool:"wait"` still carries `receiverThreadIds: []` and `agentsStates: {}`, and spawn/followup still surface only as markers.

#### Failed turns are `turn/completed {status: "failed"}`

Neither the 0.153.0 nor the 0.156.1 `ServerNotification` union has `turn/failed`; `TurnStatus` is `completed | interrupted | failed | inProgress` and `Turn.error {message, codexErrorInfo, additionalDetails, misalignment}` is "only populated when the Turn's status is failed". The driver used to map any non-interrupted `turn/completed` to `TurnCompleted`, so a failed parent turn rendered as a success and a failed child turn closed its Agent row green. Now a failed parent turn is `TurnAborted {interrupted: false}` (reason = `turn.error.message`, or just "turn failed" when a terminal `error` notification already put the message in the transcript) and a failed child turn fails its row. The legacy `turn/failed` arms remain for older binaries.

#### `commandExecution.commandActions` → exploration rows

Live 0.156.1 shapes, present on `item/started` already: `{type: "read", command: "cat notes.txt", name: "notes.txt", path: "<absolute path>"}`, `{type: "listFiles", command: "ls", path: null}`, `{type: "search", command: "rg -n apple .", query: "apple", path: "."}` (path as typed), plus `{type: "unknown", command}`. `cwd` is a plain absolute path on the wire. ADOPTED: when every action is read/listFiles/search, the row is a `Read` row (only reads) or a `Search` row (any list or search) titled like the TUI's exploration lines — "Read a.rs, b.rs", "List src" / "List files", `Search "q" in src` / `Search "q"` (a `.` path is dropped), with segments joined by " · " — and `locations` are the read files (relative paths resolved against `cwd`). Any `unknown` action, or none, keeps the `Execute` row. Subagent progress lines use the same titles.

#### Collab tool titles

`CollabAgentTool` is `spawnAgent | sendInput | resumeAgent | wait | closeAgent | sendMessage | followupTask | interruptAgent | listAgents`. None except `wait` was observed as an item, but each now gets a readable title that names its `receiverThreadIds` by the tracked agents' names (an untracked id shows as `agent …<last 6>`; at most three names and then "+N more"): "Message → agent_a: …", "Follow-up → agent_a", "Interrupt agent_a", "List agents", "Spawn agent: …", "Input → …", "Resume …", "Close …". Unknown tools keep "collab {tool}".

#### Other 0.156.1 facts

- `thread/tokenUsage/updated {threadId, turnId, tokenUsage: {total, last, modelContextWindow}}` breakdowns carry `inputTokens, cachedInputTokens, cacheWriteInputTokens, outputTokens, reasoningOutputTokens, totalTokens`, with `totalTokens = inputTokens + outputTokens`, so `outputTokens` already includes reasoning. ADOPTED as `TurnTokens` for the parent thread only. The value is `total.outputTokens` minus a base taken at the turn's first update (`total − last`, so a resumed thread's history never counts). An update carrying another turn's id is ignored. A new value is journaled only after a move of at least 256 tokens, and once more at turn end if one was held back.
- `thread/start`/`thread/resume` have no `effort` param in the schema: the `effort` the driver puts on the open request is silently ignored (probe: `"high"` requested, settings echo `"xhigh"` — the config default). The existing post-handshake `SetEffort` reconcile already covers this.
- `agentMessage` gained `delivery: "async" | null` and `questions: AsyncUserInputQuestion[] | null` beside `phase: "commentary" | "final_answer" | null` (the schema says providers are inconsistent, so treat null as unknown). Commentary continues to render as prose; no change.
- `ThreadSettingsUpdateParams.multiAgentMode` is now `@deprecated Ignored. Use effort: "ultra" for proactive multi-agent behavior`.
- `model/list` (Pro, 0.156.1): `gpt-6-astra` (default), `gpt-6-sol`, `gpt-6-luna`, `gpt-5.6-sol`, `gpt-5.6-terra`, `gpt-5.6-luna`, `gpt-5.5` (legacy, retiring 2026-10-14), plus hidden `gpt-reserve`, `codex-auto-review`. The launcher fallback lists the first three plus `gpt-5.6-sol`.

#### Gate

Hermetic mapper tests (9 new in codex.rs): the completed marker never re-opens a closed row, and closes only a row without a running turn; one finish per stint with status words and stint stats, a capped answer, and no finish on teardown; exploration rows (read, multi-read, list, search, a mixed `unknown` keeps Execute, relative-path resolution, subagent progress label); collab titles; `turn/start.summary` present by default and absent when configured; failed-status turn end aborts and does not repeat the message; `TurnTokens` base, throttle, child isolation, and settle-at-end. Live: `codex_turn_summary_setting_is_applied` (new) and extra assertions in `codex_collab_subagent_surface` (the completed marker trails the child turn end; the child's last message is not commentary). These run under `just chat-smoke` and need codex 0.156.1 on PATH (the global install here is still 0.153.0).

### Gate (Pass 31)

Hermetic: claude signature classifier pinned to a real narration signature, stream routing (narration → prose, reasoning → thought, hold timeout, frame-decided block, unstreamed frames, teardown release), `tool_use_summary`, the hand-back strip, the subagent close (one finished line, no background notice), importer narration; the `fake-claude showcase` manager test drives every surface through the pipeline (narration prose, three batch labels, one `SubagentFinished` with stats, a clean Agent row, the monitor flag, the CLI's close sentences); wire-contract pins for `ToolSummary`, `SubagentFinished`, `TurnTokens`, `ActivityLine` and the new flags; driver tests for the per-call token sum and the deduped activity line. Codex: see its Gate list above. Web UI: reducer tests for labels, finished rows, turn tokens, activity line and wake markers; the group-title helper's own suite.

## Pass 32 (2026-09-25 — live probes claude 2.1.281 + codex 0.156.1): how to stop an agent that holds background work. ADOPTED.

The trigger: a daemon update resumes a chat's conversation, but the background commands, monitors and workflows its old process was running never come back, and nothing tells the agent. Sources: the 2.1.259 binary's embedded JS, then four paid Haiku probes (about $0.20 total) and two free codex probes. Each claude probe was a stream-json claude that started one `run_in_background` Bash (`sleep N`) and one Monitor (`sleep N+1; echo done`), finished its turn, and was then stopped one way.

- **Claude's Bash tool and Monitor run detached.** The shell provider is `{type: "bash", shellPath, detached: true, stdin: "pipe", …}`. Live: the background `sleep` and the Monitor's `zsh -c …` each lead their own process group (pgid = their own shell), with ppid chains back to claude. Claude stops a task by signalling its group (`process.kill(-pid, …)`).
- **SIGKILL to claude** (the old daemon-exit path, tokio `kill_on_drop`): both the Bash `sleep` and the Monitor command survive, reparented to init.
- **stdin EOF** (the harness's old polite stop): claude did not exit within 10 s. It stopped the Monitor (`task_notification {status: "stopped"}`), then **started a new turn** reacting to that stop (`init`, `thinking_tokens`, `post_turn_summary`), which is billed. The background Bash `sleep` was still running when the 10 s SIGKILL came, and survived it. With chimaera's 3 s grace, the same thing happens within the grace. This contradicts the SDK schema text on `perTaskStopAffordance` ("a one-shot run… closes stdin… still kills hold-back tasks at the held-result release"): an idle interactive session holds no result to release.
- **SIGTERM to claude** (with stdin still open, or closed right after): exit in 0.28 s with status 143, a `task_notification {status: "stopped"}` for each task, and no new turn. Nothing survived.
- **Codex app-server** (0.156.1, initialize + `thread/start`, free): exits 0 in 0.04 s on stdin EOF and on SIGTERM alike, and no descendants survive either.
- **Neither agent restarts the work on resume.** `--resume` and `thread/resume` restore the conversation; its processes are gone. The transcript still holds the agent's own tool results (for example "Command running in background with ID: bg-1"), so the agent can restart the work once it is told.

ADOPTED:

- The harness SIGTERMs the child before closing stdin on every stop chimaera initiates (`ChildGuard::terminate`; kill, dead receiver, protocol error), then waits `KILL_GRACE` and SIGKILLs. A child that closed its own output is left to exit and keeps its own status. This covers closing a chat, view switches and rewinds, as well as daemon exit.
- A graceful daemon stop runs that stop for every live chat driver (`chat::stop_all_for_exit`, after the ledger's final flush) instead of the runtime's drop-time SIGKILL.
- The pump folds a per-session `Carryover` (bridge on, ultracode, turn in flight, running non-ambient background tasks), and the ledger snapshots it. Resurrection restores the bridge and ultracode through the spawn. When work was cut off, it sends the agent one message listing the tasks with their kinds, labels and ids; the echo carries `UserMessage.origin: "restart"`, stamped by the manager's Send↔echo reservation, so neither driver carries the tag.
- A pick-up is withheld when the chat's last one (the carryover's `pickup_at_ms`, stamped when the process saw the `origin: "restart"` echo) went out less than 10 minutes earlier, so a daemon crash loop cannot start a billed turn per crash.
- `SpawnSpec.initial_ultracode` makes the claude handshake apply `apply_flag_settings {ultracode: true}` under `bootstrapping`, after effort and mode (ultracode raises effort itself), so the read-back is not recorded as a pick.

A mid-turn claude was not probed. SIGTERM goes through the same handler, but a claude that ignores it past the grace is SIGKILLed, and its detached shells survive, as before.

End to end on claude 2.1.283 (Haiku, isolated daemon, real HOME for auth): the daemon stopped in 0.84 s and the chat's background `sleep` ended with it (exit 143). After the restart, the pick-up message went out. The first wording ("Restart whichever of these you still need… If none are needed any more, just say so") got "Acknowledged. Background tasks stopped with session restart. Waiting for your next instruction." and nothing was restarted. With restoring as the default ("Restart each of these the same way you started it, unless it is clearly no longer needed (say which you skipped)"), the agent re-ran `sleep` and answered "Restarted." Closing the chat ended that command within 0.4 s.

Observed on 2.1.283, not adopted: on a `--resume`d session, the first user message is answered by a `result` within ~15 ms (duration_ms 15–17, `total_cost_usd` repeating the previous total, no content) before the real turn's frames. The driver maps it to an empty completed turn, followed by the real one. It happened twice, both times on the first send after a resume. Cosmetic; not investigated further.

### Gate (Pass 32)

Hermetic: the `Carryover` fold (bridge through Init snapshots and RemoteControl, ultracode, turn start and end, running and non-ambient filtering, reset on exit), origin stamping pairing only with a Send echo, `carryover_reports_process_state_and_ultracode_restores` (fake-claude: bridge, bootstrapped ultracode read back unchosen, tagged echo, background set, reset on exit), the ledger round trip with carryover (older or malformed entries load as `None`), and the message builder. Live on an isolated daemon with fake-claude, four daemon lives: bridge and ultracode restored, the message listing `bg-0` sent once and the agent restarting the task, a bridge the user had turned off staying off while `chat.remoteControlAtStart` was on, a cut-off turn told to continue, no message with `chat.resumeAfterRestart` off, and a 0.19 s daemon stop with two chats. The real-claude stop probes are above. Live suite: `driver_initial_ultracode_applies_without_a_pick` (free) and `driver_stop_ends_claudes_detached_background_work` (one Haiku turn: the driver stop leaves no `run_in_background` process). `just chat-smoke` on claude 2.1.283 + codex 0.156.1: 23/23 (the codex cases that run real turns first failed on an expired codex login, `workspace routing discovery unauthorized (401)`, and passed after `codex login`).

## Pass 33 (2026-09-25 — drift check claude 2.1.283 + codex 0.157.1): pins bumped, no driver change. ADOPTED.

The installed CLIs had moved past both pins (claude 2.1.281 → 2.1.283, codex 0.156.1 → 0.157.1). Sources: `just chat-smoke` against the real installs, the generated codex app-server schemas of both versions, the SDK schema `.describe()` text of both claude binaries, free control probes, and four small paid probes (about $0.28: one Haiku turn with a Sonnet advisor, and three Haiku resume pairs). The 0.156.1 codex came from `npm install --prefix <scratch> @openai/codex@0.156.1`, the 2.1.281 claude from `npm pack @anthropic-ai/claude-code-darwin-arm64@2.1.281` (the platform package holds the bare binary), so neither global install was touched.

### Live suite

23/23 on claude 2.1.283 + codex 0.157.1 (7 codex, 16 claude and driver cases). The suite never sets `SpawnSpec.agent_version`, so it does not exercise the harness's drift warning; that check now compares whole version tokens (`version_matches_pin`), because a substring test would pass codex 0.157.10 against the 0.157.1 pin. The claude and driver cases ran a second time on their own (16/16), because the advisor probe below left `advisorModel` in the user's settings while the first run was still going, and a claude spawned in that window inherited it. `codex_turn_summary_setting_is_applied` saw one reasoning-summary delta.

### Codex 0.156.1 → 0.157.1: the generated schema

`codex app-server generate-ts --experimental` and `generate-json-schema` on both binaries. The diff is purely additive. New client requests `account/gatewayOAuth/login|read|cancel` and notification `account/gatewayOAuth/changed {authUrl, providerId, status: notReady|started|succeeded|failed, error}`, with `InitializeCapabilities.explicitGatewayOauth`. New optional or nullable fields: `McpResourceReadParams.target {connectorId, linkId}`, `McpServerStatus.httpOrigin`, `PluginSummary.extensions` (entrypoints, icons, quick actions, search providers, settings), `ThreadItemEntry.startedAtMs|completedAtMs` (`thread/items/list`), `ThreadRealtimeStartParams.backendReasoningStatus`. Nothing was removed or renamed. Every method literal in `codex.rs` is still in the unions except three that were already absent from 0.156.1 and are fallbacks: `turn/failed` (the legacy arm, Pass 31), `thread/rollback` (the rewind fallback after any `thread/revert` failure; it is gone from the schema since 0.156.1, so on current binaries that fallback can only fail, and the revert's own error is the one reported) and `item/plan` (a default item id, not a method).

### Claude 2.1.281 → 2.1.283: the SDK schema text

Mostly minifier churn. Substantive changes: `set_max_thinking_tokens` now tells an omitted `max_thinking_tokens` (budget unchanged, for a display-only change) from `null` (reset to the session default); the driver always sends a number (31999 or 0), so it is unaffected. `plugin_errors` is public now, and an entry for a `--plugin-dir` that did not load carries its `path`. New `@internal` fields that reach no mapped frame: a per-send frame timing breakdown, a usage-limit grace signal, an `external_metadata` `artifacts` patch, and `thinking.display` on stream events (live: the `stream_event` wrapper carries `thinking_display: "updates"` on `message_start` and thinking blocks). New settings: `availableModels` prefix matching, `blockedModels` and a match mode. New tool parameters: an attached-machine target and a `taskId` for "the result that moved the command to the background".

### Claude: `--resume` keeps the session id

2.1.283's `system/init` after `--resume <id>` carried the resumed id in all three probes, including one whose session was created with `--session-id`. The Quirks note above said a resume forks a new id; it now says the id comes from `system/init`, which is where the driver already takes it.

### Claude: the empty `result` after a resume (Pass 32), explained

It is not every resume. A clean resume (the previous process finished its turn and exited) answered the first send with one normal turn, twice. It reproduces when the previous process was SIGTERMed while a `run_in_background` Bash was running: the resumed process answers the first send with `system/init`, then a `result` with `num_turns: 0`, `duration_ms: 25`, `duration_api_ms: 0`, `stop_reason: null`, `usage.iterations: []` and the previous `total_cost_usd`, then a second `system/init` and the real turn. The cause is in the on-disk transcript: at resume the CLI finds the background shell has no completion record and queues its own user message, `<task-notification>…<status>stopped</status><summary>Background shell command didn't finish before the previous session ended</summary>…`. The first send drains that notification as a turn without an API call, which is the empty result. The notification never reaches stdout, like the other queue-injected messages (Pass 31). The model sees it in the next turn's context, so after a daemon restart a claude agent learns its background shell died from the CLI too, before chimaera's pick-up message. Only Bash was probed; Monitors were not. Not adopted: the driver still maps the empty result to an empty completed turn before the real one.

### Claude: the advisor server tool (observed, not adopted)

- **Enabling it.** `--advisor <model>`, the `advisorModel` setting, `apply_flag_settings {advisorModel: "sonnet"}` (`null` clears it; live), or `/advisor [fable|opus|sonnet|off]` ("Let Claude consult a stronger model at key moments", in the `initialize` catalog). **`/advisor <model>` sent as a stream-json message persists `advisorModel` to the user's `~/.claude/settings.json`**, as the TUI does, and so changes every Claude Code session on the machine (it did during this pass). Probe it only against a throwaway HOME. `get_settings.applied.advisor` names the resolved model (`sonnet` → `claude-sonnet-5`, `opus` → `claude-opus-5-5`, `null` when none); neither `initialize` nor `system/init` carries it. A feature flag gates it (or `CLAUDE_CODE_ENABLE_EXPERIMENTAL_ADVISOR_TOOL`), `CLAUDE_CODE_DISABLE_ADVISOR_TOOL` turns it off, and the advisor must rank at least as high as the working model (`advisor_rank` in the CLI's model catalog). A bad pairing is `api_error: "advisor_incompatible"`.
- **Wire** (live; Haiku with a Sonnet advisor, `--include-partial-messages`). `content_block_start {type: "server_tool_use", id: "srvtoolu_…", name: "advisor", input: {}}` and its per-block assistant frame; then about 38 s with nothing but one `ping` stream event; then `content_block_start {type: "advisor_tool_result", tool_use_id, content: {type: "advisor_result", text}}`, with the whole advice in the start event and no deltas, and its per-block assistant frame. The model then continues in the same API response (same `request_id`). The frames carry no advisor model, but the on-disk transcript entries do (`advisorModel: "claude-sonnet-5"`). `result.usage.iterations` lists the advisor's call as `{type: "advisor_message", model, input_tokens, output_tokens}` and `modelUsage` bills its model separately: $0.125 of the turn's $0.151, because the advisor reads the whole context (45k input tokens here). Other result contents, from the schema and the binary: `advisor_redacted_result`, `advisor_tool_result_error {error_code}`, and a refusal (`stop_reason: "refusal"`).
- **What the TUI shows.** An "Advising using <model>" row with a spinner. When it resolves: "Advisor has reviewed the conversation and will apply the feedback" (the advice text only in verbose or transcript mode), "Advisor unavailable (<code>)", or "Advisor declined to advise on this request".
- **Chimaera today** drops both blocks: the assistant content loop maps `text`, `thinking` and `tool_use` only. The chat shows nothing while the advisor works and never shows the advice. Supporting it is a follow-up.

### Gate (Pass 33)

`just chat-smoke` 23/23 as above. No driver mapping changed: the pins moved (`TESTED_CLAUDE_VERSION = "2.1.283"`, `TESTED_CODEX_VERSION = "0.157.1"`), the harness's drift check matches whole version tokens (hermetic `driver::tests::version_pin_matches_whole_tokens_only`, plus the existing `version_drift_is_nonfatal_and_never_reaches_the_stream`), and the resume-id notes were corrected.

## Pass 34 (2026-09-25 — codex 0.157.1 generated schema + binary + one live probe): server requests without a handler. ADOPTED.

The codex driver built a command-approval card for every server→client request it did not special-case. After `item/tool/requestUserInput`, `mcpServer/elicitation/request` and `item/permissions/requestApproval`, `on_server_request` matched only `item/fileChange/requestApproval` by name. Its `_` arm turned anything else into an Allow/Deny card titled from `command` (or "codex action") and answered with `{decision: …}`. Any request whose params carried `networkApprovalContext.host` became a network card, whatever its method. Sources: the 0.157.1 generated schema (`generate-ts --experimental`, `ServerRequest.ts` and the params/response types), the 0.157.1 binary's strings, and one live probe (two tiny turns on the ChatGPT plan). Pass 33 is the 2.1.283/0.157.1 drift check.

### The 0.157.1 `ServerRequest` union

| method | params → response | when codex sends it | driver |
|---|---|---|---|
| `item/commandExecution/requestApproval` | `{kind: command\|writeStdin, threadId, turnId, itemId, command?, cwd?, commandActions?, networkApprovalContext?, proposedExecpolicyAmendment?, proposedNetworkPolicyAmendments?, availableDecisions?, …}` → `{decision}` | shell, stdin and network approvals | card (unchanged; now matched by name) |
| `item/fileChange/requestApproval` | → `{decision}` | patch approvals | card (unchanged) |
| `item/tool/requestUserInput` | → `{answers}` | model questions | question card (unchanged) |
| `mcpServer/elicitation/request` | → `{action, content?}` | MCP tool approvals and forms | card (unchanged) |
| `item/permissions/requestApproval` | → `{permissions, scope}` | extra sandbox permissions | card (unchanged) |
| `currentTime/read` | `{threadId}` → `{currentTimeAt}` (whole Unix seconds) | the client's clock for the `current_time_reminder` feature (`codex features list`: under development, off) | **answered from the daemon's clock** |
| `item/tool/call` | `{threadId, turnId, callId, namespace, tool, arguments}` → `{contentItems, success}` | a client-registered dynamic tool; chimaera registers none | **refused** |
| `account/chatgptAuthTokens/refresh` | `{reason, previousAccountId?}` → tokens | externally managed ChatGPT auth; chimaera leaves auth to the CLI | **refused** |
| `attestation/generate` | `{}` → `{token}` | only after `initialize.capabilities.requestAttestation`, which chimaera does not declare | **refused** |
| `execCommandApproval`, `applyPatchApproval` (v1) | `{conversationId, callId, command: string[], cwd, parsedCmd, …}` / `{conversationId, callId, fileChanges, grantRoot}` → `{decision: ReviewDecision}` | v1-API conversations only; chimaera opens v2 threads | **refused** |

The legacy v1 approvals do not share the v2 shapes. `ReviewDecision` is `"approved" | "approved_for_session" | {denied: {rejection}} | "abort" | "timed_out" | {approved_execpolicy_amendment: …} | …`; the v2 card's `"accept"`/`"decline"` would not deserialize, so they get no card. `currentTime/read`, `item/tool/call`, `account/chatgptAuthTokens/refresh` and `attestation/generate` were already in the 0.156.1 union.

### When `currentTime/read` fires (not reproduced)

The binary has `app-server/src/current_time.rs`, `core/src/tools/handlers/current_time.rs`, the messages "current-time request failed: code= message=", "current-time request was canceled" and "current-time request timed out after …s", and a `nonfatal_clock_read_errors` feature beside `current_time_reminder`. So the app-server times the request out itself, and it logs an error reply as a failure. Live, 0.157.1 with `-c features.current_time_reminder=true` (the app-server warned "Under-development features enabled"): two turns, and no `currentTime/read` arrived. The trigger is unmined, so the answer shape is pinned by the schema alone.

### ADOPTED

- `currentTime/read` is answered at once: `{currentTimeAt: <SystemTime::now() as whole Unix seconds>}`, or a `-32603` error if the clock reads before the epoch. It shows nothing to the user.
- `item/commandExecution/requestApproval` is an explicit arm (the network variant is its `networkApprovalContext.host` guard). `item/fileChange/requestApproval` stays explicit. Every other method gets `{id, error: {code: -32601, message: "chimaera does not handle <method>"}}` (-32601 is the app-server's own "Method not found" code), plus one `Notice` and one daemon `warn` per method per session. What codex does with the error is its own error path (for `currentTime/read` the binary logs "current-time request failed: code=… message=…"); no refused method was observed live, since none fires for chimaera's thread setup.
- A server request that arrives while the handshake awaits a response (initialize, thread open, `config/read`, `skills/list`, a revert) used to be dropped, never answered. `HandshakeSideband` now keeps them (in order, up to 16) and replays each through the mapper after the handshake, the way the Remote Control status already was, so it gets a card, an answer or a refusal. None was observed there live; this closes the gap in the same bug class.
- Symmetry with claude. `claude.rs` parks an unhandled `control_request` on purpose: the CLI settles it at its own deadline, or another attached client does, and an error reply could break flows that rely on that. A codex JSON-RPC request has no other settler, so parking it would only stall the agent until the app-server's timeout, where it has one. What both drivers share: never a card, a Notice and a daemon `warn` once per kind, and the caps `UNHANDLED_REQUESTS_CAP` (64 names remembered) and `UNHANDLED_REQUEST_NAME_MAX` (80 chars in a notice or reply), both in `model.rs`. Claude's notice now caps the subtype name too; before, only the set was bounded.

### Gate (Pass 34)

Hermetic: `current_time_read_is_answered_from_the_clock`; `handshake_sideband_keeps_server_requests_for_replay`; `unhandled_server_requests_are_refused_not_carded` (the four non-approval methods, both v1 approvals, and an unknown method carrying `networkApprovalContext`: each gets exactly one `-32601` reply naming the method, no card, one Notice, and none on a repeat); `unhandled_server_request_notices_are_bounded` and claude's `unknown_control_subtype_notices_are_bounded` (a long name is capped, the set stops at the cap, requests are still refused or parked past it). The existing approval, elicitation, permissions and question tests pin the arms that did not change. Live: `just chat-smoke` 24/24 on claude 2.1.283 + codex 0.157.1, including the new `driver_stack_end_to_end_against_real_codex`. Every other codex case drives the raw `CodexChat` client, so until this case the suite never ran `CodexMapper` against real frames; it pins that an ordinary turn raises no card and no unhandled-request notice, and that Init, the resume index and replay work through the driver.

## Pass 35 (2026-09-25 — live probes codex 0.153.0 + claude 2.1.259): agent-side plugin, skill and hook state for the Plugins tab. ADOPTED (daemon `agent_probe.rs`, not a driver).

These are read by a SHORT-LIVED `codex app-server` the daemon opens for the Plugins tab (initialize → `initialized` → requests; no thread, no model call), and by claude's plugin CLI. No driver changed.

#### Codex

- **`skills/list {cwds:[cwd], forceReload}`** → `{data:[{cwd, skills:[SkillMetadata], errors:[{path, message}]}]}`. `SkillMetadata`: `name`, `description`, `shortDescription?`, `interface?`, `path`, `scope: user|repo|system|admin`, `enabled`, `dependencies?`, **`pluginId?`** (owning plugin id, e.g. `mycelium@mycelium`). Plugin skills are namespaced (`mycelium:core`). After `codex plugin marketplace add <local path|owner/repo>` + `codex plugin add mycelium@mycelium` the ten `mycelium:*` skills list with `scope: "user"`, `enabled: true`, `pluginId: "mycelium@mycelium"`.
- **`hooks/list {cwds:[cwd]}`** → `{data:[{cwd, hooks:[HookMetadata], warnings:[string], errors:[{path, message}]}]}`. `HookMetadata`: `key` (e.g. `mycelium@mycelium:hooks/hooks.json:post_tool_use:0:1` — `<source>:<event_snake>:<group>:<hook>`), `eventName` (camelCase: `preToolUse`, `postToolUse`, `sessionStart`, `stop`, …), `matcher?`, `source` (`system|user|project|mdm|sessionFlags|plugin|…`), `sourcePath`, `pluginId?`, `currentHash` (`sha256:…`), `trustStatus: managed|untrusted|trusted|modified`, `enabled`, `timeoutSec`, `statusMessage?`, `isManaged`, `displayOrder`. There is NO command field — the daemon reads the command from `sourcePath`'s hooks.json by the key's `<event>:<group>:<hook>` suffix (event → PascalCase section).
- **Trust is `[hooks.state."<key>"] trusted_hash = "<currentHash>"` in config.toml** (the record `/hooks` writes). **`config/batchWrite {edits:[{keyPath, value, mergeStrategy: replace|upsert}], filePath?, expectedVersion?, reloadUserConfig}`** → `{status:"ok", version, filePath, overriddenMetadata}`. Verified against a throwaway `CODEX_HOME`: `{keyPath:"hooks.state", mergeStrategy:"upsert", value:{"<key>":{"trusted_hash":"<hash>"}}}` MERGES — an unrelated pre-existing `[hooks.state."…"]` record survived — and the next `hooks/list` reports the hooks `trusted`. `replace` would drop every other trust record; never use it there.
- `plugin/list`, `plugin/installed`, `plugin/install`, `marketplace/*` exist in the 0.153 schema but are NOT used: a plugin's install state is read from `pluginId` on its skills and hooks.

#### Claude

- `claude plugin list --json` → `[{id, version, scope, enabled, installPath, installedAt, lastUpdated}]`; `--available` adds `{installed:[…], available:[{pluginId, name, description, marketplaceName, source}]}` (291 entries on this host). `claude plugin details <id>` is human text (component inventory + "Always-on: ~N tok"); only the totals are read, leniently.
- The **Stop hook input carries `last_assistant_message`** (2.1.259 binary: `{…, hook_event_name:"Stop", stop_hook_active, last_assistant_message, background_tasks, session_crons}`; SubagentStop adds `agent_id`, `agent_transcript_path`, `agent_type`). ADOPTED as a claude-TUI Timeline episode's result line.

- **Codex TUI takes the chimaera MCP server by `-c` too** (0.153.0, live): a TUI spawned with `-c mcp_servers.chimaera.url="…"`, `-c mcp_servers.chimaera.bearer_token_env_var="CHIMAERA_MCP_KEY"` (key in the PTY env, never argv) and per-tool `-c mcp_servers.chimaera.tools.<t>.approval_mode="approve"` starts cleanly and its `/mcp` lists `chimaera: connected (5 tools)` (3 linked-terminal + 2 notes). ADOPTED for codex TUIs **only while a plugin with tools is active in the workspace** (`launcher::codex_tui_mcp_args`); with none on, the argv is unchanged. Live turn: `read_notes` (pre-approved) ran with no prompt and returned the quoted note, while `list_terminals` (not pre-approved) raised the TUI's `Allow the chimaera MCP server to run tool "list_terminals"?` prompt (Allow / Allow for this session / Always allow / Cancel) — so `approval_mode="approve"` IS honored by the TUI. A codex chat *worker* with Agent notes on called `post_note` with no elicitation surfacing (the driver's `mcp_auto_approve` answered it).

#### Gate (Pass 35)

Hermetic: `agent_probe` tests (details totals, hook command summary, SKILL.md frontmatter), `plugins` route/MCP-gate/notes tests, `codex_tui_mcp_args_pre_approve_only_plugin_tools`, and the `agent_view` fixtures pinning the plugin-free worker view. Live: the throwaway-`CODEX_HOME` trust probe above; the rest in the PR's live verification.

## Pass 36 (2026-09-26 — one live claude 2.1.283 turn through the daemon): the whole command rides `tool_call`. ADOPTED.

An execute `ToolCall` (claude `Bash`/`PowerShell`, codex command executions) now carries the additive `command: Option<String>` — the tool's full command text, clipped to 8 KiB head+tail (`clip_command`). The `title` stays the ~120-char label it was, and the live turn showed why that is not enough for clients that scan the command: claude prefixes every Bash call with `cd "<absolute cwd>" && …`, which alone overflows the title, so the files a script wrote (`out/summary.csv`) never appeared in it. `None` is skipped on serialization, so every other tool and every old journal is byte-identical (`event_serde_round_trips_with_stable_tags` pins it). Consumer today: the web UI's turn-end block (`collectTurnArtifacts` scans `command ?? title`).

## Pass 37 (2026-09-26 — daemon-side, no CLI wire change; one live turn each on claude 2.1.283 and codex 0.157.1): a sent image's saved copy rides the echo. ADOPTED.

`ContentBlock::Image` gains an additive `path: Option<String>` and `UserMessage` an additive `attachment_paths: Vec<String>`. The daemon's `/ws/chat` ingress (`upload::save_send_images`) saves each image of a `Send` into the session's upload landing pad and stamps `path` (a client-supplied value is always discarded first; `validate_ingress` bounds it at `COMMAND_PATH_MAX` for programmatic callers). Both drivers copy the stamped paths into the echo through the shared `model::image_paths` and never hand `path` to the agent: claude's stream-json `image` block and codex's `data:` URL input are byte-identical to before (pinned by `send_echo_carries_saved_image_paths_but_the_cli_gets_only_pixels` and `idle_send_starts_turn_with_images_and_native_skills`). `None` / empty is skipped on serialization, so old clients' frames and old journals are unchanged (`saved_image_paths_are_additive_on_both_wire_directions`). `attachment_paths` can be shorter than `attachments` (a failed save; Remote Control and transcript-seeded messages carry none). Live: one image + "reply with one word: the background color" per agent through the isolated daemon — claude answered "Blue", codex "Red", and both bubbles showed the saved copy. Consumer: the web UI's `AttachmentStrip`.

## Pass 38 (2026-09-28 — live probes claude 2.1.283 + codex 0.157.1): a message sent mid-turn is read at the agent's next step. ADOPTED.

The maintainer noticed that Claude Code reads queued messages inside a running turn and has a "send now". Both CLIs were probed directly (a Haiku stream-json client and a raw `codex app-server` client, a `sleep` tool call with two messages sent during it), and both official clients turned out to read a mid-turn message at the agent's next step, several together. Chimaera held Claude's until the turn ended (Pass 13) and queued Codex's for the next turn (Pass 21). Maintainer decision: **both agents read a mid-turn send at the next step; ⌥↩ sends one for after the turn; every waiting bubble has Send now and ✕.**

#### Claude 2.1.283

- **`system/init` advertises `capabilities`** — this build: `interrupt_receipt_v1`, `interrupt_cancel_queued_v1`, `msg_lifecycle_v1`, `mcp_read_resource_v1`, `mcp_tool_ui_meta_v1`. Init is re-sent at every turn start.
- **A stdin `user` frame may carry `priority: "now" | "next" | "later"`** (zod `G(["now","next","later"]).optional()` on the SDK user message). Absent = `"next"` for stdin (the enqueue default `priority ?? "next"`).
- **`next` is read mid-turn.** Two messages written during `sleep 8` got `command_lifecycle queued` at once and `started` — both, back to back — the moment the tool result landed. The agent answered "DONE BANANA CHERRY" in the SAME turn: one `result`, `user_message_uuids: [A, B, C]`.
- **`later` waits for the turn**, then every waiting message starts together as ONE turn: `started` B, C right after A's `result` and before the next `system/init`; the new turn's frames carry `user_message_uuid: C`, `user_message_uuids: [B, C]`.
- **`{type:"command_lifecycle", command_uuid, state}`** is emitted on stdout with no opt-in. States: `queued | started | completed | cancelled | discarded | refused`. For a stdin frame with a `uuid`, `started` is exactly the moment the model reads it. A folded message emits `completed` BEFORE its turn's `result`, a turn opener AFTER it. A message consumed by an aborted turn reports `cancelled` after `started` — it was read; do not re-send.
- **`interrupt` keeps the queue.** Its answer is `{still_queued: [B, C]}`. The aborted turn's result is `error_during_execution`, `terminal_reason: aborted_tools`, then A `cancelled`, then B and C `started` together as the next turn. This matches Pass 14's policy natively. `cancel_queued: true` would sweep them instead; unused.
- **`cancel_async_message {message_uuid}`** withdraws a queued message: `command_lifecycle cancelled` lands first, then `{cancelled: true}`. After the agent took it, the answer is `{cancelled: false}`.
- **`priority: "now"`.**
  - Sent 0.5 s into a `sleep`, it aborted the tool at once (`terminal_reason: aborted_tools`, an empty `result`) and ran as a fresh turn.
  - Sent after the Bash turned into a task (`task_started`), it waited for the command to finish instead of backgrounding it. The other queued message then folded into the NEW turn rather than riding with it.
  - Re-sending a queued message under its own `uuid` with `"now"` (after `cancel_async_message`) is silently dropped as a duplicate. There is no promote-in-place control request.
  - **So Chimaera's Send now is an interrupt.** It is predictable, it batches, and it is the CLI's own first send-now semantics ("interrupts the current turn and sends all queued messages at once").
- The changelog confirms the design: "Added a send-now key (ctrl+enter, or ctrl+x ctrl+s) that interrupts the current turn and sends all queued messages at once; sent and queued messages show in gray until the model receives them", later "Changed send now … to move running tools to the background instead of cancelling the turn".
- Not adopted:
  - `system/turn_preempted`: needs `rapidFollowupPreempt` on initialize; explicit `now`/`later` never produce it.
  - `user_message_uuid(s)` on assistant frames and results.
  - `background_tasks` before an interrupt.

#### Codex 0.157.1

- **Steering is the default everywhere.**
  - `codex features list` → `steer removed true`.
  - The TUI tip reads "Press {composer.queue} to queue a message when a task is running; otherwise it sends immediately".
  - The desktop app's `followUpQueueMode: queue|steer` defaults to `steer` (the VS Code extension defaults to `queue`), and its queued rows have "Send now".
- **`turn/steer` answers at once** (`{turnId}`); that is acceptance, not reading. The steer's **`userMessage` item (`item/started`/`item/completed`, `clientId` = our `clientUserMessageId`) lands at the next step**: two steers sent 0.3 s into a `sleep 8` both appeared right after its `commandExecution` completed, and the reply was "DONE BANANA CHERRY" in the same turn.
- **An interrupt DROPS accepted-but-unread steers.** `turn/completed {status: interrupted}` arrives with no item and no signal for them, and nothing runs them. The Codex TUI re-submits them itself ("Model interrupted to submit steer instructions").
  - Re-driving them as a fresh `turn/start` (+ a steer in its start window) delivered each exactly once, with no duplicate of the dropped ones.
  - A steer sent right after `turn/started` still waited for the next step, which is why Chimaera merges re-driven messages into ONE `turn/start` input.
  - The interrupted `commandExecution` keeps running and completes later, inside the next turn.
- **An experimental server-side queue exists**: `thread/queue/{add,list,update,delete,reorder,start}` plus `thread/queue/changed`, and a `codex queue` CLI. Not adopted: this pass's FIFO keeps queueing client-side as before.

#### Chimaera mapping

- **Wire (additive, `tests/wire_contract.rs`):**
  - `AgentCommand::SendAfterTurn{blocks}` / `{type:"send_after_turn"}`
  - `AgentCommand::SendNow{id}` / `{type:"send_now"}`
  - `UserMessage.after_turn` (only with `queued`)
  - `SteerQueued` stays accepted for old clients.
- **claude**:
  - With `msg_lifecycle_v1` on the latest init, a mid-turn send is written at once with `priority: "next"` (`"later"` for `SendAfterTurn`) and waits in `awaiting_read`.
  - `command_lifecycle started` resolves it `sent`. Mid-turn it gets no `Checkpoint`. As a turn opener it gets a `Checkpoint` anchored after the finished turn.
  - `cancelled` (never started) → `Cancelled` only while our own `cancel_async_message` for it is in flight (the frame lands before the answer). A cancel we did not ask for — the CLI sweeping its queue — is `dropped`, never a silent vanish. `discarded`/`refused` → `dropped`. Teardown drops what was never read.
  - A turn opener's `started` sets `turn_starting` until that turn's first frame. Model latency makes this gap seconds long, right after Send now especially, and a send inside it waits instead of opening a turn of its own (codex's `turn_pending`). The fallback's flush sets it too.
  - Backstop for a `started` that never arrives: a `result`'s `user_message_uuids` resolves any listed message still waiting.
  - ✕ → `cancel_async_message`. Send now → interrupt, including in the `turn_starting` gap.
  - A send made before the first init is held and handed over when init advertises the queue. A CLI without the capability keeps Pass 13's hold-until-flush, whose flushed messages now take their `Checkpoint` at the flush.
- **codex**:
  - A mid-turn send steers at once (in the `turn/start` window: once `turn/started` lands).
  - The RPC answer parks it in `unread_steers`; its `userMessage` item resolves it `sent`.
  - Every turn end moves unread steers to `deferred_steer_redrives`. `start_next_queued` now opens the next turn with ALL deferred messages merged into one `turn/start` input, in request order: the first message is the turn and the rewind boundary, and each resolves `sent`.
  - A late steer ack after its turn ended re-drives too, unless the item already arrived (`read_before_answer`).
  - A steer the running turn refuses without a turn-id mismatch is deferred to the next turn, never dropped. That covers "no active turn to steer" arriving before `turn/completed`, and "cannot steer a compact/review turn" (`activeTurnNotSteerable`). So does a second refusal after the one turn-id retry.
  - That codex also drops unread steers at a NORMAL completion is inferred from its loop (pending input feeds another round before a turn completes) and from the interrupt probe, not observed. If a later codex carried leftover input into its next turn, re-driving it would deliver it twice. Re-probe on a version bump.
  - `SendAfterTurn` → the next-run FIFO (one per turn, as Pass 21).
  - Send now → `turn/interrupt`; an after-turn entry joins the re-driven batch.
  - ✕ on a steered message is a Notice (it can't be withdrawn).
  - Decline feedback (`dispatch_input`) also rides `turn/steer`, but it has no bubble (its echo has no id). Its ack stays final, as before: it is never parked as unread or re-driven, so a Stop right after a deny-with-feedback does not start a new turn. A refusal while the turn runs is an Error notice.
- **UI**:
  - Plain Enter reads at the next step. ⌥↩ / Alt+Enter sends after the turn (⇧⌘↩ is Zoom Pane).
  - Captions read "next step" / "after this turn". Send now and ✕ are on every waiting bubble.
  - A block resolved `sent` while a turn runs is `midTurn`, and the turn-end artifact scan looks past it.
- **Server:**
  - Rewind (`find_fork_cut`) now tombstones EVERY queued echo before the cut whose delivery is not also before it: a whole batch that opened the cut turn, and messages still waiting.
  - The "checkpoint right after its own echo" shortcut matches the echo's id. Id-less pre-upgrade echoes still count as their checkpoint's own.
  - The Timeline (`episodes.rs`) no longer titles the next turn with a message read mid-turn.

#### Gate (Pass 38)

- **Hermetic tests:**
  - claude: `native_queue_*`, `held_sends_hand_over_when_init_advertises_the_queue`, and the updated `send_command_emits_user_message_checkpoint_and_turn_start`.
  - codex: `mid_turn_send_steers_and_resolves_when_read`, `unread_steers_reopen_the_next_turn_together`, `send_now_interrupts_and_the_waiting_messages_open_the_next_turn`, `late_ack_for_an_unread_steer_redrives_it_first`, and the updated Pass 21 cases.
  - `send_after_turn_and_send_now_commands_are_additive`, and the store's mid-turn artifact test.
- **Live, isolated daemon:**
  - claude (Haiku): two messages read after `sleep 15` inside the turn; Send now stopped a 40 s command and the message ran next; ⌥↩ LIME ran after the turn; ✕ withdrew PLUM, which never reached the agent; reload replayed identically.
  - codex (gpt-6-astra): two steers read after a 30 s command, same turn; ⌥↩ LIME opened the next turn; Send now re-drove the dropped steer as the next turn ("FINISHED PAPAYA").

## Pass 39 (2026-09-30 — live probes claude 2.1.284 + codex 0.157.1): agent communication's carriers. ADOPTED.

The Agent notes plugin became built-in agent communication (plan `docs/design/agent-communication-plan.md`): a message from another agent must reach a working agent at its next step and must never start a turn the user's wake policy didn't allow. These are the wire facts that choice rests on.

#### Claude 2.1.284

- **A PostToolUse hook's `additionalContext` reaches the model mid-turn under `-p` stream-json** (a raw Haiku stream-json client, a command hook answering `{"hookSpecificOutput":{"hookEventName":"PostToolUse","additionalContext":"[message #7 …] > The secret word is PAPAYA."}}` after `echo hello`): the agent answered with the word in the same turn. Nothing on stdout records the context (no `hook_response` frame for PostToolUse), so the daemon journals its own `AgentMessage` to show it. Through chimaera's `type: http` hooks the same held live: a message sent while a claude chat ran a 75 s command was read at the tool's end (MANGO), same turn.
- **Why claude isn't sent a "join the turn or nothing" message:** a stdin frame with `priority: "next"` that misses its turn runs as the next turn (Pass 38), and `cancel_async_message` can lose that race. `SendIfRunning` therefore settles `Dropped` at once in the claude driver; the daemon reaches claude through hooks.
- **Claude Code has its own `ListAgents` / `SendMessage` (deferred tools, machine-wide peer sessions).** Asked to "use the chimaera list_agents tool", haiku ran `ToolSearch select:ListAgents,SendMessage` and listed the user's OTHER Claude sessions on the machine. Chimaera's tools are named `workspace_agents` / `message_agent` to stay clear of that match, and the MCP paragraph says the harness's own agent tools never reach the workspace's agents; asked in plain words afterwards, haiku searched `select:mcp__chimaera__workspace_agents` and `…message_agent` itself. Replying to a delivered message it still reached for the native `SendMessage` while the header only said "Reply with message_agent"; with the header naming `mcp__chimaera__message_agent — not SendMessage` (and the hook's lead line too) it tool-searched and used chimaera's tool.
- **`ListAgents` / `SendMessage` fire PostToolUse like any tool** (a `claude -p` probe with command hooks logging stdin): `tool_name` is `"ListAgents"` (`tool_input: {}`, `tool_response.listing` the text) or `"SendMessage"` (`tool_input: {to, summary, message}`; `to` may carry a ListAgents row's ` [ref]`). A send nobody took is NOT a tool failure: PostToolUse fires with `tool_response: {success: false, message: "No agent named '…' is reachable.\nUse ListAgents to see everyone you can message.", display}` (PostToolUseFailure, which also takes `additionalContext`, doesn't fire). Every claude process — chimaera's agents included, `-p` too — is a peer in the machine-wide list under its own Claude title, so one chimaera claude agent CAN reach another through `SendMessage`, outside the workspace. Chimaera neither denies these tools (the maintainer's call) nor intercepts them: a mix-up fails harmlessly (a send to a workspace agent's id or name finds no Claude session), and the prompt carries the distinction — the tool names, the instructions line, the reply tool named in every header. Asked in plain words, sonnet and opus used `workspace_agents` / `read_agent` / `message_agent` unprompted; only haiku ever reached for the built-ins.

#### Codex 0.157.1

- **`turn/steer` with no active turn is refused**, and a steer the turn never read is dropped at turn end (Pass 38). For `SendIfRunning` the driver turns both into `UserMessageUpdate{Dropped}` and never re-drives it into a `turn/start` (`agent_steers`); the user's Send now on such a message still delivers it.
- **`mcpToolCall` items carry `arguments`** (generated schema: `{type:"mcpToolCall", server, tool, status, arguments, …}`): the driver names a comms call's target in its title (`chimaera.message_agent → s-…`).
- **Codex's auto-review rows** ("auto review · chimaera · message_agent", twice) appear on a pre-approved chimaera MCP call in chat; the call proceeds.

#### Gate (Pass 39)

- **Hermetic:** codex `agent_message_steers_the_running_turn_under_its_own_key`, `agent_message_with_no_running_turn_settles_dropped`, `agent_message_that_misses_its_turn_is_dropped_not_redriven`, `a_refused_agent_steer_is_dropped`, `send_now_on_an_agent_message_delivers_it`, `a_chimaera_message_call_names_its_recipient`; claude `send_if_running_settles_dropped_without_writing`; `keyed_sends_pair_by_key_never_by_position`; `tests/manager.rs` `annotate_journals_a_daemon_event_in_seq_order`; the server's `tests/comms.rs`.
- **Live chat-smoke:** 26/26, including the new `driver_codex_send_if_running_joins_the_turn_or_drops` (idle → `Dropped`, no turn; mid-`sleep 8` → queued echo under the caller's key, `Sent`, the word in the reply).
- **Live, isolated daemon:** a haiku chat asked a codex chat a question with `expect_reply`; the wake request, the UI's Wake, codex's `reply_to` answer waking the asker; KIWI steered into a running codex turn (queued → `sent`, same turn); an auto-mode claude Mastermind's direction to codex and codex's report waking it.

## Pass 40 (2026-09-30 — live inventory probes, Claude 2.1.284 and Codex 0.157.1): Extensions connections. ADOPTED (daemon probes, no driver change).

- `claude mcp list` reports `name: endpoint - status`. This installed version emits `✔ Connected` and **`! Needs authentication`** (not the warning glyph). Keep unrecognized statuses unknown and discard endpoints before serialization.
- `codex mcp list --json` reports configured MCP servers with `name`, `enabled`, `auth_status` and transport details. A configured server with unsupported auth is not proof of a live connection. The inventory exposes no transport details.
- A short-lived `codex app-server`, initialized as for Pass 35, answers `app/installed {forceRefresh:true}` with `{apps:[{id,runtimeName,enabled,callable}]}`. The generated 0.157.1 schema and a live request agree. `callable` means effective availability to Codex; it must not be relabeled as authentication status.
- Both installed CLIs advertise `mcp login --no-browser <name>`; Codex 0.158.0 was also checked. Local MCP flows accept the complete browser callback URL on stdin. Real local OAuth fixture probes exposed an additional Claude requirement: **both stdin and stdout must be TTYs**. Piped stdin is refused; a TTY only on stdin prints the link but never offers or reads the pasted callback. An internal raw PTY on all streams prints `Or paste the redirect URL here:` and consumes a URL followed by CR. Its URL may use an OSC hyperlink envelope. Codex accepts ordinary pipes and LF. The daemon was exercised with both installed CLIs through authorization-link generation, pasted callbacks reaching a fixture token endpoint's `invalid_grant`, and cancellation/retry. No real-provider credential was created. Claude's help explicitly includes claude.ai connectors. A live hosted bioRxiv attempt printed `Visit this URL to authorize:` followed by an HTTPS claude.ai `/api/organizations/.../mcp/start-auth/...` URL, then **exited 0 immediately**. No provider authorization had occurred. Following that URL for a custom bioRxiv entry produced Claude's `mcp_registration_failed` page. Claude's own settings reported a server connection/configuration issue for that entry; the directory's public bioRxiv connector requires no sign-in. Thus the hosted CLI status is not proof that OAuth is the appropriate next action. Hosted setup now opens Claude's connector settings without invoking `mcp login`; the dialog waits for an explicit check and only marks success after the agent reports connected. Never map a login process exit alone to successful authentication. The daemon cannot observe browser error pages; the UI must keep the provider's settings available for recovery.
- Sign-in jobs are workspace-scoped, in-memory, bounded and cancellable. The agent owns OAuth and credentials. No workbench terminal session is created. Account login is separate.

Verification: the isolated daemon returned 12 Claude connections and 16 Codex connections/apps; the UI displayed both inventories. No model turn was needed. Hermetic route tests cover workspace context, redaction, caching, literal arguments, Claude/Codex callback completion, cancellation/retry, provider failure and hosted completion verification. A user-driven test exposed a missing JSON content type (415); the frontend regression test now pins that transport requirement. The corrected hosted path was exercised against the real Claude account: the dialog opened connector settings, and Check connection kept the failing custom entry unconnected with recovery guidance. A real new-provider authorization has not been completed; successful authorization tests use CLI fixtures.

## Pass 41 (2026-10-01 — live probes, codex 0.157.1): a resumed thread keeps its opening instructions; `thread/inject_items` reaches it. ADOPTED.

A cluster workspace job tells its agents which job they are in, on which node, until when, and the cluster's rules for agents. Claude gets that through the hook carrier. For codex the text rode `-c developer_instructions` on the app-server's argv, which anyone on a shared compute node can read with `ps`. These probes asked where else it can go, and found that the argv seam was also stale after a resume.

- **Codex fixes a thread's developer instructions at its first turn, for good.** They are recorded once in the rollout as a `developer` message. A thread spawned with `-c developer_instructions="… ZEBRA"` and opened with `thread/start {developerInstructions: "… OTTER"}` answered OTTER: the open param replaces the argv value on a fresh thread. Resumed in a new app-server with a different argv value (YAK) and `thread/resume {developerInstructions: "… HERON"}`, it still answered OTTER; resumed with only a new argv value (ELK), OTTER again. The rollout held only the OTTER message. So a chat continued in a new job kept the first job's facts under the argv design, and a portable branch's `developerInstructions` on resume is a no-op (the branch already carries its context from the open).
- **`thread/inject_items {threadId, items}`** (generated 0.157.1 schema: "Raw Responses API items to append to the thread's model-visible history") answers `{}` and starts no turn. A `{"type":"message","role":"developer","content":[{"type":"input_text","text":…}]}` item was followed on a fresh thread before its first turn (INJECTFRESH) and right after a resume, where a newer code word superseded the older one (INJECTRESUME). It emits no item notifications and does not appear in `thread/turns/list`, so the transcript stays as it was.

Adopted: `SpawnSpec.developer_note` (the cluster context, codex chats only) rides `thread/inject_items` once the thread opens, after any rewind (a revert could otherwise drop it). Nothing of it is on argv any more, and the user's own `developer_instructions` stay untouched (the argv design replaced them, so it skipped codex whenever the user had set one). A failed inject is logged and the chat opens without it.

Gate: live `driver_codex_developer_note_reaches_fresh_and_resumed_threads` through the real driver (fresh FIRSTOTTER; resumed in a new process with a new note, SECONDHERON); hermetic `developer_note_is_one_developer_message_for_inject_items`; full `just chat-smoke` 27/27.

## ACP v1 — Grok Build, Google Antigravity and Cursor CLI (2026-10-01; Cursor 2026-10-14)

Verified Grok Build **1.0.46 (2765805b9442)** with `grok agent --no-leader stdio`, and Google's **agy-acp-server 1.2.1** (`agy_acp_server.par` beside `localharness_external`). The standalone `agy` CLI initially probed was **1.1.1**; the live managed installer subsequently installed **1.2.14**. It is a different executable/version. The probed headless stream-json interface rejects interactive control requests; use Google's official ACP package for chat. The server must resolve managed symlinks before launch so sibling tools remain visible.

Both speak JSON-RPC over newline-delimited stdio, negotiate `protocolVersion: 1`, advertise `loadSession`, `sessionCapabilities.resume`, HTTP MCP servers, and stream `session/update`. Grok advertises `grok.com` auth but accepts `cached_token` with `_meta.headless: true` for an existing login; Google's `oauth-personal` reused the existing personal login. Other Google auth methods are advertised but not yet selected by the built-in adapter. Auth is never copied into Chimaera state. MCP credentials go over stdin in HTTP server headers, never process arguments.

`session/new` returns the native id and account model catalog. Grok's catalog after authentication included `grok-4.7`; Google's included Gemini 3.8 Flash effort-specific model ids. Do not hardcode these lists. `configOptions` supplies select controls by category (`model`, `mode`, `thought_level`), and `session/set_config_option` returns the authoritative current values. `config_option_update` can replace controls; absence removes an effort control. Grok advertised image input false; Google true. Buttons and attachment admission follow that negotiated capability.

Grok 1.0.46 advertises no modes: `session/new` has no `modes` and no `mode` config option (its `configOptions` are `model` and `reasoning_effort`). Its permission and plan switches are still reachable (probed 2026-10-04/05, with model turns on the second day):

- **Always-approve.** A `session/prompt` whose text is `/always-approve on` (or `off`) runs inside Grok: it returns `end_turn` with `_meta.totalTokens: 0` and no message chunks. Measured in one session with the same shell command: default asked (`session/request_permission`), after `on` it ran unasked, after `off` it asked again. Nothing reads the state back mid-session (`_x.ai/sessions/changed` kept `yolo: false`), so the zero-token answer is the only confirmation; a slash Grok does not know (`/auto on` on an account without Auto-review) is sent to the model and billed. The adapter offers Normal / Always-approve only while `available_commands_update` lists `always-approve`, sends the switch between turns, and treats any answer that billed tokens as "not switched". `_meta.yoloMode: true` on `session/new` starts a session in it (`yolo: true` is reported then).
- **Plan.** `session/set_mode` answers `{}` for any `modeId`; only `plan` and `default` do anything, each confirmed by a `current_mode_update`. In plan mode Grok writes `plan.md` in its session directory, calls `exit_plan_mode`, and sends the client a JSON-RPC request `_x.ai/exit_plan_mode` (`sessionId`, `toolCallId`, `planContent`), then often `_x.ai/ask_user_question`. The reply shape for the approval is undocumented: an error cancels the turn, and `{}` or every guessed approval field (`approved`, `approve`, `accepted`, `outcome`, `decision`, `action`, …) reads as "The user wants to revise the plan". Until that shape is known the adapter does not offer Plan: a plan turn could never be approved.
- **Auto-review** is gated per account (`_x.ai/settings/update` `auto_permission_mode_enabled`, null on the probed account; `/auto` is then absent from the command list).

A long-lived `grok agent stdio` process keeps the plan tier it authenticated with: after an account upgrade its turns kept failing `subscription:free-usage-exhausted` until the chat's process was restarted, while a fresh process on the same machine worked.

A `session/prompt` response ends the turn (`end_turn` or `cancelled`). Permission requests are agent-initiated JSON-RPC requests; replies preserve the original numeric/string id and choose only an offered `optionId`. Cancellation resolves open permission requests as cancelled before sending `session/cancel`. A queued prompt starts after the preceding prompt response, not after writing the cancel notification. `session/resume` restores provider history without replaying it; Chimaera's journal restores the visible transcript. `session/load` is the compatibility fallback.

Neither tested initialization advertises a native fork. Conversation copies are held in the mapper until the first real user message and prepended to that prompt; opening a fork must not synthesize a turn. An undelivered copy is recovered from its journal marker after a restart/reopen. Live tests are explicit opt-in: `CHIMAERA_TEST_GROK` / `CHIMAERA_TEST_AGY_ACP` specify the real executables; `cargo test -p chimaera-agent --test acp_live -- --ignored --test-threads=1` bills tiny turns.

Sources: [Google ACP distribution](https://antigravity.google/docs/ide/extensions), [Google headless CLI](https://www.antigravity.google/docs/cli/headless/), [Grok headless interfaces](https://docs.x.ai/build/cli/headless-scripting).

The ACP fork handoff stays pending until the provider emits response content/tool activity or successfully completes the first prompt. The driver journals `ForkContextConsumed` at that point; a JSON-RPC rejection before acceptance retains the copy for retry/restart. ACP permission replies contain only the selected option id. In particular, Grok's TUI-derived reject label mentions feedback, but there is no feedback field in this protocol response. Chimaera labels that action “Deny” and does not display feedback or rule-destination controls.

`just chat-smoke-acp` covers the common live flow for both registrations: copied-context recall, ordered streaming, replay, same-id resume, model readback, allow/deny, stop while awaiting permission, queue cancellation, and delivery after the active turn. Set `CHIMAERA_TEST_AGY_ACP` and `CHIMAERA_TEST_GROK` to official runtime executables; the tests reuse existing logins and create files only in temporary workspaces.

## 2026-10-01: current native-driver compatibility

`just chat-smoke` passed all 26 live tests with Claude Code 2.1.287 and Codex 0.159.3 after these installed CLIs updated during the integration work. Their verified-version constants now name those builds. No further native wire changes were needed; this repeats the complete approval, queue, background task, fork, rollback, compaction and driver lifecycle suite, not only an echo prompt.

## 2026-10-01: core-agent extension and MCP verification

Antigravity CLI 1.2.14 and Grok Build 1.0.46 were exercised through the daemon's Chat → native ACP → Chimaera MCP path. Both listed workspace peers, sent a local message and read the other agent's reply. Both also held a message while busy, reached the Ask wake policy on turn completion, and consumed the message once after the user-approved wake. ACP permission requests remain native; no consent is inferred from a tool's display title. Cold ACP startup can exceed 20 seconds while starting the harness and configured MCPs, so server spawns allow 60 seconds.

Native extension discovery is separate from ACP. `grok inspect --json` includes Claude-compatible inventory omitted by `plugin list` / `mcp list`. Skill plugin identity is `source.plugin_name`; bundled skills have `source.type: "bundled"`. `agy -p /skills --output-format json --print-timeout 15s` returns `command.name: "skills"`, `num_turns: 0`, `status: "SUCCESS"` and `command.data.skills`. Probe only known supported versions. AGY `plugin list` imports have no enablement state and omit project-only packages. A loaded skill is positive evidence for its own scope, not for another copy with the same name.

In 1.2.14, AGY `/plugins` is a model prompt, not a management menu; use native plugin CLI commands. Grok's `/plugins` and `/mcps` open its native extensions menu. Grok local-source installation requires explicit `--trust`; Chimaera asks in the visible install terminal before setting that flag. Antigravity's `/chimaera-fixture:probe` and Grok's loaded `probe` skill returned the disposable plugin's verification word in real chats.

Terminal MCP injection remains Claude/Codex-only. Grok 1.0.46 rejected the `--plugin-dir` option advertised by its docs; no verified session-only override was found for the Antigravity terminal CLI either. Chat uses ACP's `mcpServers` parameter without rewriting global settings. Do not infer terminal parity from these passing Chat tests.

## Startup lifecycle verification (2026-10-01)

Claude 2.1.287 emits `system/hook_started` and `system/hook_response` before answering `initialize`. In a configured workspace, one `SessionStart:startup` hook took about 15 seconds and ended with `outcome: "cancelled"`; only then did the initialize response arrive. A fresh temporary workspace initialized in under 3 seconds. The daemon's previous 20-second deadline included these hooks, login-shell initialization and MCP discovery, leaving little cold-start margin. The shared harness now allows 60 seconds for every provider and races startup against the kill signal. An idle initialized session has no expiry. The server closes unused failed launches and preserves existing work; it never automatically switches a failure to a PTY.

The final verification passed `just chat-smoke` (26 real Claude/Codex tests) plus `just chat-smoke-acp` (Antigravity ACP 1.2.1 and Grok 1.0.46, including stream/replay/resume). In the isolated daemon/UI, all four providers initialized without a prompt and accepted their native model controls. A real Claude start with a 25-second launch prelude initialized after 26.2 seconds and stayed idle in chat; a stalled Codex launch closed at 60.6 seconds with no terminal or Recent row, retaining its diagnostic journal. The shared lifecycle tests cover unused/submitted/resumed startup failures and immediate cancellation for every provider.

### Startup progress (Claude 2.1.287, Codex 0.159.3, ACP)

Claude emits `system/hook_started {hook_id, hook_name, hook_event}` before the `initialize` response, followed by `system/hook_response {hook_id, outcome}`. Concurrent SessionStart hooks can block the handshake; a workspace hook opening cloud-only files was cancelled at its configured 15-second timeout. The same workspace initialized in 4.6 seconds once those files were local and every hook succeeded. Chimaera must not silently disable user hooks to shorten startup.

The driver journals additive `startup_progress {detail}` phase updates before Init: Claude tracks bounded pending hook IDs (never hook stdout/context), Codex reports config/thread opening, and ACP reports authentication/session opening. These are status telemetry, not transcript messages or proof of readiness. Init, fatal Error and Exited clear them in the client. Progress never makes an unused failed launch non-disposable; cancellation still interrupts the handshake.

## Error-message model markers and selection provenance (2026-10-02)

The reported quota failure rendered an assistant message's `model: "<synthetic>"` into the model picker. Such placeholders must not produce `ModelSwitched` or enter resume/pref state. Real assistant-message model observations use `reason: "reported"`; only the successful `set_model` acknowledgement uses `reason: null` to persist a user preference. The catalog's `value` remains the exact argument sent to `set_model`.

## Codex startup hooks and interrupted input (2026-10-03, codex 0.159.3)

The generated schema defines `hook/started|completed {threadId, turnId: string|null, run:{id,eventName,executionMode,sourcePath,status,...}}`. Synchronous `sessionStart` and `userPromptSubmit` hooks can block after `turn/started`, before the native `userMessage` item. Surface those hooks through bounded tool rows and ActivityLine; async hooks and other threads must not replace the parent's startup phase.

Observed in the affected live session: `turn/started` → `hook/started`, then no completion for over four minutes until interruption. The native rollout contained repository instructions but **not the submitted user request**; the next turn's "Keep going" was its first recorded user prompt. A successful turn/start RPC or TurnStarted event therefore cannot establish delivery. The opening `clientId` is tracked until its userMessage echo (or actual model activity for older runtimes); an interrupt before confirmation emits an explicit resend notice, including when the interrupt watchdog supplies the missing turn end.

Isolated live reproduction: a trusted project SessionStart hook (`sleep 300`) produced the hook row and phase; Stop produced the resend notice, which survived UI reload. Resending the original prompt completed normally. Hook ids can be configuration-derived (`session-start:0:<sourcePath>`), so normalized row ids use a local monotonic counter with a random mapper namespace to keep later hooks and resumed drivers from overwriting earlier history without copying unbounded native turn ids into each row. Native hook keys are SHA-256 digests, so deeply nested configuration paths remain visible without retaining large IDs. For runtimes without a user `clientId`, model work items (including all tool types, plan and sleep), output deltas, patch updates, turn/plan/updated, and parent-turn tool requests confirm receipt. Work notifications must carry the current turnId; late frames from a prior turn cannot confirm a new opening message. Setup items such as hookPrompt and contextCompaction, and child-thread activity, do not establish parent delivery. Activity in a turn adopted after a rejected start (or a stale-target steer) cannot confirm an opening message from a different turn; only its exact user echo can. Run statuses `failed`, `blocked`, and `stopped` all represent unsuccessful hooks. Diagnostics live in `entries[{kind,text}]` (`error`, `feedback`, `stop`, `warning`); `statusMessage` is a configured progress label. Join diagnostics with a byte cap while accumulating, and do not expose `context` entries containing injected input.

## Claude Mods native UI (2026-10-03, claude 2.1.288)

Verified without model turns using `tests/native_ui_live.rs` and its local `tests/fixtures/claude-mod` plugin: initialize, desktop `ui_attach`, pane roster, `ui_render` for Pane and AbovePrompt, `ui_press`, `ui_input`, `ui_select`, `ui_client_module`, close, detach, and reattach with plugin state retained. The complete billed smoke gate hit the account's weekly quota; the overall Claude driver pin remains unchanged until that gate passes.

`ui_attach {surface:"desktop",client_id,answers}` acknowledges before asynchronous `session.attach` hooks finish. A pane can appear in a later `system/ui_panes`. `ui_render {component,instance_id,props}` returns `{tree,props,hooked,rewritten, client_modules?}`. The native cache may return its old tree before a coalesced `system/ui_invalidate` (100ms); render again on invalidation. A no-hook site returns an engine reference and `hooked:false`. `engine.ref=0` means original props. Returned rewritten props belong to the first engine node only; later references whose process-local props are unavailable use the original core view.

Buttons carry a plugin and process-local numeric handle. Input/select requests also carry their key, component and instance, allowing Claude to re-resolve a field after redraw. `handled:false` means refresh the control, never replay the side effect. `ui_client_module` returns the hash, entry/export names, keyed JS files, and `claude:surface-runtime`; the runtime exports h/Fragment/install. Client closures stay in the isolated surface runtime. `ui_client_press` runs the native hook chain before its `reached` event reaches the local closure.

The authenticated WebSocket owns the client ID. UI responses and addressed notifications go only to that window, over a separate bounded transient lane. Host `ui_copy` and `ui_prompt_read/fill/suggest` requests have five-second native timeouts and typed success answers; another window's answer cannot resolve them. A Mod's render tree, JS module, and callback handle are never conversation data. Only stable `message_identity` and bounded complete `tool_render_data` facts are journaled to preserve render-site identities across normal history replay.

Browser verification covered Client state/press/post, pointer capture and native key names (`space`, `right`), clipboard forwarding, draft fill/append decorations, Tab acceptance of suggestions, reload, and light/dark rendering. `ui_focus`'s native element table contains Button/Input/Select, not Client controls; report only `is_held` for Client focus. Supplying its key resolves to null and would incorrectly move the browser focus back to the site container. Client module workers use a classic bootstrap with dynamic imports, which works inside the opaque sandbox; a module Worker failed before startup in the tested web view.

## 2026-10-03: October runtime refresh

**Codex 0.160.0.** A temporary official npm installation (the user's global CLI was unchanged) emitted an experimental TypeScript schema byte-identical to 0.159.3. All ten existing Codex cases in `just chat-smoke` passed, including streaming, subagent lifecycle, permissions/settings, fork/rollback/compact, summary configuration, resume instructions and mid-turn message delivery. The tested Codex pin advances to 0.160.0.

`model/list` returned `gpt-6.1-sol` with `isDefault: true`, followed by Astra, Sol, Luna and the older models; the daemon's pre-handshake fallback now leads with that id. Runtime catalogs remain authoritative for account availability.

`instant_interrupt` is a runtime feature flag, not a `turn/steer` field. An app-server launched with `-c features.instant_interrupt=true` reported `experimentalFeature/list` entry `{name:"instant_interrupt", enabled:true, defaultEnabled:false, stage:"underDevelopment"}`; `config/read` also returned the true flag. Chimaera's launch setting either omits the override or passes true/false. It does not alter the ordinary queue, expected-turn precondition, or native read acknowledgement. The new billed regression `driver_codex_instant_steering_reads_during_a_response` remains **pending**: the maintainer paused model-backed tests until usage resets, and automatic approval review also held that additional billed probe. PR review can proceed. The daemon-backed settings UI was verified separately without model calls: all three choices, persistence after reload, reset to native configuration, light/dark rendering, and an empty browser error log.

**Claude 2.1.288 is not yet fully verified.** The full suite ran 27 tests: 17 passed and 10 failed. A separate diagnostic confirmed the Claude failures were an account weekly-limit response (`api_error_status:429`, `is_error:true`, zero model usage), with reset reported as October 6 at 8pm America/Los_Angeles. No background task was actually started, so absence of its frames does not establish wire drift. The Claude tested pin stays 2.1.287; re-run the full billed gate after reset before shipping or advancing it. No-model handshake controls worked on 2.1.288.

The [official Claude changelog](https://code.claude.com/docs/en/changelog#21288) states that background command time limits apply to `-p` / SDK, CI and cloud sessions; Chimaera structured chats use that protocol. We do not impersonate the desktop entry point or disable that policy. Durable services belong in a linked daemon-owned terminal (or a scheduler job), and agent-owned work follows the runtime's actual lifecycle. The precise limit and expiry frame remain unverified until a billed background-task probe can run.

## MCP elicitation follow-up (2026-10-03 — Claude 2.1.288; Codex 0.159.3 schema)

- Claude's native `control_request.request` for elicitation carries `subtype:"elicitation", mcp_server_name, message, mode:"form"|"url"`, plus `requested_schema` for forms or `url, elicitation_id` for browser requests. Reply inside `control_response.response.response` with `{action:"accept",content:{…}}`, `{action:"decline"}`, or `{action:"cancel"}`.
- **No-model live probe:** `python3 scripts/probe-claude-elicitation.py`; a disposable stdio MCP server called through the real CLI's `mcp_call {tool:"mcp__elicit__request_input",arguments:{mode}}` control produced the native asks and received exact replies: form accept preserved integer zero, boolean false, text and a string array; a second form received decline; a URL request received cancel. MCP array enum `items` must include `type:"string"`; Claude rejects the malformed fixture before asking.
- Generated Codex 0.159.3 app-server TypeScript confirms `mcpServer/elicitation/request` modes `form`, `openai/form`, `openaiForm`, `url`. Replies are `{action,content:null|JSON,_meta:null|JSON}`. Only `_meta.codex_approval_kind:"mcp_tool_call"` uses the existing permission path; forms/URLs cannot inherit that path's standing consent.
- The shared normalized schema accepts standard scalar/enum/multiple-choice forms plus nested objects. Unknown constraints refuse acceptance visibly. Driver pending maps retain the normalized constraints, validate replies, and withdraw asks on native cancellation or driver teardown. Resolution events contain the action, not private form values.
- Live isolated daemon UI: submitted a typed form including a nested object, reloaded a pending browser request, then cancelled it; replay preserved the card and decision, and browser diagnostics reported no errors/warnings.
- Required billed `just chat-smoke` remains pending for this change: the account hit its Claude weekly quota during the parallel runtime-update check. Do not bump Claude's tested-version pin or merge this change until the gate passes.

## Model settings and Mods verification (2026-10-04)

**Live: Codex 0.160.0.** `thread/settings/update` accepts a model string and returns an empty object. Acceptance does not establish model availability: an unlisted synthetic ID was accepted without a model turn. A model-only patch retained the previous `xhigh` effort; top-level `effort: null` did not clear it. The combined model patch with `collaborationMode: {mode: "default", settings: {model, reasoning_effort: null, developer_instructions: null}}` cleared effort to null and preserved `approvalPolicy: "never"` and read-only sandbox settings. The Plan equivalent also cleared effort. Thus a target without advertised effort support receives that explicit reset, rather than merely omitting a turn override. Genuine native read-backs remain the displayed truth.

Model choices become durable only after acknowledgement. Rejection preserves the previous model and holds queued input; pending choices also gate recovery from a failed `turn/start`. Older runtimes without settings updates can select only advertised catalog entries. Explicit startup models get remembered effort only after their current catalog establishes support for that exact value.

**Live: Claude Code 2.1.289.** A default-model pick was accepted and resolved to the account's current Opus; `xhigh` was accepted, switching to Haiku returned `effort: null`, and restoring default recovered the native effort. An invalid namespaced model was refused, with the previous model and effort unchanged. Model acknowledgements need a fresh `get_settings` read, like flag changes.

**Live: Antigravity ACP 1.2.1 and Grok Build 1.0.46.** Both accepted their existing login, reported native catalogs/defaults, and passed stream/replay/resume plus model selection, approval allow/deny/stop, and queued-message controls. ACP remains catalog-only. `chat.newSessionModel=agent` omits remembered model and effort through the shared server path; explicit and saved conversation settings still take precedence. The four-adapter daemon fixture verifies both startup policies without replacing existing chats' settings.

**Live: Claude Mods and background expiry, 2.1.289.** A real Haiku Bash turn provided user/assistant identities and native tool input/output. All three `UserMessage`, `AssistantMessage`, and `ToolUse` render hooks returned the Mod wrapper and delegated engine node, both directly and through the daemon's normalized events and native UI WebSocket. The browser displayed all three wrappers and the original Bash output; reload reattached and rendered them again with clean browser diagnostics. The no-model control/module/reattach suite also passed. An explicit `sleep 15`, `run_in_background: true`, `timeout: 1000` produced a stopped task notification after 1.009 seconds with the native time-limit explanation, followed by an empty background-task set. The runtime's default 30-minute and maximum 2-hour limits were source-inspected, not waited through.

## Hooks fired inside a subagent carry the subagent's folder (2026-10-04, live probe, claude 2.1.289)

With an `Agent` call under `isolation: "worktree"`, `SubagentStart`, the subagent's own `PreToolUse`/`PostToolUse` and `SubagentStop` payloads all carry `agent_id` + `agent_type` and, as `cwd`, the subagent's worktree (`<repo>/.claude/worktrees/agent-<agent_id>`, branch `worktree-agent-<agent_id>`). The parent's own hooks carry neither field and keep the parent's `cwd`. ADOPTED: the daemon's session tracker takes `cwd` only from payloads without a subagent identity, so a chat is never shown in its subagent's worktree, and answers a subagent's hook with no `additionalContext` of the session's (agent messages, same-file lines) — those wait for the session's own next hook. A hook's multi-line `systemMessage` reaches the chat as one `system/informational` notice with `<hook name> says: ` before every line; the chat UI folds the prefix (`web-ui/src/lib/chat/hookNotice.ts`).

## Send now is `interrupt {send_now}`, not a Stop (2026-10-05, live probes, claude 2.1.289). ADOPTED.

A maintainer pressed Send now on a waiting message while three background agents were twelve minutes into their work. All three ended at once, and the agent could not bring them back.

- **A plain `interrupt` is the CLI's Stop, and a Stop ends background agents.** With one background `Agent` running: `background_tasks_changed {tasks: []}`, `task_updated {patch: {status: "killed"}}` and `task_notification {status: "stopped"}` for the agent land before the receipt `{still_queued: [...]}`. Every interrupted tool gets the "The user doesn't want to proceed with this tool use" result, in the subagent too.
- **A stopped agent cannot be resumed.** `ListAgents` shows it `killed`, and `SendMessage` to it answers `{"success": false, "message": "Agent <id> was stopped by the user and won't be resumed. Treat its work as cancelled; only launch a new agent if the user explicitly asks."}`.
- **`system/init` advertises `interrupt_send_now_v1`.** The full list in this build: `interrupt_receipt_v1`, `interrupt_cancel_queued_v1`, `interrupt_send_now_v1`, `msg_lifecycle_v1`, `sdk_mcp_tools_list_changed`, `sdk_mcp_manifests`, `mcp_read_resource_v1`, `mcp_tool_ui_meta_v1`, `ui_surface_v1`.
- **`interrupt {send_now: true, message_uuid}`** is the terminal's send-now key for a client. The schema text: "It is not a Stop: it makes no later turn start aborted, cancels nothing that is queued, and ends no background task, subscription or other thing outside the running turn that a Stop ends." `message_uuid` names the waiting message and is compared as an exact string; the message must already be in the CLI's queue. With `cancel_queued: true` the request is a Stop again. A CLI without the capability treats it as a plain interrupt.
- **The receipt gains `send_now`:** `stopped` (the turn was aborted, its result follows), `delivering` (no turn was stopped: the CLI is moving what the turn waits on to the background, or the message is already on its way in; it may still stop the turn later, without a marker), or `nothing_waiting` (nothing was done).
- **Live, the same scene with `send_now`:** receipt `{still_queued: [B], send_now: "stopped"}` first, then the foreground Bash's `task_notification {status: "stopped"}`, the interruption marker, the `error_during_execution` result, A `cancelled`, B `started`. No frame for the background agent; afterwards `SendMessage` to it answered `success: true`. Sent in the same instant as the message itself, it still found the message (`stopped`).
- **A subagent's own Bash task says so:** its `task_started` carries `owned_by_subagent: true` (`task_type: "local_bash"`, `is_backgrounded: false`); the parent's foreground command has no such field. The live test keys on it.

ADOPTED: `AgentCommand::SendNow` on a CLI that advertises `interrupt_send_now_v1`, for a message in the CLI's queue, sends `interrupt {send_now: true, message_uuid}`. The interrupt watchdog is armed by a `stopped` receipt instead of the request, because a `delivering` turn keeps running; `nothing_waiting` clears the user-stop flag. A message the driver still holds (the pre-init fallback, or an older CLI) keeps the plain interrupt. An aborted turn no longer closes the row of a backgrounded agent the CLI still lists in `background_tasks_changed`: after a send-now it is running. `AgentCommand::Interrupt` is unchanged: Stop is the CLI's Stop and ends background agents, with no request field that spares them.

Tests: claude `send_now_spares_background_agents_on_a_capable_cli`, `send_now_that_finds_nothing_waiting_leaves_no_interrupt_behind`, `an_aborted_turn_leaves_a_listed_background_agent_row_alone`, `a_send_now_receipt_never_clears_a_stop_in_flight`; live `claude_send_now_spares_background_agents`.

## Pass 42 (2026-10-05 — live probes claude 2.1.289 + codex 0.158.0): a subagent's model, and reading its conversation. ADOPTED.

The chat's subagent surface named the work but never the model doing it, and a subagent's own conversation was reachable only on disk. Both agents turn out to expose both.

### Claude: the served model rides the hidden frames; the transcript is a file

- Every hidden subagent `assistant` frame (`parent_tool_use_id` set) carries `message.model` — the SERVED id (`claude-opus-5-5`, `claude-haiku-4-5-20251001`), plus `subagent_type` and `task_description` at the top level. Foreground and background agents alike. ADOPTED: `AgentEvent::SubagentInfo {id: <tool_use id>, agent_id, model, agent_type}` (latest-wins per row; a nested subagent's frames name a tool call inside a hidden transcript and are ignored), and `BackgroundTask.model` on the `local_agent` lane.
- A background launch answers at once: the launching `user` frame's top-level `tool_use_result` is `{isAsync: true, status: "async_launched", agentId, description, resolvedModel, prompt, outputFile, canReadOutputFile}` — `resolvedModel` is the served id, before the subagent's first frame. ADOPTED as the first source of the model.
- `task_started.task_id` IS the subagent's agent id (`a0dd2a5017a275850`), the same id the Agent tool_result prints ("agentId: …") and the name of its transcript: `~/.claude/projects/<cwd slug>/<session uuid>/subagents/agent-<id>.jsonl`, beside `agent-<id>.meta.json` (`{agentType, description, toolUseId, spawnDepth, requestShape: "foreground" | "background", requestNonInteractive, model: "haiku" | "opus" | …}` — the REQUESTED alias, not the served id). The file is a plain transcript whose records all carry `isSidechain: true` and `agentId`: the prompt as the first `user` record (a string), `attachment` records (environment, skill_listing, …), then the usual assistant/user pairs. ADOPTED: `transcript::import_subagent_transcript` (sidechain records kept, tool calls in progress until answered, a stable byte window) behind `GET /sessions/{id}/subagents/{agent_id}/transcript`, which looks beside the hook-reported transcript, then under the cwd slug, then across project folders.
- In `-p` mode a foreground Agent call still launched `is_backgrounded: true` with `spawn_depth: 1` (2.1.289) — the lanes are the same as Pass 31 described; nothing here depends on the flag.

### Codex: `thread/read` on the live connection

- No `thread/started` arrives for a child thread; its first frame is `thread/status/changed {idle}`, between the spawn marker's `item/started` and `item/completed`.
- `thread/read {threadId: <child>, includeTurns: false}` answers at the spawn marker already (live: `status: {type: "idle"}`, `turns: []`) with the child's `model` ("gpt-5.6-sol" — the parent's model in every probe), `reasoningEffort`, `agentNickname` ("Dewey", "Harvey" — random), `agentRole` (null), `parentThreadId`, `threadSource: "subagent"`, `source: {subAgent: {thread_spawn: {parent_thread_id, depth, agent_path, agent_nickname, agent_role}}}`, `canAcceptDirectInput: false`, `historyMode: "paginated"`, and the rollout `path`. It also reads threads the server has not loaded (`status: {type: "notLoaded"}`), i.e. saved history. ADOPTED: `SubagentInfo` with the model, read once per child at row open (retried once at the child's `turn/started`).
- `thread/read {includeTurns: true}` on the child returns `thread.turns[{id, status, items, itemsView: "full", startedAt, completedAt, durationMs, error}]` in the `ThreadItem` shapes the live mapper already handles. **A read of a RUNNING turn returns only its COMPLETED items** (live: at a command's `item/started` the read listed every item before it and not the command; at an `agentMessage` delta, not the message) — so successive reads extend each other, which is what makes the view incremental. The child's prompt is NOT among its items (the parent's own read does include its `userMessage`). A failed turn reads back `{status: "failed", error: {message, codexErrorInfo, additionalDetails, misalignment}}`. ADOPTED: `DriverQuery::SubagentTranscript` → `thread_to_events` (an offline mapper replays the turns), `live` leaving the newest turn open.
- `includeTurns: true` is preceded by `deprecationNotice {summary: "Full-history hydration is deprecated for paginated threads; omit `includeTurns` or set it to `false`, then page with `thread/turns/list` and `thread/items/list`."}` — suppressed while a read is pending. A thread history over the 8 MiB ndjson line cap cannot be read whole this way; paging is the follow-up.
- An invalid id answers `-32600 "invalid thread id: …"`.

### ACP (Antigravity, Grok, Cursor): no subagent surface

No ACP agent reports subagents on its wire today (the shared `acp.rs` adapter maps none), so there is nothing to name a model for or open; the chip and the view are claude- and codex-only by wire reality.

## Pass 43 (2026-10-14 — live probes claude 2.1.300 + codex 0.162.1): request records in transcripts, a stint that could never close, thinking that reads as thinking. ADOPTED.

The installed CLIs had moved past both pins (claude 2.1.289 → 2.1.300, codex 0.160.0 → 0.162.1). Sources: `just chat-smoke` (29/29) and `just chat-mods-smoke` (1/1) against the real installs; the SDK schema `.describe()` text and literal sets of both claude binaries (2.1.289 from `npm pack @anthropic-ai/claude-code-darwin-arm64@2.1.289`); free `initialize` probes on both claude binaries; `codex app-server generate-ts --experimental` from 0.160.0 (`npm install --prefix <scratch> @openai/codex@0.160.0`) and 0.162.1; a raw app-server probe and three driver-level turns on 0.162.1 (gpt-5.6-sol and gpt-6-astra) through an isolated daemon; one Haiku one-word turn to get a transcript written by 2.1.300. Neither global install was touched. (The task that asked for this pass called it "Pass 34"; that number is taken, so it continues the series as 43.)

### Claude 2.1.289 → 2.1.300

- **`initialize` response.** Live, both binaries: the same keys (`account`, `agents`, `analytics_disabled`, `available_output_styles`, `capabilities`, `commands`, `current_permission_mode`, `fast_mode_disabled_reason`, `fast_mode_state`, `feedback_mode`, `ide_rc_auto_enable_gate`, `models`, `output_style`, `pid`, `remote_control_auto_connect_default`, `remote_control_auto_enable`, `remote_control_auto_on_by_default`, `remote_control_available`, `session_state`, `user_output_styles_dir`) plus, new in 2.1.300, **`claude_code_version: "2.1.300"`** ("Claude Code version of the process that runs this session's turns (the same value its system/init carries)"). Model entries gain `supportsThinkingOff` (`@internal`); `haiku` now lists `supportedEffortLevels` low…max where 2.1.289 listed none — the catalog drives the effort control, so nothing to change. (`hooks_applied`, listed in Pass 30, is in neither.) ADOPTED: the mapper journals `claude_code_version` on `Init` only when the launcher's `--version` probe failed (`initialize_version_backs_up_a_failed_probe`). Codex has no equivalent field (its `userAgent` is phrasing, see "Version detection"), so its Init is unchanged.
- **System frames.** Schema subtype set 154 → 157, nothing removed: `permission_check_status {tool_use_id, agent_id?, status: "checking" | "done"}` (`@internal`: a call has waited ~4 s on the auto-mode classifier — "where it would otherwise show a silent pause that looks like a running tool"), `file_attachments_missing` (a remote client's file references that did not arrive), and the Mods control `ui_prompt_autocomplete` (`prompt.autocomplete` hooks answer a surface's composer). The binary also emits `rewind_stand_in`. Not adopted: unknown system subtypes fall through quietly, and the classifier signal is `@internal` (a follow-up could show it as an activity line). Hook event names: the same 33.
- **Tools.** The same names in both builds: `Agent`, `Task{Create,Update,List,Get,Output,Stop}`, `Monitor`, `Workflow`, `ScheduleWakeup`, `Artifact`, `EnterWorktree`/`ExitWorktree`, `SendMessage`, `ListAgents`, `PushNotification`, `SubagentHandback`. New parameters: `Agent.effort` (low…max or an integer, "Set this ONLY when the user … explicitly ask[s]"), `Read.allow_large` ("over the usual size limits, up to what still fits in your context"), a character offset for `WebFetch`. Agent definitions gain `autoCompactWindow`, `omitClaudeMd` and `effort`. None changes a title, kind or location the driver derives.
- **Subagent and background frames.** A subagent's messages now carry a top-level `agent_id` (= its `task_id`) beside `subagent_type`/`task_description`; the driver keeps keying on `parent_tool_use_id`. `background_tasks_changed` tasks gain `parent_task_id`, and its documented order is now explicit: a task that starts in the background joins the set before its `task_started`, a finishing task leaves after its `task_updated` and `task_notification` (`claude_background_task_lanes_start_and_settle` passed live). The Bash result's `backgroundEndsWithFinalResponse` now also covers a headless session that takes no further input. `narration_block_indexes`, `tool_use_summary`, Remote Control and `interrupt_send_now_v1` are unchanged.
- **Mods.** `prompt.change` (12 sites) and `$.ui.view` (7) exist only in 2.1.300. `chat-mods-smoke` (control, module, reattach) passed; neither hook is adopted.
- **Program Status Protocol (OSC 7501, changelog 2.1.295).** The TUI asks `OSC 7501 ; ?` and reports only when the terminal answers: `OSC 7501 ; state=<working|blocked|…>:app=claude-code[:id=…][:kind=…][:progress=n][:title=…][:msg=…]`, `state=clear` to reset. Chimaera's PTY answers no such probe, so a Claude terminal never sends a report; the marks scanner reads OSC 133/633/7 only, and `7501;` cannot match `7;` (`program_status_osc_7501_is_not_a_mark`). Surfacing working/waiting/done in a terminal tab would mean answering the probe: a follow-up, not adopted.

### Claude: request records in the on-disk transcript

2.1.300 writes each API request's shape beside the conversation. One Haiku turn that said "ok" left a 222 KB transcript; its user/assistant records were about 3 KB. New record kinds, each a `type`-first line: `api-request-shape {shape, shapeHash}` (the system prompt and tools, ~40 KB, written when the hash changes), `api-request-blob {hash, message}` (request messages by hash, 3–31 KB; `role`, never `type`, so the launcher's `"type":"user"` message count is unaffected), `api-request {id, params, requestDigest, shapeHash, cacheControl, …}`, `atis-latch` and `cost-state`. Assistant records gain `requestRef`, `requestedModel`, `perTurnEffort`, `apiBlockIndex` and `advisorModel`.

The importer kept a byte- and record-budgeted tail of every non-blank line and parsed only that tail, so on a long 2.1.300 session the request records (and the already-large `attachment` records) would crowd the conversation out of the 2 MiB window and mark history as clipped. ADOPTED: `transcript::is_conversation_record` deserializes only the top-level `type` and `isSidechain` (no allocation for the rest) and keeps `user`/`assistant` lines; every other kind, any kind a later CLI adds, and a line cut at the 1 MiB cap are dropped before they are parsed or counted. The subagent reader applies the same filter (sidechains kept). Tests: `request_records_never_crowd_out_the_conversation` (4 MiB of request records around a two-message conversation import whole, unmarked), `record_heads_classify_without_a_full_parse`.

### Codex 0.160.0 → 0.162.1: the generated schema

Additive, nothing removed or renamed. New client requests `thread/prediction/request`, `thread/attachmentOwner/list`, `account/bedrock/checkGovCloudRequirements`; new notification `thread/prediction/updated {threadId, sourceTurnId, result: {type: "completed", text} | {type: "failed"}}` (unhandled notifications are ignored). `MessagePhase` gains `"partial_answer"` ("a partial answer"); the only phase the driver reads is a subagent's closing words (`phase != "commentary"`), so a partial answer is a candidate and the latest message still wins. **`subAgentActivity` items gain `model` and `reasoningEffort`** ("Resolved model at sub-agent creation; absent from older records and other activities"; live: `gpt-5.6-sol`/`xhigh` on `started`, null on the others). `Turn.rootTurnId`, `TurnStartParams.parentTurnId`/`rootTurnId`, `ThreadGoal{Set,Clear}Params.origin`, `EnvironmentAddParams.skills`, `MisalignmentErrorDetails.reviewTarget`, `ResponseItem` `additional_tools`; `CodexErrorInfo` widens to also allow a string or an object; skill `path` becomes `LegacyAppPathString` (still a string). `SubAgentActivityKind` (`started|interacted|interrupted|completed`) and `CollabAgentTool` are unchanged. Every method literal in `codex.rs` is in the unions except the three known fallbacks (`turn/failed`, `thread/rollback`, `item/plan`). ADOPTED: the spawn marker's `model` reaches `SubagentInfo` at row open, before the `thread/read` answers.

Live order at a child's finish on 0.162.1: the parent's `subAgentActivity {completed}` `item/started` (t+0 ms), the child's `turn/completed` (+1 ms), the marker's `item/completed` (+5 ms). The driver acts at `item/completed`, so the marker is still the no-op Pass 31 made it. A gpt-5.6-sol reasoning item can carry no summary at all (`summary: []`, `item/started` → `item/completed` in 0.6 s, no deltas), even with `summary: "auto"`.

### Codex: a subagent row that stayed running after everything finished (FIXED)

A maintainer's chat (codex 0.160.0, gpt-6-astra) showed `subagent "…" · follow-up input · 28 tools · 2334950 tokens` with a live dot long after the agent answered — Codex itself said every subagent had finished — until the process exited and the row failed as "subagent stopped with the agent process". The rollouts explain it. The parent used three collab tools on its agents: `spawn_agent`, `followup_task` and `send_message`. All of them surface as `subAgentActivity {kind: "interacted"}`, but only `followup_task` (and a message to an agent that is still working) sets the agent working. **`send_message` to an agent that already answered only queues the message for its next turn: no child turn starts and the child thread sends nothing** (its rollout ends at the previous `task_complete`; reproduced live on 0.162.1: `spawn_agent` → `wait_agent` → `completed` → `send_message` → `interacted`, then silence). The driver opened a new stint on "interacted", and only the child's own turn end closes a stint, so that row could never close.

ADOPTED: "interacted" never opens a stint. A working agent's row gets the "Follow-up input" note; new work opens the next stint at the child's own `turn/started` — the one signal that it is working again, and whose `turn/completed` closes what it opened. Test: `a_message_to_a_finished_agent_opens_no_stint_that_cannot_close` (the real order: spawn with a model, a message while working, both agents answer, `send_message` to the finished one, `followup_task` to the other, parent turn end, teardown with nothing to fail). Live, through the driver on 0.162.1: the `send_message` marker produced no row, and the stint closed `answered` with its finish line. A marker for a thread the driver never saw spawn (a thread resumed after a daemon restart, whose agents were spawned by the previous process, or one the 32-row cap evicted) parks the agent closed, without a row: its own `turn/started` then opens the first stint under `agent:{thread}@<ms>`, because the journal may already hold that thread's `agent:{thread}` rows from the previous process and a finished row never walks back to running (`a_follow_up_to_an_agent_spawned_before_a_restart_still_gets_a_row`). Before this pass the marker's find-or-create opened a row there, under the colliding id.

### Codex: thinking reads as thinking (ADOPTED)

Codex chats said "Working" through every reasoning step and "Thinking" only once a summary title arrived, which is when the step is already over (and never, for a model that sends no summary). Subagent rows read `thinking · 28 tools · 2334950 tokens`, words claude's rows never use. Now:

- A reasoning `item/started` on the parent's current turn journals `ThinkingTokens {tokens: 0}` — "thinking, no estimate" — so the status line says "Thinking" while the model thinks, as it does for claude. The UI shows no token detail for 0. Live (gpt-6-astra): "Thinking" from the reasoning item's start, its title 4.6 s later; "Running tools" while it waited on its agent. (`reasoning_is_thinking_while_it_runs_and_names_its_section`; the vitest `reads a thinking signal with no estimate as plain thinking`.)
- A subagent row's line uses the status line's words ("Working" at a turn start, "Thinking", "Writing", "Delegating") and, like codex's own status line, the newest section title of a finished reasoning summary ("Preparing recursive file listing"), held through further reasoning until a tool or reply replaces it. A summary part may be a string or a `{type: "summary_text", text}` object; both name a section. Counts use one spelling for both drivers and the status line's turn tokens (`model::fmt_tokens`): "1 tool", "20.3k tokens", "2.3M tokens" (claude's subagent stats used to read "2334.9k"). (`reasoning_section_titles_parse_only_a_leading_bold_line`, `token_counts_step_from_k_to_m`.)

Thought rows, their fold and the ThoughtRow's "Thinking"/"Thought" label were already shared by both agents and are unchanged.

### Gemini CLI 0.64.0

Gemini is out of the catalog: with 0.64.0 installed, the daemon's agent list was claude, codex, agy and grok (cursor joined it on a parallel branch the same day), and Gemini session records stay readable only. Nothing to change.

### Gate (Pass 43)

`just chat-smoke` 29/29 on claude 2.1.300 + codex 0.162.1 (the suite prints no total cost), including `driver_codex_instant_steering_reads_during_a_response`, pending since the October refresh; `just chat-mods-smoke` 1/1. Pins: `TESTED_CLAUDE_VERSION = "2.1.300"`, `TESTED_CODEX_VERSION = "0.162.1"`.

## Pass 43 addendum (2026-10-14, no new probe): narration that outlasts the hold becomes prose

A user-reported Claude chat (2.1.291, Opus-class) showed a reply's interim paragraph, two shell commands in a fenced block included, only as a collapsed thought; the agent's later text pointed at "my message above". The Pass 31 live order (`signature_delta` → per-block `assistant` frame → `content_block_stop`) only holds for a burst. A narration block that streams for longer than `THINKING_HOLD_TICKS`, or past `THINKING_HOLD_MAX`, was released as thought before its signature, and then: its `signature_delta` was ignored (the hold was already gone), and the frame rescue ran only while the block was still open, so a frame after the stop, or no frame, left the whole paragraph a thought. The journal of that session was not on this machine, so whether 2.1.291 moves the frame after the stop is unverified; the fix holds for every placement.

ADOPTED: the driver keeps the text of a block released as thought while still undecided (the hold timeout, the hold cap, or a stop with no signature; never one a signature or frame already decided) — bounded at 64 KiB — until the next block starts or the turn ends. A narration verdict from either its `signature_delta` or its per-block frame (before or after the stop) emits `AgentEvent::ThoughtRetracted { turn_id, utf16_len }` and then the same text as `MessageChunk`s; later deltas of a still-open block follow as prose. Clients cut `utf16_len` UTF-16 units off the turn's trailing thought row (dropping it when only whitespace is left and it is the tail), so live, replay and reconnect render the same transcript; a client that ignores the event shows the thought copy as well, as before. Past the retain bound the thought copy stays and the frame's text is emitted as prose. A narration frame with nothing left to retract (it arrived after the next block started, or the block was decided as thought) still emits its text as prose unless that block's text already reached the prose stream (a per-turn set of block-text hashes), so a late frame never loses narration and never repeats it. Uncoverable: a block with no narration signature that closes with no frame at all carries no verdict anywhere, and stays a thought. Hermetic: `narration_released_by_the_hold_is_retracted_into_prose` (claude.rs) and `long_narration_that_streamed_as_thought_becomes_prose` (manager.rs, fake-claude `narration` mode with `FAKE_NARRATION_FRAME=before|after|none`); the reducer's retraction is in `store.svelte.test.ts`. Codex and ACP adapters ship reasoning and prose as distinct item kinds and never need the correction.

## Cursor CLI over ACP (2026-10-14, signed-out probe)

Cursor CLI **2026.10.14-941492e** (`cursor-agent`, also linked as `agent` by the official installer) has a hidden `acp` subcommand — absent from the top-level `--help`, described by `cursor-agent acp --help` as "Start the Cursor Agent as an ACP (Agent Client Protocol) server". Chimaera uses it through the shared adapter rather than the `-p --output-format stream-json` print mode: print mode runs one prompt per process with no permission round-trip (`-f`/`--yolo` or an allow-list decide), no mid-turn cancellation and no session controls, while ACP gives the same approval, cancel, queue and resume surface as Grok and Antigravity.

Probed on this machine while signed out (no account was created and no login performed):

- `initialize` → `protocolVersion: 1`; `agentCapabilities` = `loadSession: true`, `mcpCapabilities {http, sse}`, `promptCapabilities {image: true, audio: false, embeddedContext: false}`, `sessionCapabilities {list: {}}` — no `resume`, so a reopened chat uses `session/load`, whose history replay arrives during the handshake and is discarded there (Chimaera's journal owns the transcript). One auth method: `cursor_login` ("Authenticate using existing Cursor login credentials. Run 'agent login' first if not logged in.").
- `authenticate {methodId: "cursor_login"}` while signed out does NOT fail fast: it starts Cursor's browser login. With `NO_OPEN_BROWSER=1` it answers `-32602 Invalid params` with `data.message` "Failed to open browser for login. Please visit: https://cursor.com/ loginDeepControl?challenge=…" — a one-time challenge owned by that process. The daemon sets `NO_OPEN_BROWSER=1` on every Cursor chat spawn, and the adapter's `sign_in` hint replaces the error: "Cursor CLI is not signed in on this host. Run `cursor-agent login` in a terminal, then start the chat again."
- `session/new` without authentication → `-32000 Authentication required`.

From Cursor's documentation (https://cursor.com/docs/cli/acp), pending a signed-in run: modes are `agent`, `plan` and `ask`; permission options are `allow-once`, `allow-always`, `reject-once`; MCP servers come from `.cursor/mcp.json` (team dashboard servers are not loaded over ACP). Cursor also sends extension methods. `cursor/update_todos`, `cursor/task` and `cursor/generate_image` are notifications and are ignored. `cursor/ask_question` and `cursor/create_plan` are BLOCKING requests; the adapter refuses them with `-32601` like any unsupported client method and journals a Notice pointing at the terminal view, because their reply shapes are documented but unverified. The modes/models a session offers come only from its own `session/new` result and `configOptions`; nothing is manufactured (`cursor_offers_only_what_its_session_advertises`).

Live verification is opt-in and pending a maintainer `cursor-agent login`: `CHIMAERA_TEST_CURSOR=$(command -v cursor-agent) cargo test -p chimaera-agent --test acp_live cursor -- --ignored --nocapture` (bills tiny turns). Until then `TESTED_CURSOR_VERSION` pins the build whose handshake was probed, not a verified turn wire.

## Pass 44 (2026-10-14 — live probes claude 2.1.300 + codex 0.162.1): reaching an agent's main thread while it waits on a subagent. ADOPTED.

Issue #277: a message from another agent reached a working agent "at its next step", and an agent waiting on a long subagent has no next step until the subagent returns. Every probe ran the same scene: a raw client spawns the CLI (claude: Haiku over `-p` stream-json, `--dangerously-skip-permissions`; codex: `codex app-server`, `gpt-5.6-sol`, `approvalPolicy: never`), asks it to delegate to one subagent that sleeps 70–200 s and to wait for it, and injects a message 15–20 s after the subagent started. "Read" is the moment the parent's main thread took the message in (`command_lifecycle started` / the steer's `userMessage` item / the hook's answer), not the moment the client wrote it.

#### Claude 2.1.300

| Injected while the parent waits on a FOREGROUND subagent | Parent read it | Subagent |
|---|---|---|
| stdin `user`, `priority: "next"` | only when the subagent returned (queued 18.2 s, `started` 143.0 s) | finished normally |
| stdin `user` with `origin: {kind: "peer", from, name, fromMode}` (the desktop app's cross-session envelope), `"next"` | same lane as `"next"`: it is a queued command | — (that run's subagent ended early; the frame is accepted) |
| stdin `user`, `priority: "now"` | when the subagent's running tool call ended (60 s later), as a NEW turn | **stopped** (`task_notification {status: "stopped"}`, Agent result "[Request interrupted by user for tool use]") |
| `"next"` + `interrupt {send_now: true, message_uuid}` | at once (18.4 s), as a new turn | **stopped**: receipt `{send_now: "stopped"}`, `error_during_execution` |
| `"next"` with `CLAUDE_AUTO_BACKGROUND_TASKS=1` | 123.3 s: the CLI moves a foreground agent to the background after 120 s, and the queued message rides the returned call | kept running |
| **`background_tasks {tool_use_id: <the Agent call>}`** | **at once (18.3 → 18.4 s)** | **kept running; its result came back as the CLI's own notification turn (98.8 s)** |

- **The carrier: the `background_tasks` control (Ctrl-B) on the parent's Agent call.** The schema text: "Backgrounds in-flight foreground tasks (Bash commands and subagents). With tool_use_id, targets the single task started by that tool_use block … Each blocking tool call returns immediately with a 'running in the background' tool_result and the turn continues; the task keeps running and emits a task_notification when it settles." Live: `control_response {backgrounded: true}`, `task_updated {patch: {is_backgrounded: true}}`, `background_tasks_changed` listing the `local_agent`, then the Agent `tool_result` "Async agent launched successfully. …" (the frame's `tool_use_result` is `{isAsync: true, status: "async_launched", agentId, …}`), all within 0.1 s. **The parent's own PostToolUse hook fires for that call** (no `agent_id`; `tool_response.isAsync: true`) — the hook carrier's next step, so a message rides it as `additionalContext` with the existing claim-once path. In `-p` the parent then ended its turn; when the subagent finished, the CLI started a turn on its own task notification (`system/init`, the report) — the CLI's wake, not a daemon one.
- **No queued-input lane reaches a blocked parent.** The CLI drains its queue (stdin messages, peer messages, its own task notifications) only between main-thread steps. The desktop app's cross-session peer delivery rides the same queue; its sender is told the message is held "(a turn is in progress there …) and runs it when that clears".
- **The CLI's own mover is gated off.** 2.1.300 has a "followup-backgrounds-subagent" watcher that moves foreground subagents to the background for a person's queued message. It runs only under `CLAUDE_AUTO_BACKGROUND_TASKS` and a server flag that was off for this account; with the env alone, nothing moved at 18 s (the 120 s auto-background did). Not adopted: the env changes every foreground agent's and command's lifetime for the user, and the flag is not the host's to set.
- **`priority: "now"` / Send now are not carriers here:** both end the subagent the turn waits on.
- Haiku, reading a mid-turn `"next"` message folded into a tool result, twice said it came "from the tool output, not from you" and ignored an instruction in it. Chimaera's messages are framed as information from another agent, which is what they are.
- `--verbose` stream-json also showed the user's global hooks (`hook_started`/`hook_response`) — unrelated.

#### Codex 0.162.1

- **A `turn/steer` ends the parent's collab `wait` at once.** Two runs, the same frames: `turn/steer` → `{turnId}` (0.1 s) → `item/completed {collabAgentToolCall, tool: "wait", status: "completed", receiverThreadIds: [], agentsStates: {}}` → `item/started`/`item/completed {userMessage, clientId: <ours>}` (0.1–0.2 s after the steer) → the parent's `agentMessage` answering it (3 s) → a NEW `collabAgentToolCall {tool: "wait", status: "inProgress"}`. The child thread's `sleep 75` kept running and finished on schedule (85 s); the parent's turn completed after it. So the existing `SendIfRunning` steer already reaches a codex parent waiting on subagents; the issue's "read at its next step" delay is real only while the parent runs a long command itself (Pass 38: a steer lands after the `commandExecution` completes).
- Spawning shows as `subAgentActivity` items (no collab item for the spawn itself); only `wait` is a `collabAgentToolCall` row (as in 0.156.1).
- One of three runs stalled after the steer: the child emitted one reasoning item and nothing more for 250 s (no command completion). Not reproduced in two later runs; recorded, not understood.

#### ACP (Antigravity, Grok, Cursor)

No mid-turn input on ACP v1 (`session/prompt` is one at a time) and no subagent surface (Pass 42): unchanged — a message to a busy ACP chat waits for the turn to end and then meets the wake policy.

#### ADOPTED

- **Engine (`lib.rs`):** a main-thread fold beside `BackgroundWork` — the running turn's start and its open `cross_turn: false` tool calls, each classed `Subagent` (claude `Agent`/`Task`; codex collab `wait`, by `codex::COLLAB_WAIT_TITLE`), `Command` (Execute) or `Tool`; claude's synthesized `task:` rows are not blocking calls. `ChatManager::main_wait(id)` reads it; it is not on the session-list wire.
- **`AgentCommand::BackgroundTool` gains `for_message`** (additive, serde-defaulted false): the claude driver's notice says "subagent moved to the background to read a message from another agent; it keeps working", and a call that returned first (`backgrounded: false`) says nothing.
- **Daemon (`comms.rs`):** with `agents.communication.freeSubagents` on (default OFF — it changes the user's turn, and the subagent's result then lands in a separate CLI-started turn), a direct message (or Mastermind direction, after its send is accepted) to a claude chat whose turn waits on foreground subagents moves each to the background, so the parent's PostToolUse carries the message (`Plan::Free`); off, the hook carrier waits for the subagent and the sender is told so. Codex chats keep the steer. `message_agent` waits up to 8 s for such a message to be read and says whether it was; otherwise it names what the reader waits on and since when ("it's running a command (12 min: cargo test); it reads this when that command ends"). `workspace_agents` shows "working: waiting on a subagent (4 min: audit the loader)" and how a message reaches it. Claude terminals follow their own PreToolUse/PostToolUse hooks for the same words; nothing can free a terminal's subagent, so the sender is told it reads the message when the subagent returns. The Timeline note's `delivery` gains `"now"`. Broadcasts never move anyone's subagent.
- Claim-once, never into a subagent, and the wake policy are unchanged: the backgrounding opens no turn, the hook carrier is the existing one, and a subagent's hooks still never carry a message.

#### Gate (Pass 44)

- Hermetic: `lib.rs` `main_thread_names_what_the_running_turn_waits_on`; claude `background_for_a_message_says_why_and_stays_quiet_when_raced`; server `comms::tests::a_subagent_wait_is_passed_where_the_runtime_allows_it`, `tests::comms::a_terminal_waiting_on_a_subagent_is_named_and_reads_when_it_returns`; live `claude_background_tasks_frees_a_parent_waiting_on_a_subagent`, `codex_steer_ends_a_parent_wait_on_a_subagent`.
- Live, isolated daemon: see docs/features/agent-communication.md "Verified live (2026-10-14)".
- `just chat-smoke` on claude 2.1.300 + codex 0.162.1: 31/31. The `TESTED_*_VERSION` pins are already 2.1.300 and 0.162.1 (set by Pass 43).

## Pass 45 (2026-10-15 — live probes cursor-agent 2026.10.14-941492e, grok 1.0.46, agy-acp 1.2.1): chimaera's pre-allowed tools on ACP, and Cursor's to-do list. ADOPTED.

Two gaps the batch review found: every pre-allowed chimaera tool (`mcp::ALWAYS_ALLOWED_TOOLS`: `notify`, the document tools, `open_browser`, `update_plan`) still raised a permission card in an ACP chat — ACP has no pre-allow config, Codex's `SpawnSpec.mcp_auto_approve` was Codex-only, and the ACP driver surfaced every `session/request_permission` — and Cursor's own to-do list (`cursor/update_todos`) was answered `-32601` and drawn nowhere. Both needed the frames.

**Method.** A raw ACP client ran the adapter's own sequence (`initialize` with no fs/terminal capabilities, `authenticate {methodId, _meta.headless}`, `session/new {cwd, mcpServers}` with the entry the daemon sends — `{type: "http", name: "chimaera", url, headers: [{name: "Authorization", value: "Bearer …"}]}`) against a stand-in streamable-HTTP MCP server named `chimaera` offering `notify`, `open_browser`, `document_guide` and `list_terminals`, and asked each agent for the three calls in order. The shapes below are the agents', not the server's; the same calls then ran through the isolated daemon against the real endpoint (the gate). All three honored the stdin `mcpServers` entry: Cursor sent `Authorization: Bearer …` with `clientInfo {name: "Cursor", version: "1.0.0"}` and MCP `protocolVersion: "2025-11-25"` (its docs name `.cursor/mcp.json` as the source; the session's list works too), Grok and Antigravity likewise. Agy-acp must be launched by its resolved path: through the managed `agy-acp` symlink alone, `session/new` fails `-32603 "Could not find default localharness binary"` (the daemon's launcher already resolves it).

### The permission request for an MCP tool, per agent

Every agent names the server and the tool, each in its own place; the title alone is never enough, because the model's tool name is interpolated into it verbatim.

**Antigravity (agy-acp 1.2.1)** — structured `_meta`; the title is `<server>_<tool>`; the request's `toolCall` equals the preceding `tool_call` update:

```json
{"jsonrpc":"2.0","id":0,"method":"session/request_permission","params":{"sessionId":"ee4a…","toolCall":{"toolCallId":"cab0087fdc5748f3b428d0cc480cd5a7","kind":"other","status":"pending","title":"chimaera_notify","content":[],"rawInput":{"arguments":{"text":"hello from probe"},"text":"hello from probe"},"_meta":{"mcp":{"tool":"notify","server":"chimaera"},"is_mcp_tool_call":true}},"options":[{"optionId":"allow_always","name":"Allow Always","kind":"allow_always"},{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"deny","name":"Deny","kind":"reject_once"}]}}
```

**Grok Build 1.0.46** — an MCP call is its `use_tool` tool: `rawInput {variant: "UseTool", tool_name: "<server>__<tool>", tool_input}` under `_meta["x.ai/tool"].kind == "use_tool"`, the title repeating `tool_name`. (The `tool_call` update that precedes it has `title: "use_tool"` and the unprefixed `rawInput`; a `tool_call_update` then renames it; the completed update's `rawOutput` carries `{type: "MCP", tool_name, server_name}`.)

```json
{"jsonrpc":"2.0","id":0,"method":"session/request_permission","params":{"sessionId":"01a1…","toolCall":{"toolCallId":"call-a49db86c-3bb4-445f-887b-27c3370ef139-1","kind":"other","title":"chimaera__notify","rawInput":{"variant":"UseTool","tool_name":"chimaera__notify","tool_input":{"text":"hello from probe"}},"_meta":{"x.ai/tool":{"version":1,"name":"use_tool","kind":"use_tool","namespace":"grok_build","label":"Use Tool","read_only":false}}},"options":[{"optionId":"always-allow","name":"always allow","kind":"allow_always"},{"optionId":"allow-once","name":"allow once","kind":"allow_once"},{"optionId":"reject-once","name":"reject once","kind":"reject_once"}]}}
```

**Cursor CLI 2026.10.14** — the request's `toolCall` has NO `rawInput` (only a `content` text block with the arguments as a JSON fence) and its title is `<server>-<tool>: <tool>`; the server and tool are named by the `tool_call_update` that precedes it, same `toolCallId` (which contains a newline). The row opens as `tool_call {title: "MCP: tool", rawInput: {}}`, then:

```json
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"e787…","update":{"sessionUpdate":"tool_call_update","toolCallId":"call-dff99f2e-b536-4ea5-82b2-409a16e88c4c-1\nfc_77bc5181-0275-9386-833a-574b551b67aa_0","title":"chimaera: notify","rawInput":{"providerIdentifier":"chimaera","toolName":"notify","args":{"text":"hello from probe"}}}}}
{"jsonrpc":"2.0","id":0,"method":"session/request_permission","params":{"sessionId":"e787…","toolCall":{"toolCallId":"call-dff99f2e-b536-4ea5-82b2-409a16e88c4c-1\nfc_77bc5181-0275-9386-833a-574b551b67aa_0","title":"chimaera-notify: notify","kind":"other","status":"pending","content":[{"type":"content","content":{"type":"text","text":"```json\n{\n  \"text\": \"hello from probe\"\n}\n```"}}]},"options":[{"optionId":"allow-once","name":"Allow once","kind":"allow_once"},{"optionId":"allow-always","name":"Allow always","kind":"allow_always"},{"optionId":"reject-once","name":"Reject","kind":"reject_once"}]}}
```

Cursor's completed update: `{"status":"completed","rawOutput":{"success":true}}`. Grok's: `{"status":"completed","rawOutput":{"type":"MCP","tool_name":"notify","server_name":"chimaera","output":{"OkayOutput":"ok"}}}`. Antigravity's carries the tool text as `content` and `rawOutput`.

### Cursor's to-do list

Cursor's built-in `TodoWrite` reaches the client as **`cursor/update_todos`, a JSON-RPC REQUEST (it has an `id`)** on this build, while [Cursor's ACP page](https://cursor.com/docs/cli/acp) calls it a notification ("Sent as a notification; no response required") and still documents a response type. Captured, three updates in one turn:

```json
{"jsonrpc":"2.0","id":0,"method":"cursor/update_todos","params":{"toolCallId":"call-e7813dbd-f14c-4d36-9bc1-581803d671d3-1\nfc_20676f0e-24ad-9ed8-8c29-cde7d2c8d719_0","todos":[{"id":"inspect","content":"inspect","status":"pending"},{"id":"draft","content":"draft","status":"pending"},{"id":"verify","content":"verify","status":"pending"}],"merge":false}}
{"jsonrpc":"2.0","id":1,"method":"cursor/update_todos","params":{"toolCallId":"call-0904…","todos":[{"id":"inspect","content":"inspect","status":"in_progress"},{"id":"draft","content":"draft","status":"pending"},{"id":"verify","content":"verify","status":"pending"}],"merge":true}}
```

- `status` is `pending | in_progress | completed | cancelled`; `merge: false` on the first write, `true` after, each time with the whole list (Cursor's own merge is by `id`).
- Each is preceded by the agent's tool row: `tool_call {title: "Update TODOs", rawInput: {_toolName: "updateTodos"}}` and `tool_call_update`s whose `rawInput.todos` carry Cursor's internal statuses (`TODO_STATUS_IN_PROGRESS`, `createdAt`, `dependencies`); the request is the documented carrier.
- **Reply:** the documented accepted outcome, `{"outcome":{"outcome":"accepted","todos":[{id, content, status}…]}}`, was answered live and the turn went on with no complaint; so did the earlier `-32601` (Cursor keeps its list itself either way). The adapter answers the accepted outcome with the list as it now holds it, and only when the frame has an id.

**Grok's plan** needs nothing new: its `todo_write` tool (`_meta["x.ai/tool"] {name: "todo_write", kind: "plan"}`, `rawInput {todos, merge}`) is followed by the ACP `plan` update (`entries: [{content, priority, status}]`) the adapter already mapped. **Antigravity** has no plan tool: asked to use one, it answered "I do not have a built-in plan, task, or todo tool." — nothing reaches the card.

### ADOPTED

- **`SpawnSpec.mcp_auto_approve` reaches the ACP adapter** (chat.rs sets the worker consent for every ACP chat: `ALWAYS_ALLOWED_TOOLS` + the workspace's `plugins::spawn_allow`, never a Mastermind tier). The adapter answers a matching `session/request_permission` with the offered **`allow_once`** option (never `allow_always`: a standing grant the agent would keep) and no `PermissionRequest`. Scoped like Codex's: one server; the tool only in the pinned shape — agy's `_meta.mcp` + title `<server>_<tool>`, Grok's `UseTool` + `use_tool` meta + title = `tool_name` split at `__`, Cursor's remembered `tool_call_update {providerIdentifier, toolName}` + title `<server>-<tool>: <tool>` — with a `[A-Za-z0-9_-]` tool charset; whole-server consent (`tools: None`, no ACP caller today) needs the structured server alone; a consent with a server match but no pinned tool tracing-warns and surfaces the ask. A shell command, a file edit, another server, a title that disagrees with the structured fields, or a request with no `allow_once` option all surface as before. Cursor's names are forgotten when the call ends and at turn end.
- **`cursor/update_todos` draws the plan card:** a `Plan` level-set with `id`s (merge by id into the session's list; a cancelled item leaves the card, which has no such state; ≤ 64), journaled like every other plan, answered `accepted`. The agent's own plan rows — Cursor's `updateTodos`, Grok's `kind: "plan"` tool — draw no transcript row, as claude's TodoWrite.
- **A renaming `tool_call_update` retitles the row.** Cursor opens every MCP call as `tool_call {title: "MCP: tool", rawInput: {}}` and Grok as `title: "use_tool"` / `"search_tool"`; each names the call on a later `tool_call_update` (`"chimaera: notify"`, `"chimaera__notify"`). The adapter keeps each open row's title, kind and locations (≤ 64, dropped when the call ends and at turn end) and, when an update carries a different one, re-emits the `ToolCall` under the same id — in progress, so the update after it still finishes the row — the way codex's file-change rows are retitled. No wire change: clients already upsert a re-emitted call by id (the chat store now also takes its kind). Titles stay `small()`-capped.
- **The MCP plan paragraph says what each ACP agent has** (`mcp.rs` `task_list_instructions`): Cursor its TodoWrite, Grok its `todo_write`, Antigravity that no tool reaches the card (so it keeps the steps in its reply).

### Gate (Pass 45)

- Hermetic (`acp.rs`): `antigravity_pre_approval_reads_the_mcp_meta_and_the_title`, `grok_pre_approval_reads_the_use_tool_input_and_the_title`, `cursor_pre_approval_needs_the_preceding_update_and_the_title_to_agree`, `cursor_update_todos_draws_the_plan_card_and_is_accepted`, `grok_plan_tool_rows_are_hidden_and_the_plan_update_draws`, `a_renaming_update_retitles_the_row`; `mcp.rs` `plan_paragraph_and_tool_follow_runtime_and_surface`.
- Live: `just chat-smoke-acp` with `CHIMAERA_TEST_GROK`, `CHIMAERA_TEST_AGY_ACP` (the resolved `.par`) and `CHIMAERA_TEST_CURSOR`; and the isolated daemon — see docs/features/chat-mode.md ("Verified live", Pass 45).

## Pass 46 (2026-10-15 — live probes codex 0.162.1): usage limits moved to `account/rateLimits/read`. ADOPTED.

The Codex limit chip and `/usage` panel had been empty: the driver read limits from `account/read`'s `result.rate_limit.{primary_window,secondary_window}` (Pass 4's shape), and on 0.162.1 `account/read` returns only `{account: {type, email, planType}, requiresOpenaiAuth, workspaceRouting}`. Both a live probe and the generated schema agree.

### The read and the rolling update

- **`account/rateLimits/read {supportsLunaReserve?, excludeResetCreditDetails?}`** → `{ordinaryUsageAllowed: bool | null, rateLimits: RateLimitSnapshot, rateLimitsByLimitId: {[limitId]: RateLimitSnapshot} | null, rateLimitResetCredits: {availableCount, credits: [...] | null} | null, accountId, rateLimitUpsell}`. `rateLimits` is the "backward-compatible single-bucket view; mirrors the historical payload". `ordinaryUsageAllowed` is the backend's verdict ("clients must not infer recovery from percentages or reset times"). `excludeResetCreditDetails: true` skips the reset-credit detail lookup "for background usage polls".
- **`RateLimitSnapshot`** = `{limitId, limitName, normalModelSlug, primary: RateLimitWindow | null, secondary: RateLimitWindow | null, credits: {hasCredits, unlimited, balance} | null, individualLimit, spendControlReached, planType, rateLimitReachedType: "rate_limit_reached" | "workspace_owner_credits_depleted" | … | null}`. **`RateLimitWindow`** = `{usedPercent (0-100), windowDurationMins | null, resetsAt (epoch s) | null}`.
- Live, a Pro account: `limitId: "codex"`, one window `{usedPercent, windowDurationMins: 10080, resetsAt}` as `primary`, `secondary: null` (no 5-hour window), `rateLimitsByLimitId` holding the same `codex` bucket.
- **`account/rateLimits/updated {rateLimits: RateLimitSnapshot}`** is a "sparse rolling rate-limit update": clients merge available values into the last read, and a null field "does not clear a previously observed value". It is account-scoped (no `threadId`), so the thread gate passes it.

### ADOPTED

- `GetUsage` (`/usage`) sends `account/rateLimits/read {excludeResetCreditDetails: true}`; `account/read` is no longer asked. The chip follows the rolling `account/rateLimits/updated`, which codex sends during every turn (live, before `turn/completed`). There is deliberately no read at turn end: one still in flight there held the app-server open long enough that an immediate resume of the thread — the driver's rewind / relaunch respawn, and the live `driver_codex_developer_note_reaches_fresh_and_resumed_threads` — was refused with `thread … already has an active writer` (reproduced twice with the read, passed twice without it).
- `RateLimits` holds the `rateLimits` bucket. A read replaces it; a rolling update merges non-null windows and a set `rateLimitReachedType`, and an update for another `limitId` is ignored.
- The chip (`RateLimit`) is the fullest window, journaled only when it changed. `limit_reached` comes from `rateLimitReachedType`, from `ordinaryUsageAllowed: false`, or from a window at 100%.
- Labels use Claude's words: ≤ 6 h → "session limit", 7 d → "weekly limit", else "Nh" / "Nd limit", and "usage limit" without a duration.
- A refused read (an API-key login) leaves the chip empty and answers `/usage` with an empty report instead of never answering.
- Multi-bucket limits (`rateLimitsByLimitId`) and reset credits are not shown.

### Gate (Pass 46)

- Hermetic (`codex.rs`): `thread_name_and_usage_limits_map` (now the read's shape), `rate_limits_follow_rolling_updates_with_no_read_at_turn_end`, `rate_limits_say_when_usage_is_refused`, `rate_limit_windows_never_repeat_a_label`, `usage_answers_even_without_plan_limits`. A live probe also showed 0.162.1 ignores an unknown param on this read, so `excludeResetCreditDetails` cannot break a build that predates it.
- Live: `codex_steer_settings_and_account_surface` now pins `account/rateLimits/read`'s snapshot and window shape. Through the isolated daemon, a Codex chat's `/usage` (no turn) went from an empty report on main to `weekly limit · 6%` plus the matching chip. The codex half of `just chat-smoke` was run.

## Pass 46 addendum (2026-10-15, live probes claude 2.1.300, codex 0.162.1, grok 1.0.46, agy 1.3.4/agy-acp 1.2.1, cursor-agent 2026.10.14): usage everywhere it can be read. ADOPTED.

- **Claude `rate_limit_event` carries both plan windows on every request:** `rate_limit_info {status ("allowed" | "allowed_warning" | "rejected"), rateLimitType, utilization 0-1, resetsAt, overageStatus, overageDisabledReason, isUsingOverage, unifiedWindows {five_hour: {utilization 0-1, resetsAt}, seven_day: {...}}}`. ADOPTED: the `RateLimit` event gains an additive `windows: [UsageWindow]` (skipped when empty; older journals carry none), filled from `unifiedWindows` (session + weekly) while the chip fields stay the window `rateLimitType` names. Codex fills `windows` from its primary/secondary.
- **Claude `get_usage` answers a bare control-only process:** `claude -p --input-format stream-json --output-format stream-json --verbose --strict-mcp-config --settings '{"disableAllHooks":true}'`, then `initialize` and `get_usage` control requests: answered in 1.7 s, no model call, `~/.claude/settings.json` untouched (mtime compared). Payload: `{session, subscription_type, rate_limits_available, rate_limits: {five_hour, seven_day: {utilization 0-100, resets_at ISO, limit_dollars, used_dollars, remaining_dollars, locked_reason}, seven_day_opus, seven_day_sonnet, …codename buckets…, extra_usage: {is_enabled, utilization, monthly_limit, used_credits, currency, disabled_reason, …}, model_scoped: [{display_name, utilization, resets_at}]}}`. ADOPTED (`claude::usage_windows`, shared by /usage and the daemon's Agent-settings read): the named windows and model-scoped ones ("weekly Fable limit"), labelled like the chip; unknown codename buckets ignored; `extra_usage` only while `is_enabled`; labels never repeat.
- **Grok** (ACP extensions, none in the spec): `_x.ai/session/info {sessionId}` → `result.result.context {used, total, usagePct, …}` (nested once more; also answers before the first turn); `_x.ai/billing {}` → `{config: {creditUsagePercent 0-100, currentPeriod: {type: "USAGE_PERIOD_TYPE_WEEKLY", start, end}, onDemandCap, onDemandUsed, prepaidBalance, …}, subscription_tier}` — answered 0.5 s after `initialize`, no session needed. ADOPTED: after each completed Grok turn the adapter asks both (context → `ContextUsage`; billing → a deduped `RateLimit` with one window, `acp::grok_billing_usage`); a refusal is silent; the daemon's Agent-settings read runs `grok agent --no-leader stdio` → `initialize` → `_x.ai/billing`.
- **Antigravity:** the ACP stream reports neither context nor usage (prompt result `{stopReason}` only). The CLI's `agy -p "/usage" --output-format json` (changelog 1.1.11: answers "without starting an agent turn, spending quota"; live `num_turns: 0`, 4 s) → `{status: "SUCCESS", command: {name: "usage", data: {groups: [{name: "Gemini Models" | "Claude and GPT models", buckets: [{id, name, window: "weekly" | "5h", remaining_fraction 0-1, reset_time ISO}]}]}}}`; an untouched bucket's `reset_time` is "now + window" (it moved between reads). ADOPTED for the Agent-settings read only ("Gemini session limit"; no reset time while `remaining_fraction` is 1).
- **Cursor:** nothing a host can read — no `usage_update`, no `_meta` usage, no usage subcommand (its TUI's usage panel calls Cursor's own servers). Nothing shown.
- **ACP `usage_update`** (`{used, size, cost?}`, stable since schema 1.25.0; `PromptResponse.usage` still unstable): ADOPTED generically as `ContextUsage`; none of the three agents sends it yet.
- Gate: hermetic `claude::tests::{rate_limit_event_carries_both_plan_windows, usage_windows_label_like_the_chip_and_never_repeat}`, `acp::tests::{usage_update_is_the_context_window_for_any_agent, grok_reports_its_context_and_credit_window_after_a_turn, other_acp_agents_ask_nothing_after_a_turn}`, `agent_probe::usage::tests::*`; live: the route answered real windows for all four agents through the isolated daemon; `just chat-smoke` and `just chat-smoke-acp`.

## Pass 47 (2026-10-15 — live probes claude 2.1.300, codex 0.162.1): loops and goals — work that resumes the agent on its own. ADOPTED.

Claude's `/loop` (a self-paced `ScheduleWakeup`, or `CronCreate` jobs for an interval), Claude's `/goal` and Codex's thread goals all ran in chat, but nothing showed a pending wakeup or job, a woken turn read only "Resumed on its own", an idle chat between ticks looked finished, a restart silently ended a loop, and Codex `thread/goal/*` fell through. The facts below are what the surface is built on.

**Method.** Raw probes with the driver's own argv (`-p` stream-json, `--permission-prompt-tool stdio`, plus `--include-hook-events`) on a scratch cwd, driven from a FIFO, every frame logged with a timestamp; a `--resume` of the same session afterwards; the native transcript read for the records stdout lacks; the 2.1.300 binary grepped where a behavior had no frame. Codex: a raw `app-server` client (`experimentalApi`, `gpt-5.6-luna`) setting, pausing, resuming and clearing a goal. **The probing shell had `CLAUDE_CODE_DISABLE_CRON` set** (Claude Code's own desktop host sets it for its children): the probes and `just chat-smoke` scrub every `CLAUDE*` variable, or a child CLI has no loops at all.

### Claude: `/loop`

- `/loop <prompt>` with no interval: the bundled skill calls `ScheduleWakeup {delaySeconds 60–3600, reason, prompt, noop}` each tick. Result: `tool_use_result {scheduledFor (epoch ms), clampedDelaySeconds, wasClamped}`; the text says "Next wakeup scheduled for 17:00:00 (in 63s)". **Claude rounds up to the next minute**: 60 s asked at :56 fires at :00 (63 s), 60 s asked at :01 fires the minute after (119 s). `scheduledFor` is the truth. A wakeup fired ~3 s before it.
- `{stop: true}` → `{scheduledFor: 0, clampedDelaySeconds: 0, wasClamped: false, stopped: true, cancelledWakeups: N}`; it ends a dynamic loop only (its text: a fixed-interval loop "is NOT stopped by this call — cancel it with CronDelete").
- `/loop 1m <prompt>`: `ToolSearch select:CronCreate`, then `CronCreate {cron: "*/1 * * * *", prompt, recurring: true}` → `{id: "f2143f41", humanSchedule: "Every minute", recurring, durable: false, nextFireAt: 1792108888368.6433}` (a float). Recurring jobs are **jittered by a stable per-job offset**: +28.37 s on an every-minute job, +30 min on `17 3 * * *` ("Every day at 3:17 AM. Next run: Oct 16 3:47am"). The model has sent `recurring: "true"` (a string); the job was still recurring. Jobs are session-only and expire 7 days on.
- `CronList` → `{jobs: [{id, cron, humanSchedule, prompt, recurring, durable, nextFireAt}]}` (the whole set); `CronDelete {id}` → `{id}`.
- **A fired wakeup or job opens a turn no message started**: `command_lifecycle {state: "started", command_uuid: <unminted>}`, a fresh `system/init`, the turn, `result`, `command_lifecycle {state: "completed"}` — no `user` frame, nothing naming the trigger.
- No control request lists, reports or cancels loops; the skill tells the model to stop when "the user asked you to stop". If a tick ends without rescheduling or stopping, the CLI arms one hidden **keepalive** wakeup (1200 s, budget 1; `[loop] keepalive armed`) with no frame.
- **`--resume` restores the session's jobs** (CronList in the resumed process listed the job) **but not a pending wakeup**: the binary has a "re-armed pending wakeup … after resume" path, yet a wakeup due 13 minutes after a resume never fired in the resumed `-p` process.
- **Durable jobs are not available here.** `CronCreate {durable: true}` would write the job to the project's `.claude/scheduled_tasks.json`, which outlives the process; a one-shot missed while Claude was closed is offered for catch-up on the next launch. That is gated by the server-side flag `tengu_kairos_cron_durable` (the binary's fallback is on). For the probing account it is off: a `durable: true` call (haiku, `-p`) answered "Session-only (not written to disk, dies when Claude exits)", wrote no tasks file, and the job fired in its own session only. With the flag off, the tool's schema tells the model `durable` "has no effect". The CLI still writes a project scheduler lock, `.claude/scheduled_tasks.lock` `{sessionId, pid, procStart, acquiredAt}`. Chimaera treats every job as session-only and reads neither file. The tasks file's shape and which session runs another session's durable job were not observed, so neither is assumed.
- **`/schedule` (alias `/routines`) is not a loop.** It manages cloud agents that run on a cron in Anthropic's cloud (the `RemoteTrigger` tool over claude.ai's API). Each run is its own cloud session and never resumes this chat, so there is nothing for the chat's schedule. The tool call shows as an ordinary row.

### Claude: `/goal`

- `/goal <condition>` answers locally: a `<synthetic>` assistant frame "Goal set: <condition>" carrying `local_command_run {command: "goal", args}` (and `local_command_source`), then the model starts working in the same turn. The condition is capped at 4000 characters.
- The goal is a session Stop hook a small model checks each time the agent stops. **A failed check reaches stdout as a `user` frame with `isSynthetic: true`**: `"Stop hook feedback:\n[<condition>]: <reason>"`, and the model goes on in the same turn (no `--include-hook-events` needed; any Stop hook's feedback has the same envelope with its own command in the brackets).
- **Achieved, or could not be achieved, never reaches stdout**: the turn just ends. Only the native transcript records it — `attachment {type: "goal_status", met: true, condition, reason, iterations, durationMs, tokens}`, `failed: true` for an impossible one, `met: false` for each failed check, `sentinel: true` at set. `active_goal` frames exist in the binary but are not emitted to this host.
- `/goal clear|stop|off|reset|none|cancel` → "Goal cleared: <condition>" (or "No goal set"); bare `/goal` → "Goal active: <condition> (N turns)" plus "Last check: …", or "(not yet evaluated)" before a check. Each is a local command that still enters the model's context, so the driver never polls it.
- An interrupted turn leaves the goal set, and **`--resume` keeps it** ("Goal active: … (not yet evaluated)" in the resumed process). `system/notification {key: "stop-hook-block-cap", text}` says the check blocked the stop too often and the turn ended anyway (the goal stays).
- Claude's own words: "Goal achieved", "Goal could not be achieved", "Goal not yet met… continuing"; it counts checks as "turns".

### Codex: thread goals

- `thread/goal/get {threadId}` → `{goal: null | {threadId, objective, status, tokenBudget, tokensUsed, timeUsedSeconds, createdAt (epoch s), updatedAt}}`. `thread/goal/set {threadId, origin: "user", objective?, status?, tokenBudget?}` → `{goal}` + `thread/goal/updated {threadId, turnId|null, goal}`. Status: `active | paused | blocked | usageLimited | budgetLimited | complete`.
- An active goal starts a turn at once, and **the server starts continuation turns itself**, back to back (no userMessage item), until the model marks it `complete`. `thread/goal/updated` arrives after every tool call with growing `tokensUsed`/`timeUsedSeconds`.
- **Setting a new objective on a `complete` goal keeps `status: complete`, the old tokens and `createdAt`**: clear first for a fresh goal.
- `{status: "paused"}` stops continuations; `{status: "active"}` resumes and starts a turn immediately. `thread/goal/clear` → `{cleared: true}` + `thread/goal/cleared {threadId}`; a running turn finishes, none follows.
- `turn/interrupt` does NOT pause a goal (the TUI also sends `{status: "paused"}` on Stop). Codex's TUI: "Usage: /goal [<objective>|clear|edit|pause|resume]", "Goal paused (/goal resume)", "Goal stalled", "Goal hit usage limit", "Goal budget reached", "Goal achieved".
- The model's `clock.sleep` arrives as `sleep {id, durationMs}` items.
- **No scheduled work on this wire beyond goals.** None of the app-server's 244 methods and notifications in the generated schema (`codex app-server generate-json-schema --experimental`) creates, lists or runs a schedule. Codex's automations ("scheduled follow-ups", "scheduled automations" in its usage breakdown) belong to the Codex app and cloud. Plugins may declare `scheduledTasks` (`{key, name, prompt, schedule: hourly {intervalHours, days?} | daily {time} | weekdays {time} | weekly …}`), which appear only in `plugin/read` details. The app-server never runs them.

### ADOPTED

- **Events** (`model.rs`, additive): `Schedule {wakeup?, jobs}` — a level-set of claude's pending wakeup (`at_ms` = `scheduledFor`, `scheduled_at_ms`, reason, prompt) and session jobs (id, cron, `schedule` = `humanSchedule`, prompt, recurring, `next_at_ms`, `created_at_ms`; ≤ 50); `Goal {goal?, ended?}` — latest-wins state in the agent's own status word, plus a one-shot `ended {outcome: achieved|failed|cleared, objective, reason, turns, tokens, duration_secs}`; `TurnCause {turn_id, kind: wakeup|job|goal, detail, schedule}` right after the turn's `TurnStarted`. Commands `SetGoal {objective, token_budget?}`, `PauseGoal`, `ResumeGoal`, `ClearGoal` (codex capabilities `set_goal`, `pause_goal`, `resume_goal`, `clear_goal`).
- **Claude** (`autonomy.rs`, fed by `claude.rs`): the tracker keeps the schedule from the tools' calls and structured results (a failed call changes nothing; CronList is the whole truth; a job's jitter is learned at creation and its next run computed after each fire by `cron.rs`, a 5-field local-time cron with DST-safe stepping). A `command_lifecycle started` for a uuid the driver never minted, while idle, marks the next turn as the CLI's own; when it opens, the earliest item due (up to 2 minutes early) is what fired — a wakeup is spent, a recurring job moves on, a one-shot job leaves — and nothing due (a monitor, the keepalive) means no cause. `/goal`'s replies set and clear the goal (their prose is not repeated); a synthetic Stop-hook frame whose brackets hold the goal's condition counts a check; a "Goal active" status reply adopts a goal the driver never saw set; synthetic user frames never read as Remote Control messages. `stop-hook-block-cap` becomes a Notice.
- **The goal's end** (`chimaera-server/src/goal_outcome.rs`): after a Claude turn completes with a goal active, the daemon reads the transcript's tail (≤ 1 MiB, off the reactor, three tries) for the goal's latest `goal_status` and journals `Goal {ended: achieved|failed}` through `annotate`; a "not met" record leaves the goal set.
- **Codex** (`codex.rs`): `thread/goal/updated|cleared` for its own thread map to `Goal` (status verbatim; tokens/time throttled to one event per 10 s, flushed at turn end; the move into `complete` ends it `achieved` once); the goal is read once the thread opens; a server-started turn while the goal is active carries `TurnCause goal`; `SetGoal` clears an existing goal first; the user's Stop pauses an active goal before interrupting (a Send-now interrupt does not); `sleep` items draw a "sleep: 5m 00s" row.
- **Session row and notices**: `ChatInfo.next_wake {at_ms, from_ms, label, count}` and `goal {objective, status}` ride the chat row; the turn-end "done" notice is held while anything is scheduled, so a loop's notice is its last tick's.
- **Restart**: `Carryover` keeps the wakeup, the jobs and the goal (without counters). A lost wakeup counts as interrupted work: the pick-up message names it ("…due in 6 minutes" / "which came due 2 minutes ago") and asks the agent to reschedule it with ScheduleWakeup; claude's jobs and goal seed the new driver (`SpawnSpec.carried_jobs`, `carried_goal`) — only when the spawn resumes the conversation (`SpawnSpec.resumes`; a resurrection whose transcript is gone starts fresh and carries nothing), and, for a Claude respawn the ledger did not seed (a view switch, a relaunch, a reopen), from the journal's last `Goal` and `Schedule` (`Journal::reopened`). The manager journals `Schedule {jobs}` and `Goal` at every spawn ahead of the driver's events (a dead wakeup never survives into the new process's view; Codex re-reads its thread's goal).

### Gate (Pass 47)

- Hermetic: `autonomy.rs` (7 tests: wakeups, stop, jitter and next run, delete/list level-set, one-shot and expiry, goal set/check/clear, status resync and adoption), `cron.rs` (10), `claude.rs` `a_fired_wakeup_opens_a_turn_named_by_its_reason`, `only_an_unsent_command_with_something_due_is_a_wake`, `goal_set_check_and_clear_map_from_the_cli_frames`, the codex goal tests (`goal_updates_map_the_status_verbatim_and_ignore_other_threads` … `sleep_items_render_a_waiting_row`), `tests/manager.rs` `a_loop_wakeup_fires_as_a_named_turn_and_the_row_knows_whats_next` (fake-claude `loop`) and `a_resumed_respawn_keeps_its_jobs_and_a_fresh_one_does_not`, `journal.rs` `reopening_remembers_the_last_goal_and_jobs`, `claude.rs` `a_stale_cli_command_never_names_a_later_turn`, `tests/wire_contract.rs` `loop_and_goal_wire_shapes_are_additive`, `chimaera-server` `goal_outcome` (3) and `restart_message_asks_to_reschedule_a_lost_wakeup`.
- Live: `just chat-smoke` adds `claude_wakeup_fires_as_a_named_turn`, `claude_goal_sets_and_clears`, `codex_goal_sets_pauses_and_clears`.

## Pass 48 — 2026-10-16: native Codex task tool at thread open

Installed Codex 0.158.0; `TESTED_CODEX_VERSION` remains 0.162.1. Generated the installed CLI's experimental JSON schema before editing the driver; start, resume and fork accept the `config` map. The [official configuration schema](https://developers.openai.com/codex/config-schema.json) describes `tools.update_plan.enabled`, default false.

### Findings and adoption

- A new thread had no native `update_plan`. An app-server launch override `tools.update_plan.enabled=true` appeared in `config/read` but still left the tool absent. The boolean form `tools.update_plan=true` fails config parsing.
- Opening the thread with `config: {"tools.update_plan.enabled": true}` enabled the native tool. With no Chimaera MCP configured, a two-step arithmetic turn emitted three `turn/plan/updated` level-sets through both-completed before its final reply.
- `thread_open_request` sets this thread configuration on start, resume and fork; its hermetic test covers all three and portable context. Codex gets no Chimaera MCP task tool. Existing native plan mapping and the daemon–UI wire are unchanged.
- Chat instructions require agents to update a list they created or used before the final reply, leaving unfinished work pending and only genuinely running work in progress. A simple reply needs no new list.

### Gate (Pass 48)

- Native task-tool regression passed against installed Codex 0.158.0: three native plan updates through completion, no Chimaera MCP task tool. The rebuilt isolated daemon also passed a real Codex turn: Chimaera `list_terminals` worked, then the native plan advanced through three updates to both done before the final reply. Thread config preserves the workbench MCP connection.
- `just chat-smoke` against Claude 2.1.300 and Codex 0.158.0: 34 passed, one Codex instant-steering case was blocked before its first response. Isolated retries exposed the native HTTP 400: `gpt-6.1-sol` is not supported with the signed-in ChatGPT account on this installed CLI; its model metadata was also absent. The test retains its requested model and now logs the diagnostic instead of hiding the cause behind `turn failed`. An initial attempt was blocked by expired Claude authentication; the user refreshed it before the full run.
- Real Claude chat through the isolated daemon: its task tool emitted in-progress/pending → done/in-progress → done/done before the final reply.
- UI: svelte-check clean, 2,877 tests passed (3 skipped), production build passed. The real UI and a gallery of all 32 activity combinations were inspected, including agents alone, a background agent alone, narrow overflow and keyboard access.
- Final `RUST_TEST_THREADS=1 just check` passed with normal host access: formatting, both workspace clippy checks, all daemon and plugin workspace tests (including all 1,004 server tests), and unchanged wire fixtures. Earlier concurrent runs intermittently timed out in existing Slurm subprocess tests; those passed in the serial run. The installer completion-watcher test timed out in earlier restricted runs, then passed both alone with normal host access and in the final full gate. No production timeout or installer code changed.

- Isolated preview resource check after verification: ~28 MiB RSS, 0.0% CPU at idle. Preview ownership: this verification run owns the isolated daemon on port 52328 and the component gallery on port 57924.

## Pass 49 (2026-10-23 — live probes claude 2.1.302 + codex 0.162.1): Stop ends subagents and workflows, not commands. ADOPTED (UI only).

Issue #343 asked for a confirmation before Esc or Stop also ends background work. A confirmation that names work the Stop leaves running, or misses work it ends, is worse than none, so each kind was probed.

**Method.** Claude: a raw client with the driver's stream-json flags (`--model haiku`, `--dangerously-skip-permissions`, every `CLAUDE*` variable scrubbed) asked for, in one turn, a `run_in_background` Bash (`sleep 301`), a Monitor, a background Agent whose own Bash ran `perl -e 'sleep 303'`, a `CronCreate` job, a `ScheduleWakeup`, and then a foreground `perl -e 'sleep 120'`. The client sent a plain `interrupt` five seconds after the foreground command's `task_started`, logged every frame, checked `ps` for the marker sleeps, and then asked for `CronList` in a second turn. Two more runs used the same steps: a Workflow (one agent running `perl -e 'sleep 307'`) beside the foreground command, and one Agent call with no `run_in_background`. Codex: the real `codex app-server` with an isolated `CODEX_HOME` whose model provider is a local scripted Responses server (no billing). The parent ran `perl -e 'sleep 305'` with `yield_time_ms: 500` (a background terminal), spawned one agent with `multi_agent_v1.spawn_agent` (the child ran `perl -e 'sleep 12'`, and `sleep 306` in a second run), then ran `perl -e 'sleep 120'`. The client sent the driver's `turn/interrupt` and called `thread/backgroundTerminals/list` before and after it.

### Claude 2.1.302

| Running at the Stop | After the plain `interrupt` |
|---|---|
| foreground Bash | stopped (`task_notification {status: "stopped"}`, the "doesn't want to proceed" result) |
| background Agent (`local_agent`) and its own Bash | **killed**: `task_updated {status: "killed"}`, `task_notification {status: "stopped"}`, the lane leaves `background_tasks_changed`, all before the receipt `{still_queued: []}` |
| Workflow (`local_workflow`) and its agent's Bash | **killed** the same way; `background_tasks_changed {tasks: []}`; no marker process left |
| `run_in_background` Bash | **kept running**: still in the set, `sleep 301` alive after a second turn; it stopped only when stdin closed and the process exited |
| Monitor | **kept running**, the same way |
| `CronCreate` job, `ScheduleWakeup` | **kept**: the next turn's `CronList` listed the job and the wakeup (as a one-shot job) |

- In `-p` an Agent call without `run_in_background` launched as a background agent (`is_backgrounded: true`, "Async agent launched"), and the turn ended (as Pass 42 noted). A plain `interrupt` sent after that, with no turn running, still killed the agent.
- The Bash tool now refuses a standalone foreground `sleep N` ("Blocked: standalone sleep N. …"); probes use `perl -e 'sleep N'`.
- The CLI's schema says Send now "ends no background task, subscription or other thing outside the running turn that a Stop ends". The probes show that a Stop does not end background commands, Monitor watches or the schedule.

### Codex 0.162.1

- `turn/interrupt` → `{}`, then the parent's `turn/completed {status: "interrupted"}` at once. The child's turn ran on: its command finished on schedule 10 s later, it asked the model again, and its `turn/completed {completed}` arrived. `thread/backgroundTerminals/list` listed the parent's `sleep 305` and its interrupted `sleep 120` both before and after the interrupt, and `ps` agreed. Everything ended when the app-server's stdin closed.
- With `features.multi_agent` the spawn arrived as `collabAgentToolCall {tool: "spawnAgent"}` `item/started` / `item/completed`, with no `subAgentActivity` marker, so the driver drew no Agent row for the child. Not pursued here.
- Chimaera's Stop also pauses an active goal before it interrupts (Pass 47). The goal stays and can be resumed.

### ACP

No subagent or background surface (Pass 42; Pass 44): a Stop ends only the turn.

### ADOPTED

- `web-ui/src/lib/chat/stopConfirm.ts`: what a Stop would end besides the turn. It counts non-ambient `local_agent` lanes (background agents; a foreground agent becomes one only when moved to the background, Pass 44) and `local_workflow` lanes. It never counts the step the turn is on (a command, or the foreground subagent it waits on: the maintainer's call, since that is what a Stop is pressed to end), `local_bash` (commands and Monitor watches), the schedule, or Codex's process-owned agents. `remote_agent` stays out until probed. The rules follow the event shapes, not the agent's brand.
- Esc in the composer, the composer's Stop and the header's Stop: when that count is non-zero, the first press shows one line above the stop control ("Also stops 2 subagents · Esc again to stop") and gives the Stop buttons the warning tone. A second Esc anywhere in the chat, or a second click, stops. Any other key, a press outside the stop controls, five seconds, the turn ending, or the named work finishing withdraws the line. Popovers, menus and cards that handle Esc first keep it. With nothing else to end, the first press stops, as before. No wire change.
- Follow-up (maintainer decision): Clear goal (Claude, while a turn runs: it interrupts before `/goal clear`) asks the same way, above the Clear pressed. Send now never asks: it ends only the step the turn is on — the running command, or the foreground subagent the turn waits on (Pass 44) — which is what the user presses it to cut off, and `interrupt {send_now}` spares background agents and workflows (2026-10-05 entry). Codex's `clear_goal` ends no spawned agent, so it never asks. The hint names the gesture: "Esc again", "Press again" (Enter/Space on a button), "Click again". Esc confirms only a Stop; it cancels an armed Clear goal.

### Gate (Pass 49)

- Hermetic: `stopConfirm.test.ts` (which lanes and rows count, the dedupe, the key rules).
- Live UI, isolated daemon, headless Chrome: a stand-in `claude` replayed the recorded 2.1.302 frames (background agent + command + Monitor; workflow; a turn held on a foreground subagent; commands only). Esc, Esc stopped the first three. The commands-only scene stopped at the first Esc. The real Codex app-server with the scripted provider stopped at the first Esc. Driver code is unchanged, so `just chat-smoke` was not run.

## Pass 50 — 2026-10-23: auto-compact (claude 2.1.302, codex 0.158.0 / 0.162.1 source)

Issue #347: give Chimaera an auto-compact setting that behaves the way each CLI does. Sources: the installed claude 2.1.302 bundle (strings), the official settings docs (`code.claude.com/docs/en/settings`, `settings-reference`), free control-channel probes against a throwaway `HOME`, and billed haiku probes (five short runs, under $0.02 in total) with the real `HOME` (`~/.claude/settings.json` hash checked before and after: unchanged). Codex: the installed 0.158.0 `app-server generate-ts` schema and the `rust-v0.158.0` / `rust-v0.162.1` sources (`core/src/session/context_window.rs`, `protocol/src/openai_models.rs`, `core/src/compact.rs`), no billed codex turn.

### Claude Code

- **The switch.** `autoCompactEnabled` is a settings key, scope "any file", default on. `DISABLE_AUTO_COMPACT` (a boolean env) and `DISABLE_COMPACT` force it off; `DISABLE_COMPACT` also disables manual `/compact`. The resolver reads `autoCompactEnabled` from the highest source that sets it (policy > `--settings` flag > local > project > user), then the legacy `~/.claude.json` key, then the default.
- **Per session, no files.** `--settings <file>` with `{"autoCompactEnabled": false}` turns it off for that process only (billed: four turns with a 5k-token threshold, no compaction frames). `apply_flag_settings {settings:{autoCompactEnabled}}` switches it in a running process; `get_settings` reads it back as `effective.autoCompactEnabled` (absent means the default) with the flag layer listed in `sources`. No settings file is created or changed by either (throwaway `HOME`: only `.claude.json` bookkeeping appeared; the `--settings` file stayed byte-identical). `/autocompact [auto|<tokens>]` exists in `-p` too, but it saves the window to `modelSettings` in user settings (docs), so Chimaera never sends it.
- **When it fires.** By default compaction is reactive: it runs when the API answers "prompt is too long". A proactive threshold (window − 13k, or `CLAUDE_AUTOCOMPACT_PCT_OVERRIDE` %) applies only when the window comes from a configured source (`CLAUDE_CODE_AUTO_COMPACT_WINDOW`, `autoCompactWindow`, server data, an experiment or a model default). Both paths, and the TUI's idle compaction (200k+ tokens idle ~54 min), are off when `autoCompactEnabled` is false.
- **Wire, auto (billed).** Inside the user's turn, after `status:"requesting"`: `system/status {status:"compacting", compact_output_chars:0}`, then `{status:null, compact_result:"success"}`, then `system/compact_boundary {compact_metadata:{trigger:"auto", pre_tokens, post_tokens, cumulative_dropped_tokens, duration_ms, preserved_segment, preserved_messages}}`, then a synthetic user frame (`isSynthetic:true`, "This session is being continued from a previous conversation that ran out of context…"), then the turn's own reply. An attempt with too little history fails and the turn carries on: `{compact_result:"failed", compact_error:"too_few_groups"}`.
- **Wire, manual (billed).** `/compact` as prompt text: the same status pair, the `SessionStart:compact` hook, a repeated `system/init`, the boundary with `trigger:"manual"`, the synthetic summary frame, `<local-command-stdout>Compacted </local-command-stdout>` (a replay), then a `result` with `num_turns:0`.
- **Order changed.** The success status now lands BEFORE the boundary (Pass 6 saw the boundary first), so the old driver completed the lifecycle from the status and dropped the boundary's token count. Adopted: the success status waits for its boundary; if none comes, the model's next output, another compaction or the turn end completes it unannotated.
- **Off and full (free).** With auto-compact off and the context at the blocking limit (`CLAUDE_CODE_BLOCKING_LIMIT_OVERRIDE=5000` to get there), the CLI sends no request: an assistant frame with `error:"invalid_request"` and text "Prompt is too long", then `result {is_error:true, result:"Prompt is too long", terminal_reason:"blocking_limit", total_cost_usd:0}`. The TUI's line for it is "Context limit reached · /compact or /clear to continue · auto-compact is off · /config to turn it on".
- **Handoffs.** None. The session id is unchanged through auto and manual compaction, so `--resume` and the journal index need nothing. The summary is a synthetic user message in the same transcript.
- **What the CLI does, environment included (free).** `get_settings` never reflects the environment: with `DISABLE_AUTO_COMPACT=1`, `effective.autoCompactEnabled` is still absent (on). `get_context_usage` does: `isAutoCompactEnabled` is the CLI's own resolution (`!(DISABLE_COMPACT || DISABLE_AUTO_COMPACT) && autoCompactEnabled`, from the bundle), `true` without the variable and `false` with it, alongside the meter's `autoCompactThreshold` / `autocompactSource`. `DISABLE_COMPACT` also removes `compact` from the `initialize` command catalog; `DISABLE_AUTO_COMPACT` leaves it.
- **`autocompact_state`.** A typed frame (`{enabled, effective_window, threshold, enforced, source}`) is emitted only when `CLAUDE_CODE_REMOTE` is set (cloud workers); a local `-p` session emitted none in any run. Not consumed.

### Codex

- **No off switch.** `model_auto_compact_token_limit` (i64) can only lower the threshold: the effective limit is `min(config, 90% of the context window)`. Independently, reaching the full window (95% by `effective_context_window_percent`) or a `ContextWindowExceeded` error forces a compaction. `model_auto_compact_token_limit_scope` (`total` | `body_after_prefix`) and `model_post_turn_compact_threshold_percent` tune when; nothing disables it.
- **Wire.** Auto compaction runs inside the user's turn (pre-turn, mid-turn or post-turn) as a `contextCompaction` item pair; the item is `{type, id}` only, with no trigger or token count. A completed compaction is followed by `warning {message: "Heads up: Long threads and multiple compactions can cause the model to be less accurate. …"}`. Manual compaction stays `thread/compact/start` → its own turn (Pass 10).
- **Handoffs.** None: history is replaced in place on the same thread id.

### Adopted

- `AgentEvent::ContextCompaction.trigger: Option<auto|manual>` (additive). Claude: the boundary's `trigger`. Codex: manual inside the turn our `thread/compact/start` opened, auto in any other turn. The transcript says "context auto-compacted · N tokens summarized" for the agent's own and "context compacted · …" otherwise.
- `AgentEvent::AutoCompact {enabled, disabled_by?, picked?}` (latest-wins): what the CLI does. The flag layer comes from `get_settings` `effective`; while it reads on, the driver asks `get_context_usage` once before journaling anything (the environment is fixed for the process), so the switch never shows On and then flips. `isAutoCompactEnabled: false` with the setting on, both when asked and when answered, names the variable in `disabled_by` (`DISABLE_COMPACT` when `/compact` is missing from the catalog, else `DISABLE_AUTO_COMPACT`); a refused or silent check leaves the setting in charge. With the setting off the CLI cannot tell the two apart (both read `false`), so the variable is named once the switch is turned on; `DISABLE_COMPACT` alone is also visible in the catalog. A check overtaken by a later switch settles nothing. Nothing is emitted by a CLI without the `effective` view or by codex. `AgentCommand::SetAutoCompact {enabled}` (always the user's) → `apply_flag_settings {autoCompactEnabled}`, then the re-read; that read carries `picked`, what the user chose, even where `disabled_by` keeps `enabled` false. Never counted as an effort pick. Capability `set_auto_compact`, claude only.
- The daemon setting `agents.autoCompact`: Agent default (the default: write nothing, the user's own Claude settings decide), On or Off (write `autoCompactEnabled: true` / `false`). Anything else, a stray boolean included, reads as Agent default, as in the UI.
- A per-chat pick is the conversation's: `ConversationSettings.auto_compact` in the journal index, beside its model, effort and mode (one record, no separate API). Every Claude spawn that reopens a conversation (resume from Recents, view switch either way, rewind, fork, post-restart resurrection, a TUI resume) writes the pick into the session's generated `--settings` file, over `agents.autoCompact`; a respawn that reuses the session's existing file has the key rewritten (a live toggle changed only the running process). No handshake apply, so a reopened chat's first read-back is already its pick and the terminal view gets the same. `SpawnSpec.conversation_auto_compact` carries the pick to the manager, which records it under each native id the session reports: a fork's or rewind's new id inherits its parent's. A fork, native or portable, also takes the source chat's live pick (`ForkBootstrap.auto_compact`, `ChatRecipe.auto_compact`), so a branch of a chat that has not run a turn since it reopened still starts as its parent was.
- `DISABLE_COMPACT` also hides the usage meter's Compact.
- A `blocking_limit` result adds the notice "context limit reached · /compact to continue".
- The compaction summary never reaches the remote-message gate: `on_user_frame` already returns for every `isSynthetic` user frame (Pass 47).

### Gate (Pass 50)

- Hermetic: `claude.rs` `success_status_waits_for_the_boundary_that_carries_the_trigger`, `a_success_without_a_boundary_completes_at_the_turn_end`, `a_success_without_a_boundary_completes_when_output_resumes`, `manual_boundary_is_tagged_manual`, `auto_compact_applies_to_the_flag_layer_and_reads_back`, `auto_compact_on_waits_for_the_cli_then_dedupes`, `the_environment_holding_auto_compact_off_is_named`, `auto_compact_off_learns_the_environment_when_switched_on`, `an_overtaken_auto_compact_check_keeps_the_last_pick`, `a_refused_auto_compact_check_is_silent`, `blocking_limit_says_how_to_continue`; `codex.rs` `compaction_trigger_follows_the_turn_that_ran_it`; `journal.rs` `index_keeps_a_conversations_auto_compact_pick`; `tests/manager.rs` `auto_compact_pick_rides_the_settings_file_and_follows_the_native_id` (fake-claude reads its `--settings` file, answers the flag and reports `isAutoCompactEnabled` with the environment); `agents.rs` `auto_compact_rides_the_session_settings_file`; `tests/settings.rs` `auto_compact_setting_writes_only_an_explicit_choice`; the wire fixtures.
- Live, new: `claude_auto_compact_is_a_session_flag` (raw control channel) and `driver_auto_compact_names_the_environment_holding_it_off` (the driver against the real CLI, with and without `DISABLE_AUTO_COMPACT`); `claude_manual_compaction_emits_status_lifecycle` also asserts `trigger:"manual"`. All free.
- Full `just chat-smoke`, 2026-10-23, claude 2.1.302 and codex-cli 0.158.0 (from `~/.chimaera/shims`), `CLAUDE*` scrubbed: 28 passed, 9 failed, 740 s. Every Claude test passed (`claude_*` 18 of 18, plus `driver_auto_compact_names_the_environment_holding_it_off`, `driver_initial_ultracode_applies_without_a_pick`, `driver_rapid_queued_sends_settle_idle`, `driver_stack_end_to_end_against_real_claude`, `driver_stop_ends_claudes_detached_background_work`). Codex passed `codex_goal_sets_pauses_and_clears`, `codex_handshake_and_thread_start`, `codex_steer_ends_a_parent_wait_on_a_subagent`, `codex_steer_settings_and_account_surface`, `codex_turn_summary_setting_is_applied`, and failed `codex_collab_subagent_can_outlive_parent_turn` ("recv: timed out waiting for agent output"), `codex_collab_subagent_surface`, `codex_echo_turn_deltas_usage_and_completion` (turn status `"failed"`, expected `"completed"`), `codex_fork_rollback_and_compact_surface` ("compaction runs as a turn with a contextCompaction item"), `codex_native_plan_updates_through_completion`, `driver_codex_developer_note_reaches_fresh_and_resumed_threads`, `driver_codex_instant_steering_reads_during_a_response`, `driver_codex_send_if_running_joins_the_turn_or_drops` ("turn aborted: turn failed") and `driver_stack_end_to_end_against_real_codex`. The one diagnostic the suite prints names the cause: `400 invalid_request_error "The 'gpt-6.1-sol' model is not supported when using Codex with a ChatGPT account." code model_not_found`, after "Model metadata for `gpt-6.1-sol` not found": the account's default model is newer than codex 0.158.0 serves. Every Codex turn failed the same way; no Codex code changed in this pass beyond the compaction trigger. `TESTED_CLAUDE_VERSION` stays 2.1.300: a separate drift pass moves the pin.
- Live on an isolated daemon (real claude 2.1.302, haiku): Agent default wrote no key, On `true`, Off `false`, each with one read-back. A live Off in a chat was recorded in the index; the terminal view's `--settings` file then said `false`, and back in chat the one read-back after the respawn was Off. A reopen from Recents and a daemon-restart resurrection wrote `false` and read back Off with no On before it. A portable fork wrote `false`, read back Off, and after its first turn its new id was recorded `false`. A live On in the fork, then a rewind: the reused file was rewritten to `true`, the read-back was On, and the rewind branch's new id was recorded `true`. With `export DISABLE_AUTO_COMPACT=1` in the host environment prelude (seen in the claude process's environment), a reopened chat whose file said `true` read back `enabled:false, disabled_by:"DISABLE_AUTO_COMPACT"`, and the popover showed the switch Off and disabled with "set off by DISABLE_AUTO_COMPACT" (light and dark). About $0.2 of haiku turns. `~/.claude/settings.json` and `~/.codex/config.toml` hashes unchanged; claude rewrote its own `~/.claude.json` bookkeeping, as every run does.

## Pass 51 (2026-10-23 — generated schemas codex 0.158.0 / 0.162.1 / 0.164.0, hermetic app-server probes, live probes codex 0.164.0): spawned agents on the multi-agent v1 runtime. ADOPTED.

(Passes 49 and 50 are on open branches; this pass follows them.) While building Pass 49's probe, a Codex spawn arrived as `collabAgentToolCall {tool: "spawnAgent"}` with no `subAgentActivity` marker, so the driver drew no Agent row: the chat's agents tray, the subagent view and every subagent count missed the child.

**Method.** `codex app-server generate-ts --experimental` from the installed 0.158.0, 0.162.1 and 0.164.0 (`npm install --prefix <scratch> @openai/codex@…`; the global install and `~/.codex/config.toml` untouched). The real app-server on an isolated `CODEX_HOME` whose `model_provider` is a local scripted Responses server (no billing) that reads the offered tools from each request and calls `spawn_agent`, then `wait`/`wait_agent`, then `close_agent`; the child runs one `exec_command` and answers. Run on all three versions with default features, and on 0.164.0 with `features.multi_agent_v2 = true`. Then three billed raw probes on 0.164.0 with the user's login (gpt-5.6-sol with `-c features.multi_agent_v2=false`, gpt-5.6-luna) and the driver-level live test below.

### Findings

- **The model's metadata picks the multi-agent runtime.** `MultiAgentVersion = "disabled" | "v1" | "v2"`; the account's model catalog lists gpt-6.1-sol, gpt-6-astra, gpt-6-sol, gpt-6-luna, gpt-5.6-sol and gpt-5.6-terra as v2, and gpt-5.6-luna, gpt-reserve and codex-auto-review as v1. A model without metadata (any custom provider, local or OSS model) falls back to v1. `codex features list`: `multi_agent stable true`, `multi_agent_v2 stable false` on all three versions; `-c features.multi_agent_v2=false` still gave gpt-5.6-sol the v2 runtime, and `features.multi_agent_v2=true` gives a metadata-less model v2.
- **v2** offers the `collaboration` tool namespace (`spawn_agent`, `wait_agent`, `send_message`, `followup_task`, `interrupt_agent`, `list_agents`) and reports what Pass 16/31/43 recorded: `subAgentActivity` markers, and a `collabAgentToolCall` only for `wait` (empty `receiverThreadIds` and `agentsStates`). Unchanged on 0.164.0, hermetic and live (gpt-5.6-sol, agent path `/root/answer_42`).
- **v1** offers the `multi_agent_v1` namespace (`spawn_agent`, `send_input`, `resume_agent`, `wait_agent`, `close_agent`) and sends **no `subAgentActivity` at all**: every call is a `collabAgentToolCall` pair. Identical on 0.158.0, 0.162.1 and 0.164.0. Live gpt-5.6-luna (which did delegate here, unlike Pass 42's v2-era runs) on 0.164.0:
  - `item/started {tool: "spawnAgent", status: "inProgress", receiverThreadIds: [], prompt: "Reply with exactly the number 42 and nothing else.", model: "", reasoningEffort: "medium", agentsStates: {}}`, id `exec-<uuid>`;
  - `item/completed {… status: "completed", receiverThreadIds: [<child>], model: "gpt-5.6-luna", reasoningEffort: "high", agentsStates: {<child>: {status: "pendingInit", message: null}}}` 20 ms later; the child's `turn/started` 1 ms after it;
  - `wait` (the model's `wait_agent`) names the child in `receiverThreadIds`; its `item/completed` carries `agentsStates {<child>: {status: "completed", message: "42"}}` and landed 1 ms BEFORE the child's own `turn/completed`;
  - `closeAgent` (hermetic) names the child; the child's status then goes `notLoaded`.
  - No item carries an `agentPath`. The parent model reads the spawn's output as `{"agent_id": <child>, "nickname": "Planck"}`, and the child's `thread/read` names the same `agentNickname` (`source.subAgent.thread_spawn.agent_path: null`). A v1 child is not a fork (`forkedFromId: null`), and its read-back turn opens with the prompt as a `userMessage`.
- Schema 0.162.1 → 0.164.0, additive: client requests `thread/sample`, `thread/sample/cancel`, `thread/readState/update`, `thread/items/read`, `feedback/save`; notification `thread/readState/changed` (unhandled, ignored); `ThreadReadResponse.readState`; `TurnStartParams` / `TurnSteerParams.responsesapiClientMetadataPatch`; hook events `preModelRequest` / `postModelRequest`; `McpServerStatus.toolListMeta`; `encrypted_content` on response items. `CollabAgentTool`, `CollabAgentStatus`, `CollabAgentToolCallStatus`, `SubAgentActivityKind` and both collab item shapes are unchanged across 0.158.0 → 0.164.0. Every method literal in `codex.rs` is in the 0.164.0 unions except the three known fallbacks (`turn/failed`, `thread/rollback`, `item/plan`).

- **Steering default (changelog, 0.163.0 #51812):** `instant_interrupt` is on by default from 0.163.0: with an empty config `codex features list` on 0.164.0 reads `instant_interrupt  under development  true` (0.158.0 lists no such flag). Chimaera's **Agent default** for Codex steering timing (no `-c` override) is therefore immediate on 0.163+; **Next step** still passes `false`. The setting text and chat-mode.md say so.

### ADOPTED

- A completed `spawnAgent` item opens the Agent row for each receiver (`agent:{thread}`, cross-turn, `SubagentInfo` with the item's model at once); its started twin draws nothing. The row is titled by the prompt's first line until the child's `thread/read` returns `agentNickname`, which re-emits the open row as `Agent: {nickname}` (never a closed one: a re-emit is an in-progress upsert). The metadata read is sent even when the item already named the model. A failed spawn, or one naming no thread, keeps a failed "Spawn agent: …" row.
- Completed v1 calls fold into their agents' rows the way v2's markers do: `sendInput` / `resumeAgent` (and `sendMessage` / `followupTask` items, should they appear) note "Follow-up input" on a working agent and park an unseen receiver; `closeAgent` closes an open row `stopped` ("closed"); a call's `agentsStates` closes an open row only when no turn of the agent's is known to be running (completed → "answered", its `message` the answer when the child's own frames never arrived; errored → failed; interrupted / shutdown / notFound → stopped). New work still opens its stint at the child's own `turn/started`, and its `turn/completed` closes it. An `interrupted` call (the parent turn stopped mid-call) closes and notes nothing but still parks an unseen receiver; an interrupted spawn that names its thread opens the row unless its `agentsStates` reports the child `notFound` / `shutdown`.
- `wait` keeps `COLLAB_WAIT_TITLE`, so `main_wait` and agent communication class it as a subagent wait on both runtimes; the subagent view's `thread/read` replay works unchanged.
- Hermetic tests from the captured frames: `a_v1_spawn_item_draws_the_agent_row_named_by_its_nickname` (the live luna order end to end, the verdict before the turn end, one finish line labelled with the nickname, nothing left for teardown), `v1_verdicts_and_close_agent_finish_rows_the_turn_end_did_not`, `a_failed_v1_spawn_keeps_a_failed_row`, `v1_input_to_an_unseen_agent_opens_a_row_at_its_turn`. Live: `driver_codex_spawned_agents_draw_rows_on_both_runtimes` (gpt-5.6-luna = v1, gpt-5.6-sol = v2, through `ChatManager` + `CodexAdapter`: a cross-turn row with the thread handle and model, closed once with a finish line quoting "42", and the child's answer in its subagent view).
- Pin: `TESTED_CODEX_VERSION = "0.164.0"`.

### Gate (Pass 51)

- The codex cases of `just chat-smoke` against 0.164.0 (`/tmp/codex-latest` first on PATH, `~/.chimaera/shims` stripped): 15/15 passed, including the new test (v1 row "Agent: Anscombe" after its prompt-titled open, v2 row "Agent: answer_42"; an earlier standalone run named its v1 child "Kepler"). The claude cases were not run (no claude driver change).
- Isolated debug daemon (own `CHIMAERA_HOME`, `agents.codex.path` = codex 0.164.0), a real gpt-5.6-luna chat in headless Chrome, light: the row read `Running agent "Turing", using a tool`, the tray `subagent "Turing" · sleep 8` with "1 running task", then `Agent "Turing" finished · 1 tool · 36.0k tokens · 12s` before the parent's "42"; its "conversation" link opened the subagent view (`Turing · gpt-5.6-luna · finished`). About 19 MB RSS.

## Pass 52 (2026-10-23 — live probes claude 2.1.310): drift pass 2.1.300 → 2.1.310, and the changelogs. Pin moved; nothing new adopted.

Claude Code 2.1.310 (npm latest) against the 2.1.300 pin, plus the official changelogs for 2.1.301–2.1.310 and Codex 0.163.0–0.164.0. The codex pin is not part of this pass.

**Method.** Both CLIs were installed into throwaway npm prefixes (`/tmp/claude-300`, `/tmp/claude-latest`); the user's own `claude` (2.1.302) was not touched. `~/.claude/settings.json` hashed the same before and after. `~/.claude.json` changed only in cache and usage-count keys (`cachedGrowthBookFeatures`, `skillUsage`, …), which every running claude writes. The probes:

- a no-turn `initialize` against each version (`-p` stream-json, `--strict-mcp-config`, `--settings '{"disableAllHooks":true}'`, `CLAUDE*` scrubbed);
- one billed haiku turn on each (Bash `echo hi`, then `ok`), with every frame logged and the key sets diffed by frame kind;
- two `/loop` runs on 2.1.310, one per minute (`CronCreate`, three fires) and one self-paced (`ScheduleWakeup`; haiku chose 1200 s, so it never fired inside the probe);
- `--help` and the bundled `sdk-tools.d.ts` diffed;
- the binary's zod literal sets diffed: subtypes, types and capability tokens.

### Findings

- **No drift in anything the driver maps.** The `initialize` response keys and the 80-command catalog are identical. The `system/init`, `result`, `assistant`, `stream_event` and `command_lifecycle` shapes are additive only, and no subtype was removed.
- `system/init.capabilities` adds three tokens: `interrupt_requeue_taken_v1`, `lifecycle_wakeup_source_v1` and `mcp_call_result_not_for_model_v1`, for 13 in all. The `initialize` response's own list adds `mcp_call_result_not_for_model_v1`. See [claude-code.md › Handshake](claude-code.md#handshake-and-initialize).
- **`lifecycle_wakeup_source_v1`.** A scheduler fire's `command_lifecycle started` carries `wakeup_source` (`loop_wakeup` with `scheduled_for`, or `schedule_wakeup`). Live: every fire of a `/loop 1m` job carried `"schedule_wakeup"`. The `loop_wakeup` / `scheduled_for` pair comes from the schema only. See [claude-code.md › Loops and goals](claude-code.md#loops-and-goals).
- **`interrupt_requeue_taken_v1`.** `requeue_if_interrupted_within_ms` on a stdin `user` frame lets a Stop that crosses a just-read prompt put that prompt back in the queue; the receipt lists it under `put_back`. Schema only. See [claude-code.md › Mid-turn messages](claude-code.md#mid-turn-messages-queue-send-now-cancel).
- New `@internal` fields:
  - `system/init`: `original_cwd`, `additional_directories`, `user_message_uuids`;
  - `assistant` thinking frames: `thinking_display`, `thinking_duration_ms`;
  - `result`: `model_usage_since_last_result`;
  - `system/thinking_tokens`: `user_message_uuid`.
- The `read_file` control documents `anchor` (`as_written`, gated by `read_file_as_written_v1`, a capability token new in the 2.1.310 binary that the probed `-p` init did not list).
- Subtype literals went from 157 to 161, all of them cloud-session and feedback controls. `sdk-tools.d.ts` changed one description line: `Agent.effort` is ignored for `subagent_type: "fork"`. `--help` changed wording only.

### Changelog review (2.1.301–2.1.310)

These entries matter to a host that drives the CLI structurally. TUI, VS Code, cloud, Slack, Code Review and provider-only entries were skipped.

| Version | Change | Chimaera today | Recommendation |
|---|---|---|---|
| 2.1.302 | Fork subagents (`subagent_type: "fork"`) are on by default under `-p` and the SDK. A subagent's own Agent calls run in the foreground there. | Ordinary Agent rows and task lanes; nothing keys on the type. | Ignore. The wire is unchanged. |
| 2.1.302 | Desktop and VS Code always run the main thread's subagents in the background; `-p` still lets Claude choose. | Follows whatever `-p` does. | Adopt later, if chat should match the desktop (the env `CLAUDE_AUTO_BACKGROUND_TASKS` changes every lifetime, Pass 44). |
| 2.1.302 | An `Idle compaction` setting; idle compaction notices say how to turn it off. | Not probed under `-p`. A compaction while idle would open an implicit turn (`ensure_turn`). | Adopt later. Probe whether `-p` ever compacts while idle. |
| 2.1.301 | Switching to a model with a smaller context first summarizes with the previous model. | `set_model` is fire-and-forget; a summary would stream as a turn. | Adopt later. Probe a Fable[1m] → Haiku switch on a long chat. |
| 2.1.301 | A tool call cut off by a mid-turn message during its permission check is no longer reported as rejected by the user. | Benefits; `control_cancel_request` → cancelled is unchanged. | Ignore. |
| 2.1.304 | Model switches, messages and interrupts no longer wait behind a context-usage check in SDK sessions. | Benefits (the per-turn `get_context_usage`). | Ignore. |
| 2.1.304 | A warning on Pro and Max before resuming an inactive conversation that would use a noticeable share of the 5-hour limit. | Unknown whether `-p` asks (a dialog kind would need declaring). | Adopt later. Probe a cold resume. |
| 2.1.307 | `setModel()` waits up to 15 s for the API to confirm a model. | No client timeout on `set_model`; the chip re-reads `get_settings`. | Ignore. |
| 2.1.307 | An HTTP MCP call whose connection closed mid-call is retried only for read-only or idempotent tools. | Chimaera's MCP tools carry no annotations, so none is retried. | Adopt later: `readOnlyHint` on `list_terminals`, `read_terminal`, `workspace_status`, `list_changed_files`, `read_timeline`, `workspace_agents`, `read_agent`, `read_messages`, `document_guide`, `check_document`. |
| 2.1.307 | A background command stopped by a connected app is no longer "stopped by the user"; the notice names its output file. | The close text is passed through verbatim. | Ignore. |
| 2.1.309 | `sed -i` is now a plain Bash command, so `rewind_files` no longer restores it. | The rewind dialog shows what the dry run reports. | Ignore. Recorded in Checkpoints. |
| 2.1.309 | A disabled MCP server is no longer reconnected by a later permission prompt in print and SDK sessions. | Benefits `mcp_toggle`. | Ignore. |
| 2.1.310 | An MCP call that times out on an unanswered elicitation in `-p` tells Claude no answer came. | Chimaera answers every elicitation. | Ignore. |
| 2.1.310 | Lower memory in `-p` during compaction of very large transcripts. | Benefits. | Ignore. |
| binary | `lifecycle_wakeup_source_v1`: `wakeup_source` / `scheduled_for` on a scheduler fire's `started`. | `autonomy.rs` infers the cause from what is due (fires up to 30 s early; 120 s for a one-shot job). | **Adopt now** (small): prefer the CLI's word when present, so a wakeup is never confused with a job that falls due at the same moment; keep the inference for older CLIs. |
| binary | `interrupt_requeue_taken_v1` / `requeue_if_interrupted_within_ms`. | Stop treats a `started` message as read. | Adopt later. It would save a prompt typed just before a Stop. |
| binary | `interrupt {for_user_message_uuids}` (`@internal`): a Stop names the messages whose turn it is for. | A plain `interrupt`. | Adopt later. A Stop that lands after its turn ended could otherwise cut the next one; probe first. |
| binary | `read_file {anchor: as_written}`. | Chimaera resolves reply paths itself. | Adopt later, for remote hosts where a reply's path is relative to an earlier cwd. |

### Codex changelog (0.163.0, 0.164.0; no 0.162.x or 0.163.x patch releases)

The release notes and PR text were read, and the stable TypeScript schemas diffed between rust-v0.162.1 and rust-v0.164.0. Nothing was removed or renamed. The server-request union is byte-identical. The only new methods are `feedback/save` and `thread/readState/changed`. The re-pin belongs to the 0.164.0 branch; for it:

- 0.163.0 turns `instant_interrupt` on by default (#51812). [codex.md](codex.md) and the setting's description still say the default is "the next step".
- 0.163.0 refuses a steer into a finishing turn (#53452). Re-probe its wording.
- `ImageGenerationItem.result` became optional (#54398). The driver never reads it.
- Resume now restores the thread's own permissions, network approvals, service tier, reasoning summary and personality.
- The post-compaction accuracy `warning` is gone (#55355).

### Gate (Pass 52)

- The Claude part of `just chat-smoke` (`--skip codex`, `CLAUDE*` scrubbed, `/tmp/claude-latest/node_modules/.bin` first on PATH) passed 21/21 on claude 2.1.310: the handshake, echo, manual compaction, allow-then-deny, plan approval, feedback deny, background lanes, foreground Bash, hooks, rewind/title/MCP, mid-turn queue, `next` read mid-turn, `cancel_async_message` (un-queues), send now (receipt `stopped`, background agent spared), background-for-a-message, wakeup, goal, rapid queued sends, the end-to-end driver stack, initial ultracode, and Stop ending detached background work.
- `just chat-mods-smoke` passed 1/1.
- `TESTED_CLAUDE_VERSION` moved 2.1.300 → 2.1.310. No driver mapping changed.

## Pass 53 (2026-10-23 — live probes claude 2.1.310): the Claude follow-ups from Pass 52. Five ADOPTED; idle compaction, the smaller-window switch and the cold-resume warning settled; two not adopted.

This pass takes the Claude rows of Pass 52's changelog table. The pin stays `TESTED_CLAUDE_VERSION = "2.1.310"`.

**Method.** A raw stream-json harness with the driver's argv (`-p`, `--include-partial-messages`, `--permission-prompt-tool stdio`, plus `--strict-mcp-config` and `--settings '{"disableAllHooks":true}'`), `CLAUDE*` scrubbed, `/tmp/claude-latest/node_modules/.bin` first on PATH, haiku, every frame logged with a monotonic timestamp. The 2.1.310 binary was read for every behavior with no frame (the schema text, and the code around `requeue_if_interrupted_within_ms`, `wakeup_source`, MCP retries, idle compaction, the smaller-window switch and the cold-resume dialog). `~/.claude/settings.json` hashed the same before and after. Billed: about a dozen haiku turns, one 368k-token haiku conversation kept idle for 56 minutes, and its fork switched to `claude-haiku-4-5`.

### Findings

- **`lifecycle_wakeup_source_v1`.** A direct `ScheduleWakeup {delaySeconds: 60}` (result `scheduledFor: 1792804620000`) fired 92 s later as `command_lifecycle started {wakeup_source: "loop_wakeup", scheduled_for: 1792804620000}` for an unminted uuid; Pass 52 saw `"schedule_wakeup"` on every fire of a `/loop 1m` job. The binary confirms the mapping: `loop_wakeup` is a ScheduleWakeup fire, `schedule_wakeup` is any other scheduled task (a CronCreate job, or the missed-tasks notice), named after the UserPromptSubmit hook's `source`. A fire whose `scheduled_for` differs from the pending wakeup is an older one: "a turn may have armed a newer wakeup, which is still pending".
- **`interrupt_requeue_taken_v1`.** Live: B, written mid-turn with the field while A ran `sleep 6`, started 6 ms after the tool result; a Stop sent that instant crossed it. Frames: `started` B → `status requesting {user_message_uuids: [A, B]}` → `queued` B again → receipt `{still_queued: [B], put_back: [B], turn: "stopped"}` → `[Request interrupted by user]` → `result error_during_execution {user_message_uuids: [A]}` → `cancelled` A → `started` B (its own turn) → "second". The window runs from the `requesting` status and ends when the model's reply begins; only a person's own typing qualifies (no `client_platform` is fine); a message is put back at most once.
- **`interrupt {for_user_message_uuids}`.** Live: with A's turn over and C's running, a Stop naming A answered `{still_queued: [], turn: "spared"}` and C completed; a Stop naming C answered `turn: "stopped"`. No capability token; older CLIs answer without `turn`.
- **A Stop naming the client turn reaches the wakeup turn after it, and spares the next client turn** (follow-up probe, haiku; the reviews disagreed on it). A armed `ScheduleWakeup {delaySeconds: 60, prompt: "Count from 1 to 150 …"}` and ended. (1) The fire W started (`wakeup_source: "loop_wakeup"`, `scheduled_for: 1792811520000`); 1 s into its stream a Stop naming A answered `{still_queued: [], turn: "stopped"}`, then `result {subtype: error_during_execution, terminal_reason: aborted_streaming}` and W's `cancelled`. (2) In a second session, B was sent `priority: "later"` while W streamed; W's `result` (success) came, the Stop naming A went out 1 ms later, B's `started` arrived 3 ms after that, and the receipt was `{still_queued: [], turn: "spared"}`; B ran to `success`. So the driver keeps `turn_messages` across a self-opened turn (a Stop there names the last client turn and stops it) and resets them when a message of ours opens a turn (a late Stop for the earlier turn spares it).
- **MCP retries (2.1.307).** The binary retries a call cut off by a closed connection once, when the error says it cannot have run, or the tool is concurrency-safe (an MCP tool is when `readOnlyHint: true`) or `idempotentHint: true`. `readOnlyHint` also lets plan mode call the tool (plan mode refuses every other MCP tool) and lets it run beside other calls; default mode still asks unless a rule allows it.
- **Idle compaction (2.1.302) never opens a turn under `-p`.** The timer fires at 90 % of the cache TTL after the last activity, only above `minTokens` (200 000; `CLAUDE_CODE_IDLE_COMPACT_MIN_TOKENS`, floored at 100 000). Mode `compact` needs the REPL's host, which only the interactive `SessionController` sets (`no_host` under `-p`); mode `compact_on_return`, this account's, precomputes a summary in the background (wired for the `sdk` query source) and swaps it in inside the next turn's own autocompact, with the notice "Compacted using a summary written while you were away". Live: a 368k-token haiku chat on the 1-hour cache (`ephemeral_1h_input_tokens: 355116`) with the env at 100 000 sat idle 56 minutes and wrote nothing to stdout; the next message's turn answered from the warm cache with no compaction. That account was at `allowed_warning` on its weekly limit, which the code reads as `near_limit` and skips, so the swap itself was not seen.
- **A smaller-window switch (2.1.30x, 2.1.301) is a compaction inside the next turn.** Live: `set_model claude-haiku-4-5` (200k) on a fork of that 368k-token Haiku 5.5 (1M) chat acked `{model: "claude-haiku-4-5"}` with a replayed `user` frame `<local-command-stdout>Set model to …</local-command-stdout>` (`isReplay: true`). The next message's turn: `init {model: claude-haiku-4-5}` → `requesting` → `status compacting` (10 s) → `status {compact_result: success}` → 4 ms later `compact_boundary {trigger: "auto", pre_tokens: 368181, post_tokens: 3537}` → the summary as an `isSynthetic` user frame → "ok". `modelUsage` billed the summary to claude-haiku-5-5. Every first-party model in the 2.1.310 catalog has a 1M window, so only an explicit older id triggers it.
- **The cold-resume warning (2.1.304) is TUI-only.** It is the `cold_resume_quota` dialog, asked only by `SessionController.maybePromptStaleResume` (and an idle cold-cache check in the same class); the stream-json path never calls it, so no frame or `request_user_dialog` reaches chimaera whatever dialog kinds it declares. Not probed live: the evidence is the code path.

### ADOPTED

- **The CLI's word on a fire** (`autonomy.rs` `FireSource`, `claude.rs` `fire_source`): on a CLI with `lifecycle_wakeup_source_v1`, `loop_wakeup` spends the wakeup when `scheduled_for` is its time or later (a later fire means Claude replaced it unseen; an older fire leaves it, the turn is still a wakeup), `schedule_wakeup` runs the job due soonest and never spends the wakeup, and no source means no scheduler fire (a monitor turn spends nothing). Older CLIs keep the 30 s / 120 s guess. fake-claude's `loop` mode speaks the 2.1.310 frames.
- **Stop never loses a message it crossed** (`claude.rs` `Taken`, `REQUEUE_WINDOW_MS` = 2 s): waiting messages carry `requeue_if_interrupted_within_ms: 2000` (one reaction time plus the `started` frame's trip to the window and the Stop's trip back over a slow SSH link; turn-opening sends never do). At `started` such a message is held, not yet `sent`, until it can no longer be put back: the reply's first frame, a `result` with no Stop in flight, the window (restarted by a `requesting` that lists it), or a receipt that left it with the stopped turn. A second `queued` or `put_back` returns it to the queue; its next `started` reads it as its own turn's rewind boundary. ✕ on it asks the CLI. No wire or UI change: the bubble simply stays in the pending stack.
- **A Stop names its turn**: `interrupt {for_user_message_uuids}` with the current turn's messages (≤ 8, opener first), plain when none is known; a `spared` receipt disarms the watchdog and clears the user-stop flag.
- **MCP annotations** (`chimaera-server` `mcp.rs` `READ_ONLY_TOOLS`, `tool_annotations`): `readOnlyHint: true` on `list_terminals`, `read_terminal`, `document_guide`, `check_document`, `workspace_status`, `list_changed_files`, `read_timeline`, `workspace_agents`, `read_agent` (each was checked to have no side effect: journal, marks, git facts, cached Slurm and registry reads); `idempotentHint: true` on `update_plan` (a level-set); `read_messages` is explicitly neither, because it settles what it shows and a retried call whose answer was lost would read "No messages waiting" over a batch already settled. `run_in_terminal`, `notify`, `open_browser` and `message_agent` keep the defaults, so a dropped call is never repeated. The worker tool fixtures were re-blessed.
- **Compaction token counts**: the success status waits for its boundary (`compaction_awaiting_boundary`, Pass 50), so an auto-compaction (including the smaller-window switch) keeps `pre_tokens`; `a_switch_to_a_smaller_window_compacts_inside_the_next_turn` pins the frames.

### Settled, nothing to change

- Idle compaction and the smaller-window switch both compact inside a turn a message opened, which the driver already maps to `ContextCompaction`; `ModelSwitched` still comes from the `set_model` ack. The replayed `/model` stdout frame draws nothing (`isReplay`).
- The cold-resume warning never reaches `-p`.

### Not adopted

- `read_file {anchor: "as_written"}`: `read_file_as_written_v1` is in the 2.1.310 binary but not in the `-p` `system/init`; chimaera resolves reply paths itself.
- The desktop's always-background main-thread subagents (2.1.302): `-p` still lets Claude choose, and matching the desktop means `CLAUDE_AUTO_BACKGROUND_TASKS`, which changes every foreground agent's and command's lifetime (Pass 44). A product decision for the maintainer.

### Gate (Pass 53)

- Hermetic: `autonomy.rs` `the_clis_own_word_names_the_fire`; `claude.rs` `a_cli_that_names_its_fires_is_believed`, `a_stop_that_crosses_a_just_taken_message_puts_it_back`, `a_taken_message_reads_as_read_once_it_can_no_longer_be_put_back`, `a_stop_for_a_turn_that_already_ended_stops_nothing`, `a_cli_without_requeue_keeps_the_plain_frames`, `cancelling_a_taken_message_asks_the_cli`, `a_switch_to_a_smaller_window_compacts_inside_the_next_turn` (the live frames); `tests/manager.rs` `a_loop_wakeup_fires_as_a_named_turn_and_the_row_knows_whats_next` on the 2.1.310 fire frames; `chimaera-server` `mcp_handshake_auth_and_tool_listing` (annotations), `the_mastermind_read_tools_are_annotated_read_only`, and the re-blessed `agent_view` fixtures.
- Live: `just chat-smoke` adds `claude_stop_puts_back_a_just_taken_message`, `claude_stop_for_an_ended_turn_spares_the_next` (raw wire) and `driver_stop_keeps_a_just_taken_message_queued` (driver end to end; it cannot tell which side of the race the Stop landed on, the raw test pins that), and, from the follow-up probe, `claude_stop_naming_the_client_turn_reaches_its_wakeup_and_spares_the_next` (a Stop for B stops B's wakeup turn; a Stop for A landing as B is dequeued spares B; passed, receipts `spared` then `stopped`). The Claude part (`--skip codex`) passed 24/24 on claude 2.1.310, `claude_wakeup_fires_as_a_named_turn` among them, now named by the CLI's `loop_wakeup`.

## Pass 54 (2026-10-23 — hermetic app-server probes codex 0.158.0 / 0.164.0, live probes codex 0.164.0, an old-glibc cluster host): the Codex 0.163–0.164 follow-ups from Pass 52. Two mappings ADOPTED; the rest settled.

This pass follows up the Codex part of Pass 52's changelog table. The pin stays `TESTED_CODEX_VERSION = "0.164.0"`.

**Method.** The real app-server (0.164.0 from a throwaway npm prefix; the user's own 0.158.0 binary for comparison, never its home) ran on isolated `CODEX_HOME`s against a scripted local Responses server, so none of it was billed. Hooks were configured inline in `config.toml` and trusted through `hooks/list` → `config/batchWrite {keyPath: "hooks.state"}`. A Stop hook (`sleep 1`/`sleep 3`) and a UserPromptSubmit hook widened the end of a turn so that a steer could be timed into it: single steers at offsets around the Stop hook's end (about 100 trials), and bursts. The upstream source at `rust-v0.164.0` was read for the turn-finish path (`core/src/tasks/mod.rs` `on_task_finished`, `core/src/session/turn_input.rs` `steer_input`, `app-server/src/request_processors/turn_processor.rs`). Two billed probes used the user's login: one gpt-5.6-luna turn for the service tier, and the driver-level gate below.

### Findings

- **A steer into a finishing turn (#53452).** The refusal is the existing `-32600 "no active turn to steer"`, with no `data` (`NotSubmittedReason::NoActiveTurn` once the turn's task is taken; #53452 itself closes admission for injected notifications and mailbox items). Live, the refusal came both before and after `turn/completed`; either order already re-drove the message once. A steer that lands during a Stop hook is answered in the same turn, because the turn re-checks pending input after its Stop hooks. A steer accepted after the last check is neither dropped nor answered. `on_task_finished` records pending input into history and emits its `userMessage` item (our `clientId`, the same `turnId`) after the turn's last model output, then `turn/completed {status: "completed"}` with no model request for it. This was seen in 2 of about 100 trials. The driver resolved that bubble `sent` and started nothing, so the user saw the message read and never answered. Codex's TUI does the same. Re-driving the text would put it in history twice. `turn/start {input: []}` is accepted on 0.158.0 and 0.164.0 and samples the model on the history as it stands: after the second reproduction, the input-less turn answered the steer (the model saw `["FIRST prompt", "STEER S"]`, once each). An interrupt still drops unread steers (`clear_pending`), as Pass 38 found.
- **Resume restores the thread's own settings.** A bare `thread/resume` restores approval policy, reviewer, permission profile and effort on both 0.158.0 and 0.164.0. It restores the reasoning summary on 0.164.0 only (0.158.0 fell back to the config's). Live on 0.164.0, a thread set to `serviceTier: "priority"` resumed `priority`; the same thread resumed on 0.158.0 answered `default`. Explicit open params win: the driver's `sandbox: "workspace-write"`, `approvalPolicy: "on-request"`, `approvalsReviewer: "auto_review"` came back as sent over a thread left on `untrusted` / `user` / `:read-only`. `personality` is deprecated ("no longer select a style").
- **`thread/readState/changed` / `thread/readState/update`.** The notification arrives at every parent turn end, with `{firstUnread: {type: "turn", turnId} | {type: "threadStart"} | null, revision}`, just before `thread/status/changed {idle}`. `thread/read` carries it as a top-level `readState`. `update {operation: read, expectedRevision}` clears it; a stale revision is `-32600 "read state changed"`, `data.reason: "readStateConflict"`. See [codex.md › Tolerated notifications](codex.md#tolerated-notifications).
- **The patched zsh is gone.** On an old-glibc (glibc 2.17) cluster host, the release's `codex-package-x86_64-unknown-linux-musl.tar.gz` (sha256 matched `codex-package_SHA256SUMS`) holds `bin/`, `codex-path/` and `codex-resources/{bwrap, voice}`, with no zsh anywhere. `codex features list` reads `shell_zsh_fork removed false` and `unified_exec_zsh_fork removed false`. An earlier 0.159.2 install there still had the bundled zsh: `zsh -c true` exited 127, with `unified_exec_zsh_fork removed true`. An app-server `command/exec` of `/bin/sh -c "echo exec-ok"` with `sandboxPolicy: dangerFullAccess` exited 0 with `exec-ok`, so the zsh failure mode is over. The sandboxed path still fails on both such hosts for host reasons unrelated to zsh. On one, bwrap could not create a namespace (`ENOSPC`, user namespaces unavailable). On the other, bwrap could not create its bind target under a polyinstantiated `/tmp` (`Can't mkdir parents for /namespaces/tmp/<user>/codex-daemon-…`), with the bundled bwrap and with one on `PATH`. The checks were short, attended and run in the foreground, and each temp dir was removed.
- **Rewind answers.** `thread/revert` answers `turns: []` by contract on 0.158.0 and 0.164.0. For a six-turn thread of 20 KB prompts the answer was 21 402 bytes, against 145 669 for that thread's full-history resume. It is mostly `thread.preview`, the first user message whole, which Chimaera caps at 256 KiB. An `excludeTurns` param is accepted and ignored, so it is not sent. `thread/rollback` is `unknown variant` on both. In the 0.144.2 source its answer carried the turns, with no exclude option. Only a pre-revert binary reaches that fallback, so on such a binary a long thread's rollback answer is the one remaining whole-history line; nothing bounds it there but the ndjson cap.
- **Small items.** At 0.164.0, `ImageGenerationItem` is `{…, failure, savedPath?, inputImages?} & ({fileId} | {result})` (schema; the mock provider offers no image tool). The row never read `result`. `preModelRequest` / `postModelRequest` hooks run synchronously on the parent turn around every model request, after the `userMessage` echo; the startup-hook mapper drops them. The post-compaction accuracy `warning` is gone (#55355), and nothing waited on it.

### ADOPTED

- A user steer whose echo no new model response follows on its turn is owed an answer. A new response means any `item/started` except the known non-response kinds (`userMessage`, `hookPrompt`, `contextCompaction`, `functionCallOutput`, `enteredReviewMode`, `exitedReviewMode`, a child's `subAgentActivity {completed}`), or a text, reasoning or plan delta, or a plan update. A v2 `subAgentActivity` of another kind is the model's own spawn, message or interrupt, which v2 reports with no `collabAgentToolCall`. It is never an earlier item's completion or output, a token-usage update or a hook. A second review found that an allowlist of response kinds would turn every item kind a later Codex adds into an extra billed input-less turn. The kind table is now a denylist, so an unknown kind counts as an answer and fails toward the old behaviour. Delivery confirmation does not share it (third review): an unknown kind confirming an opening message would silence the "please resend" notice after an early Stop, so it keeps its own allowlist (`DELIVERY_PROOF_ITEMS`), which also counts the child's finish marker and a recorded tool output, as they prove the turn is past the startup barrier. `model_work_confirms_opening_input_but_pre_prompt_items_do_not` pins an unknown kind as unconfirmed. The first version also counted any later item frame and any token update. Review found that a late token update for the previous request, or a background command finishing after the echo, would have cancelled the owed turn. Over every steer echo in this pass's captures the order was: answered steers had the reply's `item/started` first, then the token update and the Stop hook (16 cases); the two leftovers had only the read state, the idle status and the turn end; a request superseded by a newer steer ran between its pre/post-model-request hooks with no item and no token update before the next echo (2 cases). Tests: `frames_of_earlier_work_after_a_leftover_echo_keep_the_turn_owed`, `a_superseded_request_then_an_answered_steer_owes_no_turn`, `a_steer_answered_by_a_spawn_owes_no_turn`, `an_unknown_item_after_a_steer_echo_counts_as_its_answer`. When that turn completes, the next turn opens with `turn/start {input: []}`: no bubble, no checkpoint, no delivery to confirm. Queued input that opens the next turn anyway takes its place. A Stop, an agent message (`SendIfRunning` never opens a turn), decline feedback, an interrupted or failed turn, and an active goal owe nothing (`read_unanswered` → `answer_owed`).
- `thread/resume` and `thread/fork` send `excludeTurns: true`. Without it the open answer carries the whole history as one line, which a long thread can push toward the 8 MiB ndjson cap, plus a full-history-hydration `deprecationNotice`. Nothing reads those turns: the handshake takes only the thread id, model and effort, and the subagent replay reads its own `thread/read`. Hermetic on 0.158.0 and 0.164.0: resume and fork both answered `turns: []` with no notice (2017 vs 3101 bytes for a two-turn resume). A `thread/revert`, a `thread/inject_items` and a turn after the open all worked, and the next model request carried the full history. `exclude_turns` is in the protocol source at rust-v0.144.2, rust-v0.153.0 and rust-v0.164.0, with no `deny_unknown_fields`, so no version gate is needed. Test: `thread_open_carries_the_create_time_model_and_resumed_effort` (resume and fork carry it, start does not).
- Hermetic tests from the captured frames: `a_steer_read_as_its_turn_finishes_opens_an_inputless_turn`, `a_steer_answered_in_its_turn_owes_no_turn`, `queued_input_takes_the_turn_an_unanswered_steer_was_owed`, `an_agent_message_or_a_stop_never_opens_the_owed_turn`, `a_steer_refused_by_a_finishing_turn_opens_the_next_turn_once` (refusal before and after `turn/completed`), `an_image_item_without_result_still_draws_its_row` (the 0.164.0 `fileId` shape, neither path nor result, a `failure`), and `model_request_hooks_are_not_startup_hooks` (the captured pre/post frames).

### Settled, nothing changed

- **Resume.** The driver keeps every value it sends at thread open. `sandbox` / `approvalPolicy` / `approvalsReviewer` stay explicit. The header's starting mode must be known, and the conversation's remembered mode, the user's pick in Chimaera, then replays only when it differs. So that pick wins over one made in another Codex client. The effort replay already runs only when the index differs from the restored value. `summary: "auto"` rides every `turn/start` (Pass 31), so the restored summary never applies. Chimaera sends no `serviceTier` (Fast not adopted, Pass 30) and no `personality`. A Fast tier picked in another Codex client therefore now carries into a Chimaera resume, with no indicator in Chimaera.
- **Not adopted.** `thread/readState/*` is the Codex app's unread marker. Chimaera has no "the user has seen this chat" signal to drive it, and nothing in Chimaera would read it. `feedback/save`, `thread/sample` / `thread/sample/cancel` and the prediction forks have no product use.

### Gate (Pass 54)

- `cargo test -p chimaera-agent`: every hermetic target passed (lib 423, manager 40, wire contract 19). `cargo clippy -p chimaera-agent --all-targets -- -D warnings` was clean.
- The Codex part of `just chat-smoke` on 0.164.0 (`/tmp/codex-latest/node_modules/.bin` first on PATH, `~/.chimaera/shims` stripped, `CLAUDE*` unset; `cargo test -p chimaera-agent --test live -- --ignored --test-threads=1 codex`) passed 15/15 in 216 s. The finishing-turn race itself cannot be timed against a real model; its live evidence is the hermetic reproduction above.
- After the review fixes (the narrower model-step rule, the rewind facts): `cargo test -p chimaera-agent` passed (lib 427, manager 40, wire contract 19), clippy was clean, and the Codex part of `just chat-smoke` on 0.164.0 passed 15/15 again in 174 s.
- After the second review (the denylist kind table): `cargo test -p chimaera-agent` passed (lib 429, manager 40, wire contract 19), clippy was clean, and the Codex part of `just chat-smoke` on 0.164.0 passed 15/15 in 189 s.
- After the third review (delivery keeps `DELIVERY_PROOF_ITEMS`), on the head merged with main: the full `just chat-smoke` with claude 2.1.310 and codex 0.164.0 first on PATH, 42 passed, 0 failed (all 15 Codex cases included).

## Pass 55 — 2026-10-23: the auto-compact threshold, and resuming across a compaction (claude 2.1.310, codex 0.164.0)

Issue #347 follow-up: let the user set at what percentage each CLI compacts, using only the CLIs' own mechanisms, and check what an automatic compaction does to resume, rewind and fork. Sources: the claude 2.1.310 binary's strings (the auto-compact resolver, `get_context_usage`, the flag-settings applier), the official env-var and model-config docs, the codex `rust-v0.164.0` source (`core/src/session/context_window.rs`, `core/src/session/turn.rs`, `models-manager/src/model_info.rs`, `config.schema.json`) and its `app-server generate-ts` schema; free control-channel probes and billed turns (claude haiku, codex gpt-5.6-luna; under $0.1 in total) with isolated installs, `CLAUDE*` scrubbed. `~/.claude/settings.json` unchanged throughout. `~/.codex/config.toml` changed twice during the session (18:29 and 18:40), at times no probe of this pass was writing: the second diff is the Codex desktop app's `conversationDetailMode` preference, and no entry mentions a probe directory; later codex runs left it unchanged.

### Claude Code

- **Every current model compacts early by default.** `get_context_usage` for haiku, sonnet, opus, fable and the `[1m]` aliases: `maxTokens` 1,000,000, `autocompactSource:"model-default"`, `autoCompactThreshold` 967,000, an "Autocompact buffer" category of 33,000. Pass 50's "reactive by default" holds only for a window whose source is `"auto"` (an unrecognized model without enforcement), where the percentage below is ignored too.
- **The percentage.** `CLAUDE_AUTOCOMPACT_PCT_OVERRIDE` (docs: "the percentage (1-100) of the auto-compact window … can't raise the threshold"). Bundle: threshold = `min(floor(W × pct / 100), W − 13,000)` with `W` = window − min(max output, 20,000), read from `process.env` at every check, the value used only when `0 < pct ≤ 100` after `parseFloat`. `get_context_usage` never reflects it: `autoCompactThreshold` is always `W − 13,000` (live: 967,000 with the variable at 80). So the CLI's own threshold under a percentage is `min(floor((autoCompactThreshold + 13,000) × pct / 100), autoCompactThreshold)`; at 80% on a 1M window that is 784,000, 78.4% of the meter.
- **Per session, through the settings file.** A `--settings` file's `env` is copied into the process environment: `{"env":{"CLAUDE_AUTOCOMPACT_PCT_OVERRIDE":"2"}}` compacted a haiku chat at its second and third turns (the first attempt `too_few_groups`), and `"90"` in the flag layer beat an inherited `CLAUDE_AUTOCOMPACT_PCT_OVERRIDE=2` (three turns to 49k tokens, no compaction). `get_settings` `effective.env` merges per key, flag over project over user (free, with a throwaway project `.claude/settings.json`). `apply_flag_settings {env:{…:"2"}}` in a running process made its next turns compact (billed), so the value can change mid-session; Chimaera does not offer that, as Codex cannot (below).
- **Not used: `autoCompactWindow`.** In `--settings` it makes `maxTokens` (the meter's denominator) the window itself (800,000 → `maxTokens` 800,000, threshold 767,000, `autocompactSource:"settings"`), so the context percentage would stop meaning the model's window; `apply_flag_settings {autoCompactWindow}` was read back but changed nothing before a turn.
- **Resume across a compaction (free, after billed setup).** The session id is unchanged by an auto compaction (Pass 50 holds). `--resume` loads the chain after the latest boundary: 34,588 tokens after reopening a session whose full transcript was ~95k. `--fork-session --resume-session-at` with an assistant uuid from after the boundary works (17,344 tokens); with one from before it the CLI prints "No message found with message.uuid of: <uuid>" and ends with `result {subtype:"error_during_execution", num_turns:0}`, even for the boundary's own `preserved_segment.head_uuid`.

### Codex

- **The percentage.** `model_post_turn_compact_threshold_percent` (u8, "Percentage of the usable context window that triggers compaction after a final response. Existing auto-compaction limits still apply. Omitted or zero disables turn-end compaction"). After a final answer, with no pending input, the turn compacts when `active × 100 >= usable × pct`, the usable window being `modelContextWindow` (95% of `context_window`; 258,400 for the 272k models), the meter's own denominator. The 90%-of-window token limit (`model_auto_compact_token_limit`, `min(config, 90%)`) and a `ContextWindowExceeded` still compact earlier, mid-turn.
- **Per thread.** `thread/start` / `thread/resume` / `thread/fork` `config` takes it (150 refuses the open: "failed to load configuration: model_post_turn_compact_threshold_percent must be between 0 and 100"); at 3% every turn ended `agentMessage`, `contextCompaction` started/completed, `turn/completed`, all in the same turn (billed). `turn/start` has no `config`, so it cannot change on a loaded thread.
- **What it reports.** The thread id is unchanged. Inside the compaction, `thread/tokenUsage/updated` carries Codex's own estimate of the compacted history (`recompute_token_usage`, a byte estimate with the base instructions: 19,039 where the next real request measured 16,465), so on a small thread the meter can read higher after a compaction than before; on a long one it drops. `thread/resume` replays that estimate. `thread/revert {beforeTurnId}` across compacted turns restored the earlier history (a turn later the model counted one note, not three) on the same thread id; `thread/rollback` is gone on 0.164.0 ("unknown variant").

### Adopted

- The daemon setting `agents.autoCompactAt`: Agent default (writes nothing) or 50–90% in steps of 5 (below half the window each compaction costs a request and detail for little gain; at 90 and above both CLIs' own limits come first). Claude: the generated `--settings` file's `env.CLAUDE_AUTOCOMPACT_PCT_OVERRIDE`, written at every spawn and rewritten (or removed) in a reused file at each respawn (`agents::Compaction`, `refresh_settings_compaction`). Codex: `SpawnSpec.auto_compact_at` → thread-open `config.model_post_turn_compact_threshold_percent`; a Codex TUI gets `-c model_post_turn_compact_threshold_percent=N`. Both from the next start or resume.
- `ContextUsage.auto_compact_at` (tokens, additive, absent when unknown). Claude: from `get_settings` `effective.env` and the turn-end `get_context_usage`, only while `isAutoCompactEnabled` and `autocompactSource` is a source other than `"auto"`. Codex: `ceil(modelContextWindow × pct / 100)` from the thread's percentage (Chimaera's, else the user's `config/read` value), never past the user's own `model_auto_compact_token_limit`; none when that limit is scoped `body_after_prefix`.
- The usage popover draws the threshold as a notch on the Context bar and says "Auto-compact at N%" (beside Claude's switch; alone for Codex), hidden while auto-compact is off or held off.
- A Claude rewind to a checkpoint journaled before a completed compaction is refused before any stop (409, "the conversation was compacted after this message …"); the rewind dialog keeps "restore files" only, with the reason. A same-agent native fork from there falls back to the portable handoff. Before, the rewind stopped the chat, cut the journal and respawned a CLI that exited at once.

### Gate (Pass 55)

- Hermetic: `claude.rs` `autocompact_pct_reads_like_the_cli`, `auto_compact_at_follows_the_merged_settings_env`; `codex.rs` `auto_compact_at_rides_every_thread_open`, `compact_threshold_follows_the_thread_config`; `agents.rs` `auto_compact_rides_the_session_settings_file` (env written, refreshed, removed); `tests/settings.rs` `auto_compact_at_setting_takes_only_the_offered_steps`; `launcher.rs` `codex_tui_takes_the_compaction_threshold_as_config`; `chat.rs` `claude_anchors_before_a_compaction_are_not_native`; the web UI's store tests and the wire fixture (`context_usage` with `auto_compact_at`).
- Live, new: `claude_auto_compact_threshold_inputs_are_reported` (raw control channel, free: the settings `env` reads back, the source is enforced, the reported threshold is unlowered).
- Live on an isolated daemon (claude 2.1.310 haiku with `CLAUDE_CODE_AUTO_COMPACT_WINDOW=100000` from the host prelude, so 50% is 40,000 tokens; codex 0.164.0 luna through a test-only wrapper adding `-c model_context_window=40000`, so 50% is 19,000): the settings file carried `"50"`; the meter reported `auto_compact_at: 40000`; turn 3 compacted (`trigger:"auto"`, 48,310 tokens summarized) and the meter dropped to 37,149; the native id stayed. Rewinds to checkpoints before the compaction answered 409 with the chat still running; a fork from there started as a portable branch; a rewind after it forked natively and the branch's new id was followed. After `agents.autoCompactAt` moved to 70 and the daemon restarted, the resurrected chat resumed the rewound branch's id, its file said `"70"` and the meter `56000`; a reopen from Recents the same; a terminal-view switch rewrote the reused file to the then-current `"50"`; Agent default removed the `env` and the meter's threshold. Codex: the meter reported 19,000 of 38,000, a turn ending at 54% compacted in-turn (`trigger:"auto"`), a rewind across that compaction kept the thread id with one note in history, the resumed thread compacted again at 54%, and its terminal view ran `codex resume <id> … -c model_post_turn_compact_threshold_percent=50`. Screenshots of the Settings rows and the popover in light and dark.
- Full `just chat-smoke`, 2026-10-23, claude 2.1.310 and codex-cli 0.164.0 first on `PATH` (`~/.chimaera/shims` removed, `CLAUDE*` scrubbed): 38 passed, 0 failed, 592 s, the new `claude_auto_compact_threshold_inputs_are_reported` included. `~/.claude/settings.json` and `~/.codex/config.toml` hashes unchanged across the run. `TESTED_CLAUDE_VERSION` / `TESTED_CODEX_VERSION` stay where they are: a drift pass moves the pins.

## Pass 56 — 2026-10-29: a turn/start that meets a running turn (hermetic app-server probe, codex 0.158.0)

Reported: a Codex chat stopped during a flaky network stretch (auto review timed out, "Reconnecting… 5/5", the WebSocket-to-HTTPS fallback). The next message rendered delivered and got no reply; the one after it sat as a dashed "next step" while the chat looked idle, forever. In another chat a waking agent message did the same, and later turned red "not delivered — it's in their inbox" on the reader's own chat.

**Method.** The user's codex-cli 0.158.0 `app-server` on an isolated `CODEX_HOME` against a scripted local Responses server (a request whose last user text contains a marker holds its stream open, another delays its answer), driven by a JSON-RPC client. Not billed. 0.164.0, the pin, was not on this machine.

### Findings

- **`turn/start` during a running turn joins it.** Sent 3 s into a turn whose model request never answers, `turn/start {input, clientUserMessageId}` was answered at once with `{turn: {id: <the running turn>, status: "inProgress", items: []}}`, and no `turn/started` followed. Sent 1.5 s into a turn whose request answers after 4 s, the same; the running turn then echoed the joined input (`userMessage`, our `clientId`, the running `turnId`) after its first answer, answered it in a second model request inside the same turn, and completed once. So a joined input is read like a steer.
- **A fresh turn's answer precedes its start.** The `turn/start` answer (with the new turn's id) arrived 1–20 ms before `turn/started`, on every fresh turn in the probes.
- **An interrupt of a stalled request ends the turn at once.** `turn/interrupt` 3 s into a stalled request: `{}`, `thread/status/changed {idle}` and `turn/completed {status: "interrupted"}` within 10 ms; a `turn/start` sent right after the interrupt opened a fresh turn, and the model request carried the `<turn_aborted>` marker before the new input. The slow Stop in the report (codex retrying a dropped connection) could not be reproduced against a local server.

### The mechanism

The interrupt watchdog closes a turn when Codex has not answered a Stop within 1.5 s, while Codex's turn can live on. The driver, idle, opened the next send with `turn/start`; Codex joined it into the old turn, and the driver waited in `turn_pending` for a `turn/started` that never comes. Nothing cleared that state but the old turn's own end: the chat showed idle (no `TurnStarted`), every later send was held as a start-window send ("next step"), the idle flush was gated off by `turn_pending`, and the daemon, seeing an idle chat, woke it with agent messages that queued the same way.

Separately, an agent message (`SendIfRunning`) that missed its turn was settled `Dropped` only inside `start_next_queued`, after its gates: a pending or refused model choice, or an unanswered sibling steer, kept it "next step" on an idle chat (and out of the reader's inbox) until the user's next send.

### ADOPTED

- A `turn/start` answer that names the turn the driver last saw start adopts it (`adopt_running_turn`): `TurnStarted` for it, `turn_pending` cleared, start-window Steer clicks flushed, and the opening input confirmed only by its exact echo (`opening_turn_owned = false`). The TurnStart-refusal adoption path (`expected active turn id`) now emits `TurnStarted` the same way. An answer naming any other turn arms `start_ack`; if its `turn/started` has not come within `START_ACK_GRACE_TICKS` (3 s), that turn is adopted. A `turn/started` for a turn already adopted is ignored.
- A joined opening input echoed as its completed turn ends, with no model response after it, is owed an input-less turn like a steer (Pass 54).
- `start_next_queued` settles missed agent messages `Dropped` before its gates.
- The dropped agent-message card reads "not delivered — still in this agent's inbox" (it was "it's in their inbox", wrong on the reader's own chat).
- Hermetic tests: `a_start_joined_into_the_turn_the_watchdog_closed_adopts_that_turn`, `a_joined_opening_echo_confirms_it_and_an_unanswered_one_is_owed`, `an_accepted_start_that_never_starts_is_adopted_after_the_grace`, `a_start_answered_before_its_turn_started_opens_one_turn`, `an_agent_message_that_missed_its_turn_drops_whatever_holds_the_queue`.

### Not changed

- A collab child thread keeps its row after the parent turn ends, watchdog or not: children are process-scoped and finish on their own (Pass 16), so "N subagents working" after a Stop is not by itself wrong.
- An agent message delivered as a wake (`Send`, the "chimaera delivered this while you were idle" caption) is settled read when the driver takes it; if the driver later drops it (the interrupt watchdog or teardown), the card's "still in this agent's inbox" is not true for it. Rare after this pass, since a wake now finds the chat running whenever the driver is.
- A `turn/steer` that Codex never answers still holds the next-run FIFO (`steer_in_flight`); Codex answered every steer at once in all probes.

### Gate (Pass 56)

- `cargo test -p chimaera-agent`: lib 454, manager 41, wire contract 19 passed. `cargo clippy -p chimaera-agent --all-targets -- -D warnings` clean. Web UI `check` and `test` (2914) passed.
- The Codex part of `just chat-smoke`, 2026-10-29, codex-cli 0.164.0: 14 of 15 passed, every driver test included. The one failure, `codex_collab_subagent_surface`, was a stale raw-wire order assertion, unrelated to this change (Pass 58).

## Pass 57 — 2026-10-29: a Claude waiting message that never resolves (claude 2.1.310 binary read, hermetic)

Reported: in Claude chats a waiting bubble ("next step" or "after this turn") sometimes never resolves while the chat sits idle or after its turn ended, "when you press Send now etc." The Codex sibling (Pass 56) was a driver that waited forever for a turn the CLI had joined into a hidden one.

**Method.** The Claude driver's queue paths were walked against the 2.1.310 binary's schema text for `command_lifecycle`, `interrupt {send_now, message_uuid, for_user_message_uuids}`, its receipt (`still_queued`, `put_back`, `send_now`, `turn`) and `requeue_if_interrupted_within_ms`, then the manager, the journal and the web UI's reducer. No model turns; nothing billed.

### Findings

- **A hard daemon stop strands every waiting message.** The driver's teardown (`drain_pending`) settles each message it holds `dropped`, but only a driver that gets to run it does. A daemon that dies hard (crash, SIGKILL, OOM, power loss, a cluster job reaching its limit) leaves the journal ending with `UserMessage {queued: true}` and no `UserMessageUpdate`. The respawned chat reuses that journal, so the replay rebuilds the bubble, but the new driver never minted that id: `command_lifecycle` frames for it never come (its queue died with the old process), `SendNow` finds it in neither `awaiting_read` nor `queued_sends` and does nothing, and only ✕ (a `Cancelled` tombstone) clears it. The manager already put an empty `BackgroundTasks`, `Schedule` and `Goal` ahead of a new driver for the same reason; waiting messages had no such boundary.
- **The Codex trap does not exist in the Claude driver.** Claude has no "start pending" state: an idle send writes a plain `user` frame and opens its turn at once. After the interrupt watchdog closes a turn the CLI is still running, a fresh send is queued by the CLI behind that turn and its frames reopen a turn (`ensure_turn`); a message already in `awaiting_read` resolves on its `started` when the hidden turn ends. While no frame comes the chat reads idle and Send now is hidden (and a no-op in the driver when idle), so a CLI turn that never ends keeps those messages waiting; that is the CLI's turn, not a driver wait.
- **Send now.** `stopped` promises the stopped turn's result, then the waiting messages `started`; `delivering` keeps the turn and the message is read at its next step; `nothing_waiting` with `message_uuid` means the turn already took it in (its `started` is on the way) or the CLI does not know it. The schema text lists every case (claude-code.md); each but a process on its way out ends in a lifecycle frame for the message, and teardown drops the rest. A send-now that put back a just-taken message runs that message as a turn of its own first, so the message Send now was pressed on can wait through that turn; it still runs after it. A plain-interrupt fallback (a held message, or a CLI without `interrupt_send_now_v1`) is a Stop whose result flushes the held batch.
- **Taken holds** (`interrupt_requeue_taken_v1`) always end: the reply's first main-thread frame, a result with no Stop in flight, the 2 s window (restarted only by a `requesting` status that lists the message), the Stop's receipt, ✕, or teardown. A Send now pressed on a taken bubble does nothing, and the bubble resolves within the window.
- **Lifecycle coverage.** The schema promises a stdin message with a `uuid` `queued`, then `started` and one terminal state (a turn that throws can leave `started` alone, which already resolves it); `started` is skipped only for a put-back prompt, which reports `queued` again first. A terminal state with no `started` (`completed`) resolves `sent`; a result's `user_message_uuids` backstops a missing `started`. Claude has no idle flush; `turn_starting` is cleared by the turn's first frame, any result, or the watchdog, and a send while it is stuck is written with its priority, which an idle CLI runs at once.
- **The retained-Send budget** (`lib.rs`) pairs each reservation with its echo and releases it on any `UserMessageUpdate`; a stranded message holds its slot until the process exits (`Exited` clears the budget). Exhausting it refuses the send with an error; it never makes a later send queue.
- **Not fixed: a warm client that reconnects across a journal compaction misses the gap.** The store ignores `ready.replay_from`, and a compaction (`FILE_CAP` 4 MiB → 2 MiB) can drop events past a disconnected client's cursor; the replay then begins at the `Truncated` marker, and a `UserMessageUpdate` inside the gap never reaches that store, so its bubble stays until a reload. Fixing it means resetting the warm store at a gap, which also drops state the compacted file no longer re-delivers (Init, the catalog); left for its own change.
- **Not fixed: a Stop after the watchdog can be spared.** A fresh send after the watchdog closed a still-running turn sets `turn_messages` to that send alone; while the CLI still holds it queued behind the hidden turn, a Stop naming it answers `turn: "spared"` and stops nothing. Send now on a waiting message still reaches that turn (`send_now` names no turn).

### ADOPTED

- `Journal::reopened().waiting` folds, on open and on every append, the queued echoes no `UserMessageUpdate` settled (newest `WAITING_CAP` = `RETAINED_SENDS_MAX`, since a process never holds more). `ChatManager::spawn` journals `UserMessageUpdate {dropped}` for each, after the background, schedule and goal resets and before the driver's first event. A driver's own teardown leaves none, so an ordinary respawn adds nothing. Applies to every agent.
- claude-code.md records the `send_now` receipt's schema text.

### Gate (Pass 57)

- Hermetic: `tests/manager.rs` `spawn_settles_waiting_sends_a_dead_process_stranded` (failed before the change: the stranded id got no update), `journal.rs` `reopening_remembers_unsettled_waiting_messages`.
- `just chat-smoke` not run: no driver wire behavior changed.

## Pass 58 — 2026-10-29: a subagent's finish marker now precedes its turn end (codex 0.164.0)

Found by the Codex `just chat-smoke` run for the stuck "next step" fix: `codex_collab_subagent_surface` failed three runs in a row on its frame-order assertion, with codex-cli 0.164.0 (npm) and the CLI's default model `gpt-6.1-sol`. One billed run with a temporary frame dump captured the order.

### Codex

- At a child's finish the parent's `subAgentActivity {completed}` marker (`item/started`, then `item/completed`) now arrives right after the child's final `agentMessage` and BEFORE the child's own `turn/completed`. Then the child's `turn/completed`, the parent's `collabAgentToolCall` (`wait`) `item/completed`, the parent's final answer, its Stop hook, and the parent's `turn/completed`. Pass 43 (0.162.1) had the child's turn end between the marker's two frames, so a test keyed on the marker's `item/completed` saw the turn end first.

### Adopted

- No driver change: a `completed` marker while the agent's turn is known to run is already a no-op, and the turn end closes the row with one `SubagentFinished` quoting the final answer.
- `tests/live.rs` `codex_collab_subagent_surface` accepts either order and asserts that the marker arrives at all.

### Gate (Pass 58)

- Hermetic, new: `codex.rs` `completed_marker_before_the_agent_turn_end_leaves_the_close_to_it` (the 0.164.0 order: one finish line, closed on the turn end, no new stint).
- Live: `codex_collab_subagent_surface` passes on codex-cli 0.164.0 with the relaxed assertion; `driver_codex_spawned_agents_draw_rows_on_both_runtimes` passed in the same day's Codex smoke.

## Pass 59 (2026-11-04 — live probes claude 2.1.318, codex 0.166.0, grok 1.0.70, agy-acp 1.4.5, cursor-agent 2026.10.22): drift pass to the latest of all five agents. Pins moved; two Claude mappings ADOPTED.

Every agent's newest release against its pin: Claude Code 2.1.310 → 2.1.318 (npm latest; `stable` is 2.1.311, no 2.1.313 was published), Codex 0.164.0 → 0.166.0 (npm and GitHub latest; 0.165.0 between), Grok Build 1.0.46 → 1.0.70 (the stable channel), the standalone agy-acp-server 1.2.1 → 1.4.5, and Cursor CLI 2026.10.14 → 2026.10.22.

**Method.** Each version was installed beside the user's own, never over it: Claude and Codex into throwaway npm prefixes, agy-acp 1.4.5 and Cursor 2026.10.22 downloaded from their official sources into a scratch folder; Grok 1.0.70 was already the managed install. `~/.claude/settings.json` hashed the same before and after every Claude probe. Probes:

- Claude, on 2.1.310 and 2.1.318: a no-turn `initialize`; one billed haiku turn (Bash `echo hi`, then `ok`) with every frame logged and key sets diffed per frame kind; a no-turn `get_settings` + `mcp_status` on haiku and opus; `claude auth status --json`; `--help` and `sdk-tools.d.ts` diffs; the binaries' literal sets (subtypes, types, `*_vN` tokens) and all 2.5k zod `.describe()` strings paired old → new. Then the held-message ✕ probe below (four billed runs).
- Codex, on 0.164.0 and 0.166.0: `generate-ts` / `generate-json-schema` (stable and `--experimental`) diffed; `--help`, `app-server --help` and `features list` diffed; one billed `echo hi` turn per version on gpt-5.6-luna and on the default model, frames diffed; an unknown model on each. Release notes rust-v0.165.0 and rust-v0.166.0 and the PRs they cite.
- ACP: raw stdio clients against each new and pinned version: `initialize`, `session/new`, one billed `session/prompt` running `echo hi` (allow-once), `session/load` / resume, an image, MCP pre-approval through a stand-in HTTP server named `chimaera`, and the system-context `_meta` fields. 14 billed turns in all.
- Issue #355 (Send now with several waiting messages): Claude 2.1.318 and 2.1.310 (five billed haiku runs) and Codex 0.166.0 (five billed gpt-5.6-luna runs) with A and B sent for the next step and C after the turn, during a foreground command.

### Findings: Claude Code 2.1.318

- **No drift in anything the driver maps.** The `initialize` response adds one key, `hook_on_failure_supported`; its `capabilities`, models, agents and output styles are unchanged; the command catalog adds `send-to-project` (82). `system/init.capabilities` adds `ask_user_question_unanswered_v1` (14 in all); the four tokens the driver keys on are present. `system/init` adds `ultrathink_available` / `ultrathink_typed_raises`; `result` adds `credential_expires_at` and two cache-creation usage fields; `get_settings` adds `applied.ultrathinkAvailable`. The `assistant`, `stream_event`, `command_lifecycle`, `system/status`, `rate_limit_event`, `tool_result` and `mcp_status` key sets are unchanged. Removed, never consumed: the `FileReadOutput` variant `file_unchanged`, the attachment `output_limit_note`, and a flag value `short_v2`. See [claude-code.md › Handshake](claude-code.md#handshake-and-initialize) and [Tolerated frames](claude-code.md#tolerated-frames).
- **A held message's ✕ was lost (ADOPTED).** 2.1.318 counts a message read from stdin but not yet queued (held behind a model check or start-up work) as waiting: a Stop lists it in `still_queued`. The schema says `cancel_async_message` on it answers `cancelled: false` and "plants a cancel-pending mark, which the drain honours once the message is queued". Live it did not: with a foreground Bash running, `set_model`, then B (`next`) and `cancel_async_message B` in the same instant, the answer was `{cancelled: false}`, then B `queued`, `started` and `completed`, read into the running turn. That held for `opus[1m]` (a 12.5 s check) and `claude-fable-5-1` (2.2 s); `sonnet` (0.1 s) answered `set_model` before B queued and the ✕ worked. A second `cancel_async_message B` sent on that `queued` frame answered `{cancelled: true}` after its `cancelled` frame, and B never ran. The driver now remembers a `false` answer for a message still in `awaiting_read` (`held_cancels`), sends the cancel once more on its `queued` frame, and resolves the `cancelled` frame `Cancelled`. Before, the bubble stayed waiting and then ran.
- **`system/session_writes_lost` (2.1.317, ADOPTED).** `{error_code: "ENOSPC" | "EDQUOT", lost: ["transcript" | "global_config"], transcript_session_ids?}`, "Sent at most once, as the CLI exits, after the last result"; `-p` then exits 1. It fell through the silent arm; it is now one Notice naming what was lost and why. Schema only; a full disk was not provoked.
- New, not adopted: `ask_user_question_unanswered_v1` (an AskUserQuestion answer may mark a question `skipped` / `replied_in_chat` / `dismissed`); the `ui_placed` system push (Mods `$.ui.place`) and the opt-in `ui_prompt_paint` control; `pending_elicitation_requests` on `initialize`; the binary-only tokens `start_shell_task_v1`, `mcp_status_no_config_v1`, `background_tasks_moves_bash_v1`, `reply_gate_policy{,_disabled,_refused}_v1`, `read_widget_context_v1`, `program_use_case_stamps_v1`; the cloud-worker subtypes `inherited_asks_settled`, `start_folder`. `send_now: "delivering"` gains one case (the turn is compacting by itself: the CLI lets it end, then moves or stops); the driver already waits for the lifecycle frame.
- Issue #355 does not reproduce on Claude (2.1.318 and 2.1.310): whichever of A, B or C `interrupt {send_now, message_uuid}` names, the receipt is `{still_queued: [A, B, C], send_now: "stopped"}`, A and B start in the same millisecond as one turn, and C starts at that turn's end as its own turn; a second send-now 0.4 s later answers `delivering` and changes nothing.

### Changelog review: Claude Code 2.1.311–2.1.318

Only entries that matter to a host driving the CLI structurally; TUI, IDE, Slack and cloud-only entries were skipped. 2.1.315 has no changelog section.

| Version | Change | Chimaera today | Recommendation |
|---|---|---|---|
| 2.1.318 | `credential_expires_at` on `-p` results; `loginExpiresAt` in `claude auth status --json` | Neither is read; `agent_auth.rs` reads `loggedIn` | Adopt later: warn ahead of a sign-in expiry |
| 2.1.318 | A message sent right after a model change is stopped or cancelled like a queued one | ✕ on it was lost (above) | **Adopted** |
| 2.1.318 | Background subagents move a shell command to the background after 3 min | Lanes from `background_tasks_changed` | Ignore |
| 2.1.318 | Mods: `prompt.submit` attachments stay in the turn; `$.model.fork` takes `effort` | Chimaera hosts Mods | Ignore; `chat-mods-smoke` |
| 2.1.318 | Shared network homes: `~/.claude.json` and login survival fixes; an invalid `~/.claude.json` refuses non-interactive starts with a restore hint | Startup failure reaches `report_startup_failure` | Adopt later: show `startup_failure_reason` / `errors` verbatim |
| 2.1.317 | `session_writes_lost`; `-p` exits 1 when a full disk or quota lost writes | Silently dropped | **Adopted** |
| 2.1.317 | SDK hook callbacks take `onFailure: "block"` | No SDK callbacks | Ignore |
| 2.1.317 | Self-paced `/loop` wakeups that went unscheduled when a field was missing | `autonomy.rs` keys on `scheduledFor` | Ignore (benefits) |
| 2.1.317 | `claude -p` inside a session no longer shares its session id | The daemon scrubs `CLAUDE_CODE_SESSION_ID` / `CHILD_SESSION` | Ignore |
| 2.1.316 / 2.1.311 | `ultrathink` raises effort to xhigh; `ultrathink_available` / `_typed_raises`, user frame `ultrathink_typed` | No ultrathink support | Adopt later, while init says `ultrathink_typed_raises` (false on this account) |
| 2.1.316 | Shell commands no longer left running when Claude exits by itself | SIGTERM-first teardown | Ignore (benefits) |
| 2.1.314 | `permissions.blockWritesOutsideWorkingDirectories`; host-only `--settings` keys for working-dir spelling and extra read paths | Not set | Adopt later, if a workspace needs a write fence |
| 2.1.314 | `-p` no longer exits 0 with no output on a startup failure | Benefits | Ignore |
| 2.1.311 | Interrupt no longer stalls behind an MCP resource read; `-p` transcript ordering; SubagentStop no longer fires twice a minute | — | Ignore (benefits) |
| 2.1.311 | stream-json escapes DEL, C1 and Unicode format characters as `\uXXXX` | serde parse | Ignore |
| binary | `ask_user_question_unanswered_v1` | `QuestionCard` has no skip; the answer sends `answers` only | Adopt later |
| binary | `ui_placed` (Mods `$.ui.place`) | Dropped, so placed rows are not drawn | Adopt later (Mods parity) |

### Findings: Codex 0.166.0

- **No drift in anything the driver maps.** `ServerNotification`, `ServerRequest` and `ClientNotification` are byte-identical to 0.164.0 in the stable and experimental schemas; no definition was removed; the method unions grew 277 → 281, all additions; every method string the driver and daemon send is still present (besides the known fallbacks `turn/failed`, `thread/rollback`, `item/plan`). `--help` and `app-server --help` are identical. Live, the only frame differences are flat `startedAtMs` / `completedAtMs` on every item and two new `config/read` keys; frame order is identical.
- `CodexErrorInfo` adds `modelNotFound` (an unknown model is now a readable, terminal message, where 0.164.0 showed the raw JSON body) and `policyCapacityUnavailable`; `ModelProviderError` data names a provider mismatch. Not read; the message shows as it comes. See [codex.md › Turn lifecycle](codex.md#turn-lifecycle).
- `HookMetadata` already carried `handlerType` / `command` / `async` at 0.164.0 (codex.md said no command field); 0.166.0 adds `environmentId`. `review/start` is in both schemas (codex.md said no `review/*` RPC exists); 0.166.0 drops its `detached` delivery. Both lines corrected.
- With no `model` in config, both versions open `gpt-6.1-sol` and it works. The probed account is now Plus: two rate-limit windows (300 min and 10080 min) with credits — recorded in [codex.md › Usage limits](codex.md#usage-limits). `model/list` is identical on both versions and includes GPT-6.1 Terra, now in the launcher's fresh-launch fallback list.
- `instant_interrupt` stays default-on. **Issue #355 reproduces on Codex under it:** a steer sent during a foreground command echoes within 1 s, so its bubble resolves sent before the agent answered; Send now's `turn/interrupt` then re-drives only unechoed steers, and the echoed ones are never answered (a `turn/start` with new input ignores them; `turn/start {input: []}` answers them). With `instant_interrupt=false` the re-drive delivers both. The fix is Pass 60.

### Release notes: Codex 0.165.0–0.166.0

| Version | PR | Change | Chimaera today | Recommendation |
|---|---|---|---|---|
| 0.165 | #56445 | `model_not_found` terminal, provider message kept, `modelNotFound` | Shown as an Error; the turn aborts | Benefits now; adopt later: a "pick another model" hint |
| 0.166 | #57452 | `policyCapacityUnavailable`, retried per Retry-After | `willRetry` notice | Ignore |
| 0.166 | #57840 | Resume / input rejected on a provider mismatch, with `ModelProviderError` | A startup error or "turn/start failed: …" | Adopt later: name the fix from `error.data.type` |
| 0.166 | #57172, #57420 | Item lifecycle timestamps | Durations from `durationMs` | Adopt later: real times in subagent replays |
| 0.165 | #56163 | Effort changes mid-conversation on by default | `thread/settings/update` + read-back | Ignore |
| 0.165 | #56330, #56133 | Agent-message wakes no longer restart work after an interrupt or a Plan switch | Server-started turns are generic | Ignore (benefits) |
| 0.166 | #57227, #57839 | Resume and fork keep acknowledged permissions and reasoning-token accounting | Explicit settings at open | Ignore |
| 0.166 | #57787, #57788 | Thread startup / shutdown races fixed | The Pass 46 "active writer" workaround | Ignore; keep it |
| 0.166 | #57242 | `thread_unload_delay_secs` 1800 → 60 for an unsubscribed idle thread | One subscribed connection per chat | Ignore |
| 0.166 | #57513 | The npm `codex.js` `execve`s the native binary | Own process group + killpg | Ignore (SIGTERM now reaches codex directly) |
| 0.166 | #57181, #57279 | Named untrusted `additionalContext` | Agent messages steer as user input | Adopt later, once `untrusted_as_tool_output` is stable |
| 0.165 | #56465 | `thread/memory/read` (experimental) | None | Adopt later, for Knowledge |
| 0.166 | #57249 | `features.plugin_discovery_prefetch=false` skips startup plugin fetches | Inventory probes start full app-servers | Adopt later, version-gated |
| 0.165/0.166 | #57337, #57293 | GPT-6.1 Terra | Missing from the fallback list | **Adopted** (`launcher.rs`) |

### Findings: ACP

- **Grok 1.0.70:** the handshake equals 1.0.46's except `promptCapabilities.image: true` (images below 512 px are rejected by the model). Shell permission requests offer a fourth option, `reject-always`, which the mapper already handles, and carry `x.ai/requestingSessionId`. `_x.ai/billing` lost `creditUsagePercent` server-side (1.0.46 too), so the Grok limit chip shows nothing. New and not adopted: `_meta.rules` system text, `session_info_update` titles, per-turn usage and cost, `_x.ai/queue/changed`.
- **agy-acp 1.4.5:** `configOptions` reshaped (model families plus a `thinking_level` option), so a saved effort-suffixed pick no longer restores; `usage_update` and prompt `usage` are now sent; `allow_always` carries a security warning in `_meta`; `_meta.antigravity.systemPrompt.append` works. The installer fetches 1.4.5 from the same URL pattern with the same layout. The agy CLI's built-in `agy acp` (1.5.0) is a different server and is not adopted; its turns failed with a license error on the probed account.
- **Cursor 2026.10.22:** no drift. Opt-in `subagents` and `parameterizedModelPicker` client capabilities exist in the bundle (both versions), unprobed. Its command list (~78) exceeds `SLASH_COMMANDS_CAP` (64) and is truncated.
- agy's and Cursor's completed shell updates carry output only in `rawOutput`, which the adapter does not read. Details: [acp.md](acp.md).
- The Grok billing fallback, the agy model-id migration, `rawOutput` shell output and agy's self-updater replacing the managed `bin/agy` symlink are follow-up work, not part of this pass.

### Gate (Pass 59)

- Hermetic, new: `claude.rs` `a_held_message_is_cancelled_once_it_queues` (the `false` answer, the retry on `queued`, `Cancelled`, at most one retry) and `lost_session_writes_become_one_notice`. `launcher.rs` `curated_lists_cover_every_agent` lists GPT-6.1 Terra.
- `just check`: green on the final tree (rebased on `main` with Pass 60). Two earlier runs failed `tests::plugins::agent_plugin_install_ignores_forged_completion_title` (a 10 s wait, nothing a pin reaches) and, once, three `git_sessions` worktree tests, all under a load average of 17; each passed alone or in the final run.
- `just chat-smoke`: 43/43 on claude 2.1.318 and codex 0.166.0, no reruns. An earlier run of the same suite on unchanged driver code needed reruns for eleven `initialize` / `thread/start` timeouts, each of which passed alone: that run overlapped other live probes on the same accounts, and the user's own MCP servers and hooks put handshakes at 10–20 s against the 20 s budget ([cross-agent.md › Native-driver compatibility](cross-agent.md#native-driver-compatibility)).
- `just chat-smoke-acp`: 3/3 on grok 1.0.70, agy-acp 1.4.5 and cursor-agent 2026.10.22-27dcf5f.
- `just chat-mods-smoke`: 1/1 on claude 2.1.318.
- `~/.claude/settings.json` hashed the same before and after every run.
- Pins moved: `TESTED_CLAUDE_VERSION` 2.1.318, `TESTED_CODEX_VERSION` 0.166.0, `TESTED_GROK_VERSION` 1.0.70, `TESTED_AGY_VERSION` 1.4.5 (the version the installer fetches), `TESTED_CURSOR_VERSION` 2026.10.22-27dcf5f.

## Pass 60 — 2026-11-04: Send now with several waiting messages (issue #355; live probes claude 2.1.318 / 2.1.310, codex 0.166.0)

Reported (#355): with more than one message waiting, Send now did not send them all at once. The maintainer asked that everything waiting go immediately, except messages queued for after the turn, and for a UI that fits.

**Method.** Raw stream-json and app-server clients mirroring the drivers' frames, with every frame logged. Scenario: a foreground `python3 -c 'import time; time.sleep(25)'`, then A and B sent as mid-turn messages and C for after the turn, then Send now. Claude ran five times on haiku (2.1.318 naming A, B and C in turn, plus a double press; 2.1.310 naming A). Codex 0.166.0 (gpt-5.6-luna, low effort) ran twelve times: the default instant steering, `features.instant_interrupt=false`, and the candidate fixes. `~/.claude/settings.json` was unchanged.

### Findings

- **Claude: not reproduced.** Whichever message `interrupt {send_now, message_uuid}` names, A and B run together as one turn and C runs right after it as its own turn (claude-code.md › Mid-turn messages). One defect: Send now pressed on the message the CLI is taking in (`Taken`, still drawn waiting for up to `REQUEUE_WINDOW_MS`) did nothing, because its id had left `awaiting_read`.
- **Codex: reproduced under the default instant steering.** A steer is echoed within about 1 s even while the command runs, so its bubble reads sent before any reply. Send now's `turn/interrupt` then leaves nothing unread to re-drive, and:
  - the re-drive of a still-unread B answered only B (A got no reply);
  - opening C after the interrupt answered only C (A and B got no reply);
  - opening an input-less turn and steering B in as it started also answered only B.
  - Two forms answer everything. An input-less `turn/start {input: []}`, when nothing was unread, answered A and B (three runs of three). Carrying A's input ahead of B's in the re-drive answered both (two of two).
  - With `instant_interrupt=false` the steers wait unechoed and the existing re-drive delivers both.
- **ACP: by design.** Send now moved the pressed message to the front and cancelled; `resume()` then started one queued message per turn, so the rest each waited a full turn and the pressed one jumped ahead of older ones.

### ADOPTED

- Codex (`codex.rs`): `steers_awaiting_reply` holds each user steer echoed on the turn until the model writes to the user (agent-message text; reasoning does not count). A Send now interrupt (`send_now_interrupt`; a Stop clears it) moves them to `resend_on_redrive` at the interrupted end. The re-drive carries their inputs ahead of the unread ones; with nothing unread, an input-less answer turn opens before the after-turn FIFO. Any other turn the driver opens drops them.
- ACP (`acp.rs`): Send now joins every waiting message into one prompt, in the order sent (`Queued.joined`); each resolves `sent` with it, ✕ removes one part, and teardown drops every part.
- Claude (`claude.rs`): Send now on a `Taken` message names `awaiting_read.front()`.
- UI: the waiting stack has one **Send now** under its last bubble. It names the oldest next-step message, or the oldest after-turn one when only those wait, since every agent acts on the whole stack. Each waiting bubble gets ✎ (and ↑ in an empty composer takes back every waiting message of the user's). The edit withdraws it (`cancel_queued`) and returns its words and saved pictures to the asking view's composer only on `cancelled`, so a message the agent read first stays sent and is never duplicated (`ChatStore.requestEdit` / `takeEdited`). A Codex steer cannot be withdrawn, and says so.

### Gate (Pass 60)

- Hermetic, new: codex `send_now_carries_steers_read_but_unanswered_into_the_redrive`, `send_now_with_every_steer_read_opens_an_answer_turn_first`, `answered_steers_and_stops_open_no_turn_after_the_interrupt`; acp `send_now_sends_every_waiting_message_as_one_prompt`; claude `send_now_on_a_taken_message_names_the_next_one_waiting`; store `an edit returns a withdrawn message's words to the view that asked, once`, `a cancel nobody asked to edit returns nothing`.
- Live, new: `tests/live.rs` `driver_codex_send_now_answers_every_waiting_message`. Through the real driver on codex 0.166.0 (gpt-5.6-luna), A is read, C waits for after the turn, and Send now is pressed on B: the turn it opens answers `A=42` and `B=63`, then C answers `C=99` (two runs of two). The pre-fix driver fails it with only `B=63`.
- Live suites (2026-11-04): every Codex test on 0.166.0 (16); the Claude queue and Send now tests on 2.1.318 (send now spares background agents, mid-turn queue, `next` read mid-turn, `cancel_async_message`, Stop puts back a taken message, rapid queued sends, the end-to-end driver stack); `just chat-smoke-acp` on Grok 1.0.70, agy-acp 1.4.5 and Cursor 2026.10.22. One test failed in each group (`codex_collab_subagent_can_outlive_parent_turn`, `claude_stop_puts_back_a_just_taken_message`, Grok's startup handshake while its `initialize` took 12–16 s); none of them exercises the changed code, and each passed when rerun alone.
- Live UI (isolated daemon, Vite on this branch, Claude haiku): A and B waiting for the next step and C for after the turn drew one Send now under the stack. ✎ on B put its text back in the composer, and the edited B was resent. Send now stopped the running command; A and the edited B were answered in one turn, then C. ↑ in the empty composer during a later turn took both waiting messages back into one draft, in order.

## Pass 61 — 2026-11-04: ACP follow-ups from the latest-versions drift pass (grok 1.0.70, agy-acp 1.4.5, agy 1.3.4/1.5.0, cursor-agent 2026.10.22)

The same day's drift pass probed the newest Grok Build, Antigravity and Cursor releases with raw ACP clients, logging every frame. Its `just chat-smoke-acp` run passed 3/3 on Grok 1.0.70, agy-acp 1.4.5 and Cursor 2026.10.22. The pins moved in Pass 59 (#371), which recorded these gaps as not yet handled. This pass adopts the four gaps that run found. Facts are in [acp.md](acp.md).

### Findings

- **Grok billing reads empty.** `_x.ai/billing` no longer carries `config.creditUsagePercent`, on 1.0.46 and 1.0.70 against the same account. The answer is proto3 JSON, which omits zero values, so an unused week has `currentPeriod` and no percent. `grok_billing_usage` returned no window, so the limit chip and the Agent-settings read showed nothing.
- **agy-acp 1.4.5 split the model control.** `model` now lists families and a `thinking_level` control (`thought_level`) carries the effort. A model remembered from 1.2.1's combined ids (`gemini-3.8-flash-high`) was "not offered": restoring it raised a notice and lost the effort.
- **No shell output for agy or Cursor.** Their completed shell update has no `content`. The output is in `rawOutput`: agy `combinedOutput`, Cursor `stdout`/`stderr`. Only Grok's rows showed output.
- **agy rewrites its managed install.** agy's own background updater writes the new build over the path agy was started from. On 2026-11-03 the managed `bin/agy` activation symlink became a 1.5.0 regular file, with `agy/1.3.4/` intact. Reproduced 2026-11-04 in a throwaway managed layout and HOME: one `agy -p /usage` (the daemon's own usage probe) replaced the link within seconds, and `update_status.json` read "Update successful". `AGY_CLI_DISABLE_AUTO_UPDATE=true` stops it (the log says so and the link stays); `=1` does not. Effects of a rewritten link: retention's `active_version` fails (`read_link` on a file), so agy packages are never pruned (fail-closed, no data lost). Update awareness reads the new binary's own version, so no update is offered that would restore the link. Per-version leases no longer apply to that binary.

### Adopted

- `grok_billing_usage`: a `currentPeriod` without a percent is 0%.
- `AcpMapper::split_thought_level`: a model id that is not offered, but whose `-<level>` suffix splits into an offered model and an offered thinking level, sends both `session/set_config_option`s. Restore or pick, no notice. The level goes out only after the model's answer (`deferred_effort`, for any thinking-level change made while a model change is unanswered): the first live run sent both at once, and agy answered the level first, still `high`, because its model change reset it.
- `raw_shell_output`: a completed or failed update with no `content` draws `combinedOutput`, else `stdout` then `stderr`, capped like `content`.
- `runtimes::AGY_NO_SELF_UPDATE` (`AGY_CLI_DISABLE_AUTO_UPDATE=true`): every probe (`agent_probe::base_command`; a probe reads and never updates an install, the user's own included) and every spawn of a managed agy (the shim's managed fallback, PTY agent sessions, sign-in, extension actions; `runtimes::managed_agent_env`, judged by detection's `managed` on the activation path, since a leased path is canonical). A user's own agy keeps its updater. Retention names a rewritten activation link in its log instead of an opaque I/O error.

### Not adopted (recorded for later)

- A system-context channel for fork copies instead of prepending them to the first prompt: Grok `session/new` `_meta.rules` and agy-acp 1.4.5 `_meta.antigravity.systemPrompt.append` (advertised as `agentCapabilities._meta.antigravity.systemPrompt.append`). Both answered a secret word given only there. This changes `ForkContextConsumed`'s meaning and needs its own design.
- Cursor's opt-in `clientCapabilities.subagents` (subagent lanes) and `_meta.parameterizedModelPicker` (plain model ids plus per-model options): bundle shapes only, no live turn.
- Moving Antigravity chat to `agy acp` (1.5.0 CLI): it advertises no `mcpCapabilities`, and on the probed account every turn answered "You do not have a valid license" while the standalone server worked.

### Gate (Pass 61)

- Hermetic, new: `acp.rs` `grok_billing_without_a_percent_reads_an_unused_period`, `a_combined_model_id_restores_as_model_and_thinking_level`, `shell_output_comes_from_raw_output_when_content_is_absent` (all from the logged frames); `runtimes.rs` `shim_turns_off_self_update_for_the_managed_agy_only`, `only_a_managed_agy_spawn_turns_off_self_update`; `agent_probe.rs` `probes_never_start_an_agent_self_update`; `runtime_retention.rs` `a_self_updated_activation_keeps_every_package`.

## Pass 62 — 2026-11-26: Antigravity chats first-class (agy 1.5.12 `agy acp`, agy-acp 1.4.5)

Raw ACP probes logged every frame from `agy acp` (CLI 1.5.12) and the standalone agy-acp-server 1.4.5 on one free-tier account: tools, questions, plan mode, a subagent, an MCP stand-in, and two mid-turn prompts. Facts are in [acp.md](acp.md).

### Findings

- **Questions.** `agy acp` asks with `elicitation/create` (a `q<N>` / `q<N>_other` form) only when the client advertises `clientCapabilities.elicitation.form`; otherwise the question is printed as chat text and the turn ends. The standalone 1.4.5 asks with a permission request (`toolCallId: "interaction_<hex>"`, no `kind`, the answers as `allow_once` options), which chat drew as an approval card.
- **Approvals without context.** `agy acp`'s edit diff rides only the permission request's `toolCall.content`; its row had none.
- **Rows.** Both servers title rows in their own words ("File notes.txt" for a read and an edit, "File ../../../…" outside the workspace, "Run invoke_subagent", "Running view_file", "Run edit_file?"); `agy acp` adds a non-spec `name` and `rawInput.toolSummary`. Its shell output opens with a "Created At / Completed At / Command exited with code N / Command output:" preamble and keeps `\r\n`; `rawOutput.exit_code` holds the code.
- **Mid-turn prompts.** A second `session/prompt` during a running shell command made the first answer `end_turn` at once and the turn continued under the second, which answered last with the new text. During an open permission it was refused at once (`-32603 … waiting for a permission or question answer`).
- **MCP.** The stdin `mcpServers` http entry works without `--process-per-session`, despite the help text. Calls are `name: "mcp_<server>_<tool>"`, title `Run <name>`, no `_meta` (unlike agy-acp's `_meta.mcp`), with an injected `toolSummary` argument.
- **1.5.12 ends a turn under a running subagent** (`invoke_subagent` completes, `end_turn`); upstream fixed it in 1.5.15.
- `session/resume` (advertised), allow/deny, Stop during an approval, queue cancel and `set_config_option` read-back (model, and `thought_level` through a combined model id) held in the live run.

### Adopted

- `acp::ANTIGRAVITY_CLI` (`TESTED_AGY_CLI_VERSION` = 1.5.12; `elicitation` and `steers` on). The launcher runs `<agy> acp` when `agents.agy.chatPath` names an agy binary or, with none, when the terminal agy's cached version is ≥ 1.5.15 (`AGY_CLI_CHAT_MIN`: the subagent turn-end fix per agy's changelog, not verified here; 1.5.12 was verified through an explicit chatPath, and a pre-release version counts as too old); the standalone server otherwise, as before. `is_agy_standalone_server` tells them apart by file name, so a wrapper around the `.par` must keep its name; the journaled version is the terminal agy's under `agy acp`, which logs the expected drift line against 1.5.12 until the pin moves.
- Questions → `QuestionRequest` / `Answer` / `QuestionResolved` for both servers (`form_questions`, `choice_question`); free text rides `q<N>_other`, or, on 1.4.5, cancels and follows as the next prompt with no bubble. Other forms → `ElicitationRequest` via the shared normalizer, else `decline`. Open questions are cancelled on interrupt and at turn end, resolved at exit. Antigravity chats list `answer`.
- Hidden rows: `ask_question`, 1.4.5's `interaction_*` call, and chimaera's `update_plan` in both servers' MCP shapes (the daemon now offers that tool to Antigravity chats).
- A permission request's content the row lacks goes to the row first (`ToolCallUpdate` at the row's own status), for Antigravity only (both servers).
- Antigravity rows: `Read:` / `Edit:` / `Write: <file>`, `Agent: <Role>` (kind `agent`), execute rows' `ToolCall.command`, `ToolRenderData {name, input}` on every row; the shell preamble cut, `\r\n` → `\n`; a non-zero `exit_code` is `failed`, matching codex's rows.
- `agy acp` pre-approval reads `mcp_<consented server>_<tool>` with the exact title.
- Steering on `agy acp` (`can_steer`, `Pending::Steer`): a Send mid-turn goes at once when nothing is open; a refusal or cancel waits for the turn's end, joined with what queued behind it (`SendIfRunning`: `dropped`). A typed 1.4.5 answer goes with a Stopped turn.

### Not adopted (recorded for later)

- Advertising `elicitation.form` to the standalone server, Grok or Cursor: their reaction is unprobed.
- Send now through a steer instead of cancel-and-join on `agy acp`.

### Gate (Pass 62)

- Hermetic, new in `acp.rs`: `agy_form_questions_become_a_question_card_and_answer_by_const`, `open_agy_questions_are_cancelled_by_interrupt_turn_end_and_exit`, `other_agy_forms_use_the_form_card_or_are_declined`, `standalone_interaction_is_a_question_and_free_text_follows_as_a_prompt`, `antigravity_rows_name_their_file_role_or_tool`, `agy_question_and_plan_calls_draw_no_row`, `agy_acp_mcp_calls_are_pre_approved_in_their_own_shape`, `agy_shell_output_loses_its_preamble_and_a_nonzero_exit_fails`, `a_permission_carrying_the_change_puts_it_on_the_row_first`, `agy_acp_steers_a_running_turn_and_falls_back_to_the_queue`, `antigravity_servers_are_told_apart_by_name_and_version`; server: the `build_acp_chat_command` argv cases.
- Live: `CHIMAERA_TEST_AGY_ACP=~/.chimaera/agents/bin/agy cargo test -p chimaera-agent --test acp_live antigravity -- --ignored` passed on agy 1.5.12 (`agy acp`), with the new question and steer turns. The standalone 1.4.5 paths are covered from its captured frames only.

## Pass 63 (2026-11-26 — live probes claude 2.1.332, codex 0.172.0): drift pass for the two native drivers. Both pins moved; four Claude mappings ADOPTED, one Codex list updated.

Claude Code 2.1.318 → 2.1.332 (npm `latest`; `stable` is 2.1.326; 2.1.320 and 2.1.324 have no changelog section and 2.1.322 is one line) and Codex 0.166.0 → 0.172.0 (npm and GitHub latest). The maintainer also asked that anything new in either range be supported, so the changelogs were read whole for features a host should handle, not only for breakage.

**Method.** Both versions were installed into throwaway npm prefixes (`npm install --prefix <scratch> @anthropic-ai/claude-code@2.1.332` / `@openai/codex@0.172.0`), first on `PATH` for the suite; the maintainer's own installs (claude 2.1.331, codex 0.164.0) were never touched. Every `CLAUDE*`, `ANTHROPIC_*`, `OPENAI_*` and `CODEX_*` variable was scrubbed from the environment. `~/.claude/settings.json` hashed the same before and after. Probes:

- Claude 2.1.332, raw stream-json client with the driver's flags and frames, every frame logged. No turn: `initialize`, `apply_flag_settings` with a valid and two invalid values, `get_settings`. Eight billed haiku turns in five runs: a 7 s `PreToolUse` and a 5 s `Stop` command hook with `CLAUDE_CODE_HOOK_HEARTBEAT_INTERVAL_MS=2000` and `--plugin-dir` naming a missing folder; a foreground 10 s command with a plain and an `isSynthetic: true` message sent mid-turn (`priority: "next"`), then an `isSynthetic` turn opener, once with telemetry on and once with `DISABLE_TELEMETRY=1`, with the native transcript read afterwards; `CronCreate` / `CronList` / `CronDelete`; two plain turns around the `commands_changed` push. The binaries' literal sets (`*_vN` tokens, subtypes) of 2.1.319 (the oldest on disk) and 2.1.332 were diffed, and the schema text for `tool_progress`, `hook_progress`, `plugin_errors`, `commands_changed` and the stdin `user` frame read out of the 2.1.332 binary.
- Codex 0.172.0: `generate-ts` (stable and `--experimental`) diffed against 0.164.0, the oldest-to-newest span on disk (Pass 59 found 0.164.0 → 0.166.0 additive). No turn, on the real account: `initialize`, `model/list`, `thread/start` with no model, `thread/settings/update` with an unlisted model. Not billed: the real app-server on an isolated `CODEX_HOME` against a scripted local Responses provider that answers each new error code. The release notes rust-v0.167.0 … rust-v0.172.0 and about 150 of the PRs they cite.

### Findings: Claude Code 2.1.332

- **No drift in anything the driver maps.** `just chat-smoke` passed on the unchanged driver. The `initialize` response adds four keys and its catalog has 86 entries; `system/init.capabilities` grows 14 → 23 and the four tokens the driver keys on are present. See [claude-code.md › Handshake](claude-code.md#handshake-and-initialize).
- **The slash catalog was cut (ADOPTED).** The driver and the UI each kept 64 commands. The CLI lists the user's and the plugins' skills first and its own commands last, so with 86 entries (2.1.332; 82 at 2.1.318) the composer never offered `/insights`, `/recap`, `/goal` and the rest of the tail (`/usage` was the 64th and last one kept on the probed account). The bound is now 256 rows and 96 KiB of serialized rows, shared by all three drivers (`cap_slash_catalog`). The ACP adapter read its list through the 64-row picker bound (`MAX_CHOICES`), which cut Cursor's ~78 commands (Pass 59); it now reads the list itself under the shared bound.
- **Skills, checked on the maintainer's question ("all should in theory be loaded").** Both CLIs do list user, project and plugin skills at start; Chimaera's bound was what lost them. Claude in this repository lists 96 commands, the user's and the project's skills first, so the cut took the later built-in commands and every skill synced from claude.ai. Codex lists 67 skills in a started thread (41 before one), so the cut took the last three there too. Neither CLI announces a skill file added mid-session (Claude: no `commands_changed` in 25 s, though `reload_skills` returns it; Codex: no `skills/changed` in 20 s, though the next `skills/list` returns it). A refresh while a chat is open is not built: it needs a decision on when to ask (see Unverified).
- **`system/commands_changed` was dropped (ADOPTED).** The CLI pushes the whole list again after a mid-session change. Live it came 1.4 s after spawn, when the account's MCP servers had connected, adding an MCP prompt. This is also the only way 2.1.332's MCP-server skills (`server:skill`, read with `skills/list` after a server connects) can reach a host. The driver now replaces its catalog and journals `Catalog`.
- **`system/init.plugin_errors` (2.1.323, ADOPTED).** `[{plugin: "inline[0]", type: "path-not-found", message: "Path not found: …", path}]` for a missing `--plugin-dir`; 2.1.323 lists managed-settings plugins there too. It was ignored; it is now one Notice. `init` repeats at every turn start, so this Notice and the existing `mcp_server_errors` one are said once and again only on change (the MCP one used to repeat every turn).
- **Recurring jobs last 30 days (2.1.330, ADOPTED).** `CronCreate`'s result adds `maxAgeMs: 2592000000`; the tracker assumed 7 days and the Ahead card printed an end date 23 days early. `ScheduledJob.expires_at_ms` (additive) carries the job's own end; 7 days stays the fallback for an older CLI.
- **Hook heartbeat (2.1.323): no change.** `{type: "tool_progress", tool_use_id: "hook-PreToolUse-<tool id>-heartbeat-0", tool_name: "PreToolUse", parent_tool_use_id: "<tool id>", elapsed_time_seconds: 2, heartbeat: true}`; for Stop the id is one no row has. It reaches no arm and draws nothing, and the UI never sees it, so nothing logs or lands in `unhandledEventTypes`. Pinned by a hermetic test from the captured frames.
- **`isSynthetic` on relayed mid-turn text (2.1.332): documented non-adoption.** The CLI does not add the mark; the host is asked to. A marked stdin frame keeps its `command_lifecycle` frames but is left out of `result.user_message_uuids`, and the model treats it as untrusted: mid-turn, "I'm ignoring the instruction … It came inside a tool result, not from you"; as a turn opener it is stored as `[MESSAGE FROM NON-USER SOURCE - NOT USER INPUT]` (`turnOrigin: "host_synthetic"`) and declined. Telemetry on or off made no difference. Chimaera's own user sends must stay unmarked, and so does Send now. The Mastermind's direction and the wakes the daemon sends for other agents' messages go out as ordinary sends today; marking them would be the honest label and would also make workers refuse the Mastermind. That is a product decision; the maintainer chose to keep them unmarked (2026-11-26). The driver's inbound `isSynthetic` filter is unaffected (nothing echoes a stdin frame).
- **Monitor as `monitor` in Stop / SubagentStop `background_tasks` (2.1.329): no change.** Hook input only, and no hook's `background_tasks` is read. The wire's `background_tasks_changed` lanes passed their live cases unchanged.
- **Question open at close (2.1.328): no change, not probed.** Chimaera's dismiss is the directive deny, which ends the turn on every provider, and teardown drains pending asks.
- **Permission flows (2.1.325 / 2.1.326): no change.** The permission, plan-approval and feedback-denial live cases passed. An invalid `apply_flag_settings` value answered `success` and changed nothing; the refusal the changelog describes did not reproduce.
- **`claude-fable-5-2` (2.1.321): no change.** The catalog lists `claude-fable-5-2[1m]` as "Fable"; the daemon's fallback list uses the `fable` alias. The "Fable 5" wording in the overage dialog and limit label still fits.
- New, not adopted: `update_queued_message_v1` (edit a waiting message in place; behind a server flag that is off here, so the ✎ flow keeps withdrawing and resending), the `late_allow_not_run`, `shell_cwd`, `ui_notify` and `voice_call_talk` subtypes, Code Mode, `permissions.denyInsteadOfPrompting`.

### Changelog review: Claude Code 2.1.319–2.1.332

Entries that matter to a host driving the CLI structurally. Rows without "live" are from the changelog and the repo, not a probe.

| Version | Change | Chimaera today | Recommendation |
|---|---|---|---|
| 2.1.332 | Mid-turn SDK messages count as the user's; "mark relayed text `isSynthetic: true`" | Agent and Mastermind sends go unmarked | **Not adopted** (live, above); the maintainer's decision |
| 2.1.332 | Skills from MCP servers as `server:skill` | Catalog was fixed at `initialize` and cut at 64 | **Adopted**: `commands_changed`, larger bound |
| 2.1.332 | A foreground fork's Agent call no longer reads finished at fork start (headless) | Rows from the Agent tool frames | Ignore (benefits) |
| 2.1.332 | "Always deliver" for held messages from other sessions | `peer_message_hold` tolerated, unmapped | Adopt later: capture how a `-p` host is asked |
| 2.1.332 | Usage limit no longer reported reached after it reset | `rate_limit_event` mapped | Ignore (benefits) |
| 2.1.331 / 2.1.330 | Shorter sign-in links; `CLAUDE_CODE_FULL_SIGN_IN_LINK=1` | The sign-in card keeps only links on known hosts | Adopt later: check the short link's host against the card's list |
| 2.1.330 | Recurring tasks and `/loop` run 30 days | Assumed 7 | **Adopted** (live `maxAgeMs`) |
| 2.1.330 | `easel` mod draws charts | `ui_placed` rows are not drawn | Adopt later (Mods parity) |
| 2.1.329 | Monitor is `monitor` in Stop hook `background_tasks`; one background count in `/tasks` | Hook list not read; the tray counts the wire set | Ignore |
| 2.1.329 | Durable scheduled tasks need rescheduling in a new session | Every job treated as session-only | Ignore |
| 2.1.328 | `CLAUDE_CODE_PRINT_BG_WAIT_CEILING_MS`; one 10-minute wait with `CLAUDE_CODE_FORK_SUBAGENT=0` | `FORK_SUBAGENT` never set | Ignore |
| 2.1.328 | `CLAUDE_CODE_DISABLE_DEFERRED_TOOL_RESUME` | Chimaera's hooks never defer | Ignore |
| 2.1.328 | The turn ends when a session closes with a question open (third-party or telemetry off) | Dismiss is the directive deny | Ignore; not probed |
| 2.1.328 | Send now no longer tells Claude a stopped web search found nothing | `interrupt {send_now}` | Ignore (benefits) |
| 2.1.327 | A resent message with the same uuid no longer loses stored messages (headless) | uuids are minted per send | Ignore (benefits) |
| 2.1.326 | A command an approver rewrites stays sandboxed | The allow echoes `updatedInput` verbatim | Ignore |
| 2.1.325 | An invalid `applyFlagSettings` value is refused instead of wiping earlier ones | Three `apply_flag_settings` call sites | Ignore: not reproduced live; a refusal already shows |
| 2.1.325 | Sandboxed Bash follows the normal permission flow; "Always allow" offered only when it would apply | Generic `can_use_tool` card, keyed on `permission_suggestions` | Ignore (more cards for sandbox users) |
| 2.1.323 | 30-second hook progress heartbeat | `tool_progress` unhandled | Ignore (live: silent); could later feed a "running hook" status |
| 2.1.323 | `init.plugin_errors` lists managed-settings plugin load errors | Not read | **Adopted** |
| 2.1.323 | Code Mode (opt-in: Claude writes scripts that call its tools) | One row per `tool_use` | Adopt later: capture a Code Mode turn first |
| 2.1.323 | `PreCompact` / `PostCompact` hooks carry the subagent's identity | The daemon skips context for subagent hooks | Ignore (benefits) |
| 2.1.321 | `claude-fable-5-2`; saved Fable 5.1 picks move to `fable` | `fable` alias in the fallback list | Ignore; a remembered `claude-fable-5-1[1m]` stays as the user picked it |
| 2.1.321 | `-p` background commands are stopped after 10 minutes, not 30 | claude-code.md cites 30 from source | Adopt later: time one `run_in_background` command to its stop |
| 2.1.319 | A self-paced `/loop` ends when a turn finishes without rescheduling | The tracker tolerates an unnamed keepalive fire | Ignore; doc line updated |
| 2.1.319 | `permissions.denyInsteadOfPrompting` | Not set | Adopt later: unattended chats that should not wait on a card |
| 2.1.319 | PostToolUse hooks still run on calls that finish after a new message interrupts | Agent messages ride PostToolUse context | Adopt later: confirm context injected after a Send now is read |
| binary | `update_queued_message_v1` | ✎ withdraws and resends | Adopt later, when the flag is on |

### Findings: Codex 0.172.0

- **No drift in anything the driver maps.** `just chat-smoke` passed on the unchanged driver. Against 0.164.0, `ServerNotification` adds two methods, `ServerRequest` loses one and gains none, `ClientNotification` is unchanged, every method the driver sends is present, and `ThreadItem` has no new item type.
- **`currentTime/read` removed (0.171.0): no change.** Nothing replaces it; the driver's answer stays for older binaries.
- **New error variants: no mapper change.** `inferenceHookDenied`, `bioPolicy` and the three `*SpendLimitExceeded` values each arrive as `error {willRetry: false}` with a message that already names the scope ("Your API project has reached its spend limit."), then a failed turn. The driver does not classify by `codexErrorInfo`; it shows the message once and ends the turn, which is what these need. Pinned by a hermetic test from the captured frames. See [codex.md › Turn lifecycle](codex.md#turn-lifecycle).
- **GPT-6.2 Sol is the catalog default (0.171.0): fallback list updated.** Live `model/list` leads with `gpt-6.2-sol` (`isDefault`) and `gpt-6.2-astra`, both `multiAgentVersion: "v2"`; `gpt-5.6-luna` is the one `v1` model left, so both collab runtimes are still exercised by the live suite. The account's own `thread/start` default was still `gpt-6.1-sol`. `launcher.rs` lists the 6.2 models first for a host with no handshake yet.
- **`features.multi_agent` deprecated (0.168.0): no change.** The `configWarning` is raised only for a `config.toml` that sets the key; chimaera passes only `features.instant_interrupt`.
- **Thread cwd / workspace roots (0.172.0): no change.** Same JSON; the driver reads `thread.id`, `model` and `reasoningEffort` from `thread/start`.
- **Approval and interrupt fixes (0.167.0–0.172.0): no change.** The reviewer the driver sends with every mode survives a model switch (#59893); late turn ends no longer cancel a newer turn's approvals (#61801). The steer, Send now and interrupt live cases passed, so the Pass 54, 56 and 60 workarounds stay.
- New, not adopted: `humanCommand` approvals behind the `requiredHumanApproval` capability, `agentMessage.moderation`, `thread/prepareApprovedPlan`, `modelProvider/*`, `_meta.tool_name` / `tool_annotations` on MCP approval elicitations.

### Release notes: Codex 0.167.0–0.172.0

| Version | PR | Change | Chimaera today | Recommendation |
|---|---|---|---|---|
| 0.172 | #62329 | Spend-limit errors by scope, non-retryable; usage-limit handling also for goals and compaction | Message shown, turn aborted | Ignore (live: readable as it comes) |
| 0.172 | #62375–#62377 | Thread `cwd` and workspace roots as server-native strings, same JSON | Not read | Ignore |
| 0.172 | #62360 | Per-tool `approvals_reviewer` for app tools | Thread-level reviewer per mode | Ignore |
| 0.172 | #62366 | Optional stdio MCP servers start at first call | Handshakes near the 20 s budget came from these | Ignore (benefits) |
| 0.171 | #61382 | `currentTime/read` removed | Answered for older binaries | Ignore |
| 0.171 | #62106 | `gpt-6.2-sol` (default) and `gpt-6.2-astra` | Fallback list led with 6.1 Sol | **Adopted** (`launcher.rs`) |
| 0.171 | #62176 | `bioPolicy` (was `other`) | Message shown | Ignore |
| 0.171 | #62066 | `turn/interrupt` answers when its turn ends; two new errors at listener shutdown | An interrupt error other than "no active turn" is shown | Adopt later: treat the two shutdown messages as benign, once seen live |
| 0.171 | #61801, #61841 | Late turn ends no longer cancel newer approvals; late command items close `declined` | Watchdog and turn adoption (Pass 56) | Ignore (benefits); keep the workarounds |
| 0.171 | #61186 | `plan` item ids are unique after completion | `item/plan/delta` keys on `itemId` | Ignore (benefits) |
| 0.170 | #60904 | `agentMessage.moderation` with `display.mode: show / hide / block` | Text rendered as it comes | Adopt later: honor `hide` / `block`, once a live frame shows one |
| 0.169 | #60511 | `inferenceHookDenied`, terminal | Message shown | Ignore |
| 0.169 | #60655 | `thread/settings/update` waits for acceptance; `environments` on settings | The error branch and the read-back | Ignore (live: an unlisted model is still accepted) |
| 0.169 | #59893, #59272 | Reviewer recomputed on a model switch; requested and effective reviewer kept apart | Explicit reviewer with every mode | Ignore |
| 0.169 | #60487 | `untrusted_as_tool_output` on by default | Agent messages steer as user input | Adopt later: named `additionalContext` for other agents' messages (Pass 59's row, now unblocked) |
| 0.169 | #59768 | `plugin_discovery_prefetch` removed; no startup plugin prefetch | Pass 59 row "adopt later, version-gated" | Ignore: moot |
| 0.169 | #60763 | `thread/prepareApprovedPlan` (experimental) | Plan mode has no clear-and-implement | Adopt later |
| 0.168 | #59479 | `features.multi_agent` deprecated for `[agents].enabled` | Never passed | Ignore |
| 0.168 | #58877, #58998 | A steer accepted during the final flush resumes sampling in the same turn | Pass 54's owed answer turn, Pass 60's re-drive | Ignore (benefits); keep the workarounds |
| 0.168 | #58845, #58876 | `modelProvider/list`, `modelProvider/config/write` | One provider | Adopt later (custom gateways) |
| 0.167 | #58045 | `humanCommand` approvals, only for a client declaring `requiredHumanApproval` | Not declared: such a command is rejected | Adopt later (managed `prompt-user` rules) |
| 0.167 | #58161 | MCP approval elicitation `_meta` carries `tool_name` and `tool_annotations` | Tool name parsed from the message text | Adopt later: capture one frame, then cross-check the parsed name |
| 0.167 | #58350, #58351 | Network approval prompts resolved through `serverRequest/resolved` | That frame closes cards | Ignore (benefits) |

### ADOPTED

- `model.rs`: `SLASH_COMMANDS_CAP` 64 → 256 with `SLASH_CATALOG_BUDGET` (96 KiB serialized) and `cap_slash_catalog`, used by `claude.rs`, `codex.rs` and `acp.rs` (whose `available_commands_update` no longer goes through the 64-row `rows()`); `ScheduledJob.expires_at_ms` (additive on the wire).
- `claude.rs`: `system/commands_changed` → the catalog is replaced and `Catalog` journaled when it differs (a frame without the list changes nothing; a name with a control character is dropped); `system/init.plugin_errors` → one Notice; both init error Notices said once per text, and again if the trouble goes and comes back.
- `autonomy.rs`: a job's end comes from `CronCreate`'s `maxAgeMs`, kept across `CronList`; 7 days when absent.
- `launcher.rs`: GPT-6.2 Sol and GPT-6.2 Astra lead the Codex fallback list.
- UI: the slash catalog keeps 256 rows (models and modes stay at 64); the Ahead card's "ends" date uses the job's own end (`jobEndsAtMs`).

### Unverified

- Not done, from the independent review: a recurring job first seen in a `CronList`, or carried from a ledger an older daemon wrote, has no recorded lifetime and is assumed to end after 7 days even on a CLI that gives it 30; the Claude `models` list is not bounded at construction, and a saturated catalog now makes each turn's `Init` up to 96 KiB (31 KiB before), though a real 96-command list is about 25 KiB.
- Not built: picking up a skill added while a chat is open. The data is there (Claude `reload_skills`, Codex `skills/list`), but neither CLI pushes it, `reload_skills` returns skills without the commands, and whether a reload costs Claude its prompt cache was not measured.
- The ACP catalog change against live Grok and Cursor (only Antigravity was run).
- That the CLI runs an MCP prompt or an MCP-server skill sent as `/<catalog name>`: no server that serves skills was available, and the one prompt in the list was sent before the push that named it.
- The question-open ending, the 10-minute background ceiling, a held peer message's "Always deliver", Code Mode frames, `humanCommand`, and `agentMessage.moderation`: none could be provoked cheaply; each is a row above.
- The Claude diff base was 2.1.319 for binary literals (2.1.318 is no longer on disk) and the Codex schema base 0.164.0; frame key sets were compared with the Pass 59 record, not a fresh old-version capture.

### Gate (Pass 63)

- Review: `/code-review xhigh --fix` on the branch reported eight findings; six were fixed (the `commands_changed` guard, control characters in names, the once-only Notices' reset, three wording corrections) and two left as recorded under Unverified and in the PR. An independent Opus 5.5 review of the diff then found that the ACP adapter never got the new bound (its row reader stops at 64). The maintainer asked for the real fix: the adapter reads the list directly now. Its other notes are recorded under Unverified.
- Hermetic, new: `claude.rs` `commands_changed_replaces_the_catalog`, `init_error_lists_are_not_repeated_every_turn`, `hook_heartbeats_are_silent`; `model.rs` `a_catalog_is_cut_by_count_and_by_serialized_size`; `autonomy.rs` `a_job_ends_when_its_create_result_says` (and the 30-day arm of the expiry test); `codex.rs` `spend_limit_and_policy_errors_end_the_turn_with_their_own_words`; UI `keeps a slash catalog longer than the models and modes bound`, `ends a recurring job when the agent says, else a week after it was made`. `launcher.rs` `curated_lists_cover_every_agent` lists the 6.2 models.
- `just chat-smoke`: 44/44 on claude 2.1.332 and codex 0.172.0 with the driver as it was at the old pins, no reruns (855 s). Run again after the mapper changes: 44/44, no reruns (866 s). The 28 Claude cases ran a third time after the review fixes to the Claude mapper (`--skip codex`; the Codex driver did not change after its second run): 28/28, no reruns.
- `just chat-mods-smoke`: 1/1 on claude 2.1.332.
- `just chat-smoke-acp`, for the ACP catalog change: `antigravity_stream_replay_and_resume` passed on agy-acp 1.4.5 (51 s). The Grok and Cursor cases were not run (the maintainer approved a run on the agent he subscribes to); hermetic `acp.rs` coverage is the 78- and 5000-command arm of the bounded-events test.
- `just check`: one full run green on the tree before the review fixes (fmt, clippy and every test in both workspaces; its last step, which refuses an uncommitted wire fixture, flagged `chat-events.json` for the new `expires_at_ms` until the fixture was committed with the client change). On the final tree fmt, clippy, the agent crate's tests, the plugins workspace's tests and the fixture guard are green, but three further runs of `cargo test --workspace` each failed one different `chimaera-server` test on a wait (`tests::plugins::agent_plugin_install_ignores_forged_completion_title`, `tests::comms::a_working_chat_hears_it_at_its_next_step_and_its_transcript_shows_it`, `tests::plugin_jobs::a_tool_downloads_checks_unpacks_sets_up_and_runs`) while other sessions' builds held the load average at 14–19; the three passed together alone, five times. None reaches the changed code. `npm --prefix web-ui run check` (0 errors) and `run test` (3212 passed).
- Live UI (isolated daemon on this branch, the real claude 2.1.332, no turn sent): a fresh Claude chat's composer offered `/goal` and `/xlsx` (the 86th and last catalog entry), and `/claude` listed the account's MCP prompt (`claude.ai <Connector>:<prompt> (MCP)`), which only the `commands_changed` push carries.
- Pins moved: `TESTED_CLAUDE_VERSION` 2.1.332, `TESTED_CODEX_VERSION` 0.172.0.

## Pass 64 — 2026-11-26: `agy acp` on agy 1.5.18, the automatic switch end to end

The newest agy the managed installer offered was 1.5.18. It was installed through the daemon's own route (`POST /api/v1/agents/agy/install`) into an isolated daemon's managed root (fresh `CHIMAERA_HOME`, no `agents.agy.path` or `chatPath`), sha512-checked by the curated script, and detected as a managed install. It picked up the existing Antigravity sign-in (free tier). Turns ran on Gemini 3.8 Flash, thinking low. Facts are in [acp.md](acp.md).

### Findings

- **Raw protocol unchanged.** `initialize` and `session/new` are identical to 1.5.12 apart from the version string. A raw turn (shell, edit, a two-question `ask_question`) produced the same frames as 1.5.12: `name` + `rawInput` (+ `args`), the "Created At / Completed At / Command exited with code N / Command output:" preamble with `\r\n`, options `allow` / `deny`, the snippet diff only on the permission request's `toolCall.content` (the completed update carries the whole-file diff), and the `q<N>` / `q<N>_other` form with a multi-select array (answers read back). `thought_level` lists only the current model's levels (Flash: no xhigh).
- **The subagent defect is gone.** Asked to delegate `sleep 10; echo sub-done` and wait, 1.5.18 answered `end_turn` 7 s after the child's command finished, with the child's result; 1.5.12 had answered `end_turn` right after `invoke_subagent` completed. The child's tool calls stream on the parent session as `<child conversation uuid>:call_<n>`, and their permission requests come there too. `invoke_subagent` still completes at dispatch, and its `rawInput` adds `Model` (and `Workspace`) `"inherit"`.
- **Product path.** With no chatPath, a new Antigravity chat ran `<managed>/agy/1.5.18/bin/agy acp` (child of the daemon) with `AGY_CLI_DISABLE_AUTO_UPDATE=true` in its environment; the daemon logged the expected drift line (detected 1.5.18, tested 1.5.12); the version directory and the binary's sha256 were unchanged after every chat. Over `/ws/chat`: chimaera's `update_plan` → `Plan` events advanced step by step with no row and no approval; `Read: notes.txt`; `ls -la` behind an approval, output without the preamble; `Edit: notes.txt` with its diff on the row before the `PermissionRequest`, then the whole-file diff; a question card answered with typed text ("Chartreuse green" → `q1_other`, restated by the agent); a mid-turn Send during a running command went into the running turn (bubble `sent` at once, one `turn_completed`, the reply followed the steer); a Send while the child's approval was open waited and went after the turn; `SendAfterTurn` ran as the next turn; Send now stopped a running command (`turn_aborted`, row `failed`) and sent the waiting message as a new turn. All 15 agy commands reached the composer catalog after main's Pass 63 change.

### Adopted

- `TESTED_AGY_CLI_VERSION` = 1.5.18. `AGY_CLI_CHAT_MIN` stays 1.5.15: the subagent fix the gate relies on is now verified on 1.5.18 (1.5.15–1.5.17 were not run). No adapter change.

### Not adopted (recorded for later)

- Nesting a subagent's rows under its `Agent:` row and keeping that row running until the child reports: the frames give only the child conversation id prefix, no link to the parent call.

### Gate (Pass 64)

- Live: `CHIMAERA_TEST_AGY_ACP=<managed>/agy/1.5.18/bin/agy cargo test -p chimaera-agent --test acp_live antigravity -- --ignored` passed on this branch before and after merging main (Pass 63).

## Pass 65 — 2026-11-28: `agy acp` parity with the native drivers (agy 1.5.18)

A raw ACP client (initialize with `elicitation.form` → `authenticate oauth-personal` → `session/new` → prompts, permissions allowed once) against the managed agy 1.5.18's `agy acp`, in throwaway workspaces, plus one print-mode run of the CLI. Probed: what a turn's response carries, `session_info_update`, a delegated subagent, `/compact`, `/goal`, `/schedule`, `session/list`, and whether the CLI resumes an ACP conversation. Facts are in [acp.md](acp.md).

### Findings

- **Turn tokens.** Every `session/prompt` response carries `usage {inputTokens, outputTokens, cachedReadTokens, cachedWriteTokens, thoughtTokens, totalTokens}` for that turn alone. `inputTokens` leaves out the cached reads; `outputTokens` includes the thought tokens (total = input + cached read + cached write + output: 9807 + 23 = 9830; 15600 + 15632 + 420 = 31652).
- **Title.** `session_info_update {title}` arrives once, during the first turn ("Request To Reply Pong"), the same title `session/list` reports.
- **Subagent.** Unchanged from Pass 64: `invoke_subagent` completes at dispatch with no `rawOutput`, `content` or child id; the child's calls arrive as `<child conversation uuid>:call_<n>` with nothing naming the parent call.
- **`/compact`** as a prompt is a normal turn: no frames but the agent's summary text and the usage, then `end_turn`; the next turn's input is smaller.
- **`/goal <objective>`** runs ordinary tool calls and ends the reply with the literal text `<!-- GOAL_COMPLETE -->`; no structured frame reports the goal or its state.
- **`/schedule in 1 minute, …`** is a `schedule` tool call `{DurationSeconds: 60, Prompt}` that stays `in_progress` for the whole delay inside the running turn, then completes; the agent then answers and the turn ends. Nothing fires outside a turn.
- **Shared conversation store.** `agy -p "…" --conversation <ACP session id>` answered from that ACP conversation's history and reported the same `conversation_id`: the CLI (`--conversation` / `-r` / `--resume`, present from 1.2.16) and `agy acp` keep one store. A conversation the TUI started resumes in `agy acp` by `session/resume`, with no history replay.
- **The TUI's statusLine names its conversation.** With `--settings` naming a statusLine command, the command's JSON input carries `conversation_id` (empty before the first prompt), a Claude-shaped `model` and `context_window`, and a `transcript_path` that is one shared log for every conversation. A custom statusLine hides agy's default line unless it sets `stack_with_default: true`.

### Adopted

- `TurnCompleted.usage` from the prompt response's `usage` (`acp::turn_usage`, read for any ACP agent that sends it; input = input + cached read + cached write), and session history sums it per turn as it does for Claude chats; an ACP agent that reports none stays `null`.
- `session_info_update {title}` → `SessionTitle` for every ACP agent.
- The usage meter's Compact is offered whenever the agent's own command list has `compact`; it sends `/compact` as typed text, as for Claude.
- Agent communication steers a message into a busy chat whose driver lists `send_if_running` (`ChatInfo::steers_running`), not only Codex: a busy `agy acp` chat reads another agent's message at its next step instead of after the turn.
- The standalone agy-acp server (`acp::ANTIGRAVITY`) is deprecated: it keeps working, and new Antigravity features target `agy acp`.
- Terminal resume and the chat↔terminal switch for Antigravity, on one record and one conversation id, when the chat runs `agy acp` (a chat on the standalone server keeps its own store and is refused). An agy terminal resumes with `--conversation <id>`; a fresh one learns its id from a per-session `--settings` statusLine (the Claude heartbeat's wrapper, with `stack_with_default` when the user has no statusLine of their own). A daemon restart resumes an agy terminal whose statusLine reported its conversation (a Codex terminal still retires: it never confirms its thread). `--settings` exists from agy 1.5.0 (absent in 1.3.4), so the session settings go only to an agy at `AGY_CLI_CHAT_MIN` or newer, and the statusLine wrapper posts at once when the conversation id changes, whatever its 2 s throttle says.

### Not adopted (recorded for later)

- Showing turns taken in an agy terminal in the chat after a switch back: `session/resume` replays nothing, and `session/load`'s replay is discarded at the handshake. The agent remembers them.
- A goal or schedule card for `agy acp`: neither has a frame of its own (a text marker; a blocking tool call).
- Nesting a subagent's rows: still no link from the child's calls to its `invoke_subagent` call.

### Gate (Pass 65)

- Live: `CHIMAERA_TEST_AGY_ACP=<managed>/agy/…/bin/agy` (1.5.18) `cargo test -p chimaera-agent --test acp_live antigravity -- --ignored` passed (with its question and steered turns), and so did the Grok 1.0.70 and Cursor 2026.10.22 cases, since the title and usage reads apply to every ACP agent.

## Pass 66 — 2026-11-29: chimaera's `open_items` tool draws no row (no CLI probed)

No new CLI behavior was probed: every shape below is one an earlier pass captured live, applied to a new daemon tool.

### Adopted

- The daemon's new `open_items` MCP tool (`chimaera-server` `mcp.rs`) journals `AgentEvent::OpenItems` itself, so its call draws no transcript row, as `update_plan` does: Claude by name (`mcp__chimaera__open_items`, `claude.rs` `CHIMAERA_OPEN_ITEMS_TOOL`); Codex by the `mcpToolCall` item's `server: "chimaera"` + `tool: "open_items"` (`codex.rs`, both `item/started` and `item/completed`); Antigravity in both MCP-call shapes (Pass 45, Pass 62); Grok by its `use_tool` frame's `rawInput.tool_name: "chimaera__open_items"` (Pass 45).

### Not adopted (recorded for later)

- Cursor: it opens every MCP call as "MCP: tool" and names it only on a later `tool_call_update` (Pass 45), so its `open_items` row is already drawn when the name arrives; the row still shows.

### Gate (Pass 66)

- Hermetic driver tests only (`chimaera_open_items_renders_no_row`, `chimaera_open_items_call_draws_no_row`, `chimaera_open_items_calls_draw_no_row`); the live smoke is the coordinator's call.

## Pass 67 — 2026-11-29: open items record what a call settled (no CLI probed)

No CLI behavior was probed: this changes the daemon's own event and tool.

### Adopted

- `AgentEvent::OpenItems` gains `closed` (additive, omitted when empty, at most 10): `{id, question, pick, because?, options?, decided, raised_ms}`. The `open_items` tool takes a per-item `state: "decided"` (the agent went with `pick` itself; at most 5 a call, not counted toward the 5 open items, never kept in the standing list); a decided item is recorded `decided: true` with its `raised_ms` the standing item's when the id was open, else the call's time, and a standing id the call leaves out is recorded `decided: false` with its last text. `items` keeps its meaning for every fold and replay; `closed` is a record of that event only, and the fork / fresh-conversation reset journals none ([cross-agent.md › Open items](cross-agent.md#open-items)). A decided item restated in a later call (same id, question and pick) is recorded once; a standing item decided with its choice only keeps the reason and the options the card showed.
- The item is reshaped so the recommendation stands out and the alternatives are a free list, without forcing either (unreleased, so `otherwise` is replaced, not kept): an item needs only `id`, `question` and `pick`; `why` and `because` are optional prose, omitted from the wire when empty; `options` (omitted when empty) is at most 5 alternatives, each sent as a bare name or `{name, note?}` and journaled as `{name, note?}` (`model::OpenOption`; name one line ≤ 80 like `pick`, note prose ≤ 160 like `because`). The tool refuses an empty name, a sixth option, an unknown field in an option, an option named as the pick (case-insensitive), and `otherwise`, naming the item and option. The tool schema's option entry is `anyOf` string / object rather than `oneOf`: the branches are disjoint, and `anyOf` is what the model vendors' schema subsets accept. Its description asks for the question and the recommendation, the rest only when it helps, and a short item when the choice is simple.

### Gate (Pass 67)

- Hermetic: `mcp::tests::open_items_settle_into_the_closed_record` (incl. a decided item keeping the standing options), `an_item_needs_only_its_question_and_pick` (a short item serialises without `why`, `because` or `options`; `otherwise` refused), `open_item_options_are_names_or_named_notes` (strings and objects; each refusal), `the_open_items_sentence_follows_the_plan_paragraph`, `tests::mcp::open_items_journals_a_stamped_level_set_for_chats_only` (incl. a restated decision recorded once, an option equal to the pick and an 11-item call refused), and the `open_items` / `open_items_closed` cases of `tests/wire_contract.rs` (chat-events fixture: an item with `why`, `because` and three options, one without a note, and a short item of only a question and its pick); the row fixtures (`session-rows`, `chat-socket`, `events-bus`) carry the same options.

## Pass 68 — 2026-11-30: what a Claude chat reads of chimaera's MCP text (claude 2.1.332)

Six Sonnet chats on an isolated daemon with the PowerPoint plugin on (the plugin repo's eval harness, `--ask`), each transcript read.

### Observed

- The server's `initialize` instructions arrive as one `mcp_instructions_delta` attachment block (`## chimaera\n…`), cut at 4096 characters with `… [truncated]`. With origin/main's text and PowerPoint 0.3.1 on, the cut fell inside the browser paragraph, so the documents paragraph and the whole agent-communication paragraph never reached the model.
- MCP tools are deferred: before its first chimaera call each chat ran `ToolSearch select:mcp__chimaera__…` naming the tools it then called (`list_terminals,run_in_terminal,read_terminal`; `browser_navigate,browser_snapshot,browser_screenshot`; `check_document`). A tool's description is read only after the agent chose that tool.
- Not always even then: asked to tell another agent something, a chat called `workspace_agents` and then `message_agent` with no `ToolSearch` at all; the first call guessed its argument (`message` for `text`) and got `missing required argument: text` with the input schema (not the description) appended, and the second call succeeded. A rule a quick call must follow (no thanks or acknowledgements) stays in the instructions too.

### Adopted

- Chimaera's own instructions carry only rules needed before a tool is picked; a rule for choosing between two tools sits on the description of the one chosen wrongly (`open_browser` → `browser_show`). The agent-communication paragraph leads with the session id, how to take another agent's message (coordination within the user's workspace: act on a reasonable request, ask the user before something destructive) and the harness disambiguation, and sits before the documents paragraph (`mcp::initialize_result`; `chimaeras_own_text_fits_claude_codes_window`).

## Pass 69 — 2026-11-30: the plan card after a compaction (claude 2.1.332, codex 0.164.0)

Probed in a temp folder with throwaway settings and MCP configs (`--setting-sources project`, `--strict-mcp-config`): Claude with `CLAUDE_CODE_AUTO_COMPACT_WINDOW=40000` under `-p --input-format stream-json` (4 haiku runs), Codex app-server with `model_auto_compact_token_limit=21000` (4 runs, model `gpt-6.1-sol`).

### Observed

- **Claude, auto compaction:** `status:"compacting"`, then `hook_started` / `hook_response` for `SessionStart:compact`, then `status:null, compact_result:"success"`, then `compact_boundary {trigger:"auto", …, pre_compact_discovered_tools:[…]}`, the synthetic summary frame and the reply. `PreCompact {trigger:"auto"}` and `PostCompact {trigger:"auto", compact_summary}` fire too. The hook's `additionalContext` reached the model (it quoted a nonce). Manual `/compact` runs the same hook between the compacting and success statuses.
- **Claude, HTTP SessionStart hooks never run:** an `http` hook for `SessionStart` received nothing at startup, auto or manual compaction, while `PostToolUse` arrived. The binary filters `http` hooks out for `SessionStart` and `Setup` ("Skipping HTTP hook — HTTP hooks are not supported for SessionStart"). Chimaera's generated `SessionStart` entry had been `http`, so it never fired, in chats or terminals: a Claude chat in a cluster job never received its cluster context, and plugins' and agent communication's SessionStart lines never ran.
- **Claude:** MCP server instructions survive compaction. A deferred tool loaded before it stays callable without ToolSearch (`pre_compact_discovered_tools` names it), but the model said it would need ToolSearch first.
- **Codex:** native `update_plan` needs `tools.update_plan.enabled` (the driver sets it). Auto compaction ran mid-turn as a `contextCompaction` item pair; the plan survived this short run's remote compaction. A developer item injected at thread start was gone after compaction (twice). One injected right after `contextCompaction` completed was followed mid-turn; one injected between turns, in the next turn.

### Adopted

- Claude: the generated `--settings` `SessionStart` entry is a command hook, matcher `startup|resume|compact|clear`, running `<id>-hook.sh` (`agents::write_hook_script`): `curl -q --noproxy '*' -sf` (no `.curlrc`, no proxy from the environment) posts the hook input to `/agent-events/{id}` with the key from the 0600 header file, prints the answer, and exits 0 printing nothing when the daemon is away. `SessionStart` no longer maps to an agent state (`agent_state::map_event`): it fires for idle sessions at start and resume. Plugins hear it at a start or resume only; waiting agent messages never ride it; a subagent's gets nothing; `/clear` gets the cluster context again.
- Claude: on `SessionStart` `compact` (the session's own, not a subagent's) the ingest answers the cluster context again and, in a chat whose plan has a step not completed, the plan note: each step with its tool status word (cut to 80 bytes), the oldest completed steps folded past 1500 bytes, then how to keep it current, including `ToolSearch select:mcp__chimaera__update_plan`.
- Codex: when a compaction completes, one `thread/inject_items` developer item carries the spawn's `developer_note` and the plan note of the last `turn/plan/updated` list (Codex's own rule line).
- The plan paragraph asks for steps of a few words and the whole list revised when the work changes; the finish rule is shorter (Claude's plan text, paragraph plus finish rule, 1044 → 754 characters).

### Not adopted (recorded for later)

- ACP (Antigravity, Grok, Cursor): no compaction frame reaches the driver, so nothing is re-injected; a probe of `usage_update.used` around an auto compaction comes first.
- A PostToolUse fallback carrier for the plan note, should the command hook prove unreliable.
- The plan is held in memory (`mcp::PLANS`, the Codex driver's last plan): a daemon restart forgets it.

### Gate (Pass 69)

- Hermetic: `model::plan_note_tests`, `codex::tests::a_completed_compaction_injects_the_developer_note_and_the_plan_again`, `agents::tests::settings_file_embeds_hook_url`, `tests::mcp::update_plan_journals_a_plan_level_set_for_chats_only` (the compaction hook answers), `tests::agents::agent_events_state_transitions`.
- A Claude terminal (TUI, haiku) on an isolated daemon through start, a turn, `/compact` and a resume after a daemon restart: Claude's debug log shows the hook at `SessionStart:startup` (158 ms, status 0), `compact` (20 ms) and `resume` (306 ms, the daemon just booted), each answering `{}`; the terminal showed only Claude's own "Running SessionStart hooks…" progress, no error. With `http_proxy` / `ALL_PROXY` pointing at a dead port the hook still answered, where a plain curl failed.
- Live smoke subset (claude 2.1.332, codex 0.164.0): `claude_hooks_fire_alongside_stream_json` (now with the SessionStart command hook: its POST arrived at startup with the Bearer header and `source:"startup"`), `claude_manual_compaction_emits_status_lifecycle`, `codex_fork_rollback_and_compact_surface`, `driver_codex_developer_note_reaches_fresh_and_resumed_threads`, `codex_native_plan_updates_through_completion`, both `driver_stack_end_to_end_*`: all passed.
- Live through an isolated daemon (agent paths set to wrappers adding `CLAUDE_CODE_AUTO_COMPACT_WINDOW=40000` / `-c model_auto_compact_token_limit=21000`): a haiku Claude chat with a 3-step `update_plan` plan compacted twice mid-turn; the transcript holds the hook's plan note each time, and the agent advanced the card to all completed across two turns; a manual `/compact` with every step completed added no note. A Codex chat (gpt-6.1-sol) compacted five times in one turn; its rollout holds the injected plan note after the two compactions with a step left and none after the rest, and its plan reached all completed.

## Pass 70 — 2026-11-30: what a compaction looks like from outside (claude 2.1.332, grok 1.0.70, agy acp 1.5.18, cursor 2026.10.14)

Claude: a command hook logging every event in a throwaway `--settings`, `-p --resume … "/compact"` and an `Agent` call (3 haiku runs, $0.065). ACP: a raw ACP client over stdio in a temp workspace (initialize → authenticate → `session/new`), cheapest model: Grok `grok-4.7-build-fast` (3 billed turns, ≈ $0.08 by its `costUsdTicks`), `agy acp` `gemini-3.8-flash` (3 sessions on the free tier), Cursor handshake only (no turn) plus its bundle.

### Observed

- **Claude:** `/compact` fires `PreCompact {trigger:"manual"}`, then a `SubagentStop` with `agent_id` set and `agent_type: ""` (its `last_assistant_message` is the compaction summary, its `agent_transcript_path` under `subagents/`; no `SubagentStart` came before it), then `SessionStart {source:"compact"}` and `PostCompact`, and no `Stop`. A subagent the agent started fires `SubagentStart` and `SubagentStop`, both with `agent_type` named (`general-purpose`); its `SubagentStop` may come after the parent's `Stop`.
- **Grok 1.0.70:** `/compact` ends with `_x.ai/session_notification {update: {sessionUpdate: "auto_compact_completed", tokens_before, tokens_after, summary_preview}}` (the manual command reports the auto kind); `_x.ai/session/info` then counts `compactionCount: 1`. The binary also has `auto_compact_started {tokens_used, context_window, percentage}`, `auto_compact_failed`, `auto_compact_cancelled` and `compaction_checkpoint`. Grok hands its own task list back after a compaction (binary: "This is your task list from before the conversation was compacted"): after `/compact` the model listed its `todo_write` list exactly. `GROK_CONFIG` `{"session":{"auto_compact_threshold_percent":3}}` left the reported threshold at 80, so no automatic compaction was run.
- **Cursor 2026.10.14:** the ACP command list has no compaction command; the ACP presenter (`presentInteractionUpdate`) forwards only text, tool and thinking updates and drops the internal `summary_started` / `summary_completed` updates; `summarizeAction` is sent by the TUI alone. Nothing on the ACP wire marks a summarization. Its task list is its own (`updateTodos`, read back with `readTodos`).
- **agy acp 1.5.18:** `/compact` sent no frame but `usage_update`, and `used` rose (10621 → 12244) before falling a little on the next turn (10801), so a drop in `used` does not mark it. `AGY_CLI_AUTO_COMPACT_OVERRIDE` at 11000, 12000 and 25000 never started an automatic compaction, even at 34,756 used. `agy acp` now has a plan tool of its own, `update_steps` (`args.steps [{title, status}]`, `kind: "other"`, title "Run update_steps"), which the model called unprompted; its list survived `/compact`.

### Adopted

- Claude: `SubagentStop` maps to no agent state (`agent_state::map_event`), so neither a `/compact` nor a background subagent finishing after the session's `Stop` leaves an idle terminal reading "running"; a subagent that hands work back is followed by the session's own tool hooks. `PreCompact` and `PostCompact` (not wired) map to no state either, so wiring them would not bring it back.
- ACP: nothing is sent after a compaction. Grok does it itself; Cursor and Antigravity give no signal.

### Not adopted (recorded for later)

- Grok's `auto_compact_*` notifications as a chat compaction status (the usage meter could show it).
- How an `agy acp` chat shows `update_steps` beside Chimaera's `update_plan` (Pass 45's "Antigravity has no plan tool" no longer holds for `agy acp`).

### Gate (Pass 70)

- Hermetic: `agent_state::tests::a_subagent_stop_sets_no_state` (with `PreCompact` / `PostCompact`), `tests::agents::agent_events_state_transitions` (the captured compaction sequence and a typed late `SubagentStop` on a finished session).
- Live, on an isolated daemon (claude 2.1.332, haiku): a Claude terminal read `finished` after a turn and still `finished` after `/compact`.

## Pass 71 — 2026-12-05: a `result` that lands before the sent message is read (claude 2.1.337)

The trigger: a Claude chat ran a `run_in_background` command, the daemon restarted, and the first message sent to the resumed conversation journaled `TurnStarted t1` → `Init` → `TurnCompleted t1` (1608 ms, no API call) → `Init` → `TurnStarted t2` → the answer. The answer sat in a turn with no user message, which the UI labels "Resumed on its own". Pass 33 saw the same empty `result` and did not adopt it. Sources: that session's chat journal, the CLI's own transcript of it (`queue-operation` rows), the 2.1.337 binary's schema text, and a live probe: a stream-json claude (haiku) in a scratch folder, every stdout frame logged with its arrival time. Four Haiku turns, $0.013 in all.

### Observed

- **The real session, from the CLI's transcript:** the notice (`<task-notification>… <status>stopped</status><summary>Background shell command didn't finish before the previous session ended</summary>`) is enqueued and dequeued 0.1 s later; the sent message is enqueued 0.6 s after that; the notice's `user` row (`origin: {kind: "task-notification"}`) is written 0.9 s later and the sent message is dequeued 0.16 s after it. No API call was made for the notice.
- **Probe 1 (billed, $0.009):** one turn that started `ping -n 287 127.0.0.1` in the background. An idle send gets `command_lifecycle queued` and `started` (14 ms apart) before `system/init`; the result names it (`user_message_uuid`, `user_message_uuids`), `queued_turn_count: 0`, then `completed`.
- **Probe 2 (billed, $0.0005):** the process tree was ended children first (`taskkill /T /F`). Claude saw the shell end and wrote its `task-notification` row before it died, so the resume showed no notice: one ordinary turn.
- **Probe 3:** a copy of that transcript cut before the completion row, resumed. At startup, before any send: `system/task_notification {status: "stopped", reason: "unfinished_at_resume", summary: "Background shell command didn't finish before the previous session ended"}` 2.3 s after spawn (before the `initialize` answer), then `system/init`, `commands_changed`, and a `result` with `num_turns: 0`, `duration_ms: 1103`, `duration_api_ms: 0`, `stop_reason: null`, `total_cost_usd: 0`, `usage.iterations: []`, `origin: {kind: "task-notification"}`, `queued_turn_count: 0`, `result_index: 0` and no message uuids. A message sent 3 s after the handshake then ran as an ordinary turn (`queued`, `started`, `system/init`, a result naming it with `result_index: 1` and no `origin`), in which the model was told of the stopped shell. That message was meant to be the local `/context` command; Git Bash rewrote the argument to a path, so it went to the model as text (billed, $0.0019). A slash command sent as a message was therefore not probed.
- **Probe 4 (billed, $0.0008):** a second cut copy, resumed, with "Reply with just: ok" written with the `initialize` answer. `task_notification` (1.03 s after spawn), the `initialize` answer (1.24 s), the message written, `command_lifecycle queued` (1.41 s), `system/init` and `commands_changed` (2.00 s), the startup `result` (2.01 s; `origin: {kind: "task-notification"}`, `num_turns: 0`, `queued_turn_count: 0` although the message was waiting), `started` (2.01 s, 5 ms after the result), a second `system/init`, `status: requesting` naming the message, the reply, a result naming it (4.37 s), `completed`. The order the real session's transcript implied.
- **Schema, 2.1.337:** `result.user_message_uuids` is how "a consumer that sent any of them can bind this result to its own send"; it and `user_message_uuid` are absent on a turn that consumed no client message and on zeroed results. `result.queued_turn_count` counts the user's sends still waiting when the result was produced, without the CLI's own queue entries. `task_notification.reason: "unfinished_at_resume"`: "Claude Code starts no turn for this row."

### Adopted

- The driver keeps the message an idle send opened a turn with (`unread_opener`) until its `started`. A `result` that arrives before that and does not name the message is the CLI's own when it carries `origin: {kind: "task-notification"}`, or when the CLI has said the message still waits (`queued`, on a CLI with `msg_lifecycle_v1`): no turn end, no context refresh, and the open turn takes the answer. A result that names the message ends the turn even without a `started`. A result with neither sign ends the turn as before.
- If the CLI drops the waiting message after a result was set aside, the turn ends there (`TurnAborted`), since no other frame would end it.
- Codex and ACP need nothing: Codex hands a message over as the input of `turn/start` and ends a turn by its id (`turn/completed {turn.id}`), and an ACP turn ends with the answer to its own `session/prompt` request, so neither can end the user's turn on another turn's end.

### Not adopted

- `queued_turn_count` and `result_index` are not read. `queued_turn_count` was `0` on the startup result while a message waited, so it could not have told the two apart.
- The startup `task_notification` (`reason: "unfinished_at_resume"`) goes through the existing task mapping; nothing new is drawn for it.
- A Stop sent in the gap stops only what runs then, and the CLI still runs the sent message (a Stop keeps the queue). The turn stays open and takes that answer; the user stops it with a second Stop.

### Gate (Pass 71)

- Hermetic: `claude::tests::a_result_before_the_sent_message_is_read_does_not_end_its_turn` (the result before and after the `queued` frame), `a_result_ends_the_turn_unless_it_is_known_to_be_the_clis_own`, `a_waiting_opener_the_cli_drops_ends_its_turn`; `tests/manager.rs` `a_result_before_the_first_message_is_read_leaves_its_turn_open` against fake-claude's `resume-notice` mode, which replays the captured startup frames (it failed before the change with `start t1, done t1, start t2, done t2`).
- Live: the probes above, against claude 2.1.337 (the pin is 2.1.332). `just chat-smoke` was not run, and no case in it resumes a conversation with a background shell left unfinished.

## Pass 72 — 2026-12-07 — Chimaera MCP startup and recovery (issue #565)

- **Claude Code 2.1.337.** Issue #565 records the startup rejection when
  `--mcp-config` is present alongside the organization’s exclusive
  `managed-mcp.json`. The daemon skips Chimaera’s MCP arguments when it detects
  the system file. The desktop recovery was exercised with a stand-in emitting
  the reported rejection. The installed runtime opened a chat with the opt-out.
- **Codex 0.164.0 and 0.172.0.** An unreachable loopback endpoint emitted
  `mcpServer/startupStatus/updated` with `starting` and `failed` and allowed
  `thread/start` with the optional server. With `required=true` the RPC failed
  instead and named `chimaera` in the required-servers error. The adapter retains
  the optional failure from startup and the running stream.
- **Grok 1.0.70 and Cursor 2026.10.14-941492e.** Both opened a session with an
  unreachable endpoint. Grok reported the named server as `unavailable` with
  reason `handshake_failed`. A deliberately malformed ACP transport elicited
  Grok’s untagged `McpServer` decode failure and Cursor’s validation issue at
  `["mcpServers",0]`. The adapter retries the rejected session request once
  without Chimaera’s entry.
- **Antigravity 1.5.18 and companion 1.4.5.** Both opened with an unreachable
  endpoint and with a deliberately malformed transport. The CLI still omits
  the HTTP capability, and the companion advertises it. Registration and
  endpoint probes did not exercise organization-managed accounts.

## Pass 73 — 2026-12-08 — `agy acp` 1.5.26 lazy `call_mcp_tool`, native `update_steps`, and no-prompt mode across all agents (#527)

### Findings

- **Antigravity `agy acp` 1.5.26 (live-probed):**
  - Switched client MCP tool invocations from eager `name: "mcp_<server>_<tool>"` (1.5.12–1.5.18) to lazy loading through `name: "call_mcp_tool"`, `kind: "execute"`, `title: "MCP Tool <ToolName>"`, `rawInput: {"ServerName": "<server>", "ToolName": "<tool>", "Arguments": {...}}`, no `_meta`, options `allow` (`allow_once`) and `deny` (`reject_once`). Even in `mode: "auto"`, `autoReview` escalates `call_mcp_tool` (`decision: "escalated", trigger: {type: "default_fallback"}`). Because `acp.rs::mcp_call` only matched `mcp_<server>_<tool>` and `_meta.is_mcp_tool_call`, every pre-approved Chimaera tool (including `update_plan`, `open_items`, and all 10 read-only `browser_*` tools) raised a permission card on every call.
  - Emits its built-in `update_steps` as `tool_call` / `tool_call_update` with `name: "update_steps"`, `rawInput.steps: [{title, status: "pending"|"in_progress"|"done"|"skipped"|"failed"}]`, `title: "Run update_steps"` (no ACP `plan` frame).
  - `agy acp --dangerously-skip-permissions` resumed an existing session (`session/resume`), ran both a shell command (`echo agy-bypass-ok > bypass.txt`) and a non-pre-approved MCP call (`call_mcp_tool` for `browser_click`) with 0 permission requests, while still reporting `modes: ["default", "accept-edits", "auto", "plan"]` and `currentModeId: "default"`.
  - Chained mid-turn steers work arbitrarily deep: sending `session/prompt` #2 while #1 runs resolves #1 with `stopReason: "end_turn"`, and sending `session/prompt` #3 while #2 runs resolves #2 with `stopReason: "end_turn"` and delivers both steers inside the same turn (#3 carried both `MANGO` and `PAPAYA`).
- **Claude Code 2.1.337 (live-probed):**
  - Spawning with `--allow-dangerously-skip-permissions` keeps the session in normal mode at startup and unlocks `set_permission_mode {mode: "bypassPermissions"}` mid-session (`control_response` success, `system/status` `permissionMode: "bypassPermissions"`, bash command ran with 0 `can_use_tool` asks; `set_permission_mode {mode: "default"}` switched back cleanly).
- **Cursor CLI `cursor-agent` 2026.10.14-941492e (live-probed):**
  - Normal `cursor-agent acp` raised 1 `session/request_permission` on `printf ok > normal.txt`; `cursor-agent --force acp` ran `printf ok > force.txt` with 0 asks while still reporting `modes: ["agent", "plan", "ask"]` and `currentModeId: "agent"`.

### Adopted

- `acp.rs`: bumped `TESTED_AGY_CLI_VERSION` to `"1.5.26"`; `mcp_call`, `hidden_call`, and `agy_row` recognize `call_mcp_tool` (`rawInput.{ServerName, ToolName}`, `title: "MCP Tool <ToolName>"`, row formatted as `<server>: <tool>` / `ToolKind::Other`); `update_steps` maps directly to `AgentEvent::Plan` (`done`/`completed` → `Done`, `in_progress` → `InProgress`, `skipped` omitted, rest `Todo`) and hides its tool row; a handed-off steer promotes its pending `wire_id` to `Pending::Prompt` and clears `self.steer` so subsequent mid-turn steers keep steering instead of falling back to `"after this turn"`.
- `mcp.rs`: `agy acp` sessions (`shares_conversations`) use their built-in `update_steps` without a competing Chimaera `update_plan` MCP tool; deprecated standalone `agy-acp-server` keeps `update_plan`.
- No-prompt mode (#527): consistent `"Full access"` label (`NO_PROMPT_MODE_LABEL`) across Claude (`bypassPermissions`, unlocked via `--allow-dangerously-skip-permissions`), Codex (`full-access`), Grok (`always-approve`), Antigravity `agy acp` (`bypass-permissions`, shown beside `auto`, relaunched in place with `--dangerously-skip-permissions`), and Cursor (`bypass-permissions`, relaunched in place with `--force`). Deferred between turns when mid-turn (`chat::handle_mode_command`, `relaunch_after_turn`). Conversation-only (`JournalIndex` preserves across resume/restart/relaunch; `AgentPrefsStore` never remembers a no-prompt mode as a new-chat default). Web UI (`modeGuard.ts`, `ChatView.svelte`, `ChatHeader.svelte`) warns on first pick via `ConfirmDialog`, skips Full access in `Shift+Tab` cycling, and tints the active Full access chip with `--warn`.

### Gate (Pass 73)

- `CHIMAERA_TEST_AGY_ACP=~/.chimaera/agents/agy/1.5.26/bin/agy cargo test -p chimaera-agent --test acp_live antigravity_stream_replay_and_resume -- --ignored --test-threads=1 --nocapture` — passed (`agy 1.5.26`, 63.76 s).
- `CHIMAERA_TEST_CURSOR=~/.local/bin/cursor-agent cargo test -p chimaera-agent --test acp_live cursor_stream_replay_and_resume -- --ignored --test-threads=1 --nocapture` — passed (`cursor-agent 2026.10.14-941492e`, 28.22 s).
- `cargo test -p chimaera-agent --test live driver_stack_end_to_end_against_real_claude -- --ignored --test-threads=1 --nocapture` and `claude_permission_roundtrip_allow_then_deny` — both passed (`claude 2.1.337`).
- Isolated live daemon + Chromium UI verification (`serve-isolated.sh` + headless WS driver + `browser_navigate {engine: "chromium"}`): verified `agy acp 1.5.26` `update_steps` → `AgentEvent::Plan` with 0 tool rows, `call_mcp_tool` for `notify` with 0 permission prompts and `"chimaera: notify"` row, Full access first-pick `ConfirmDialog`, in-place relaunch resuming the same `native_session_id` with 0 shell prompts, seamless reconnect across relaunch (caught and fixed a `ws.rs` race where a completed relaunch sent `exited` instead of triggering reconnect), Full access survival across daemon restart, switching back to Default and back to Full access without re-prompting, Claude mid-session `bypassPermissions` switch + bash with 0 asks, and `AgentPrefsStore` never persisting no-prompt modes.



## Pass 74 — 2026-12-08 — `agy acp` 1.5.26: Allow for this session on MCP asks

### Findings

- `agy acp` 1.5.26 still offers only `allow` (`allow_once`) and `deny` (`reject_once`) on a `call_mcp_tool` permission request, and `auto` mode escalates every MCP call (Pass 73). A tool outside `mcp::ALWAYS_ALLOWED_TOOLS` (`browser_click`, `browser_navigate`, `browser_type`, …) therefore asked on every call, with no way to stop it short of Full access.

### Adopted

- `acp.rs`: an MCP ask in the pinned shape with `allow_once` and no `allow_always` gets `SESSION_ALLOW_OPTION` ("Allow for this session", kind `allow_always`). Choosing it replies with the agent's `allow_once` and remembers the (server, tool) pair for the process (≤ 64); later asks for it are answered with no card. Agents that offer `allow_always` keep their own option ([acp.md](acp.md#mcp-tool-calls-and-pre-approval)).

### Gate (Pass 74)

- `CHIMAERA_TEST_AGY_ACP=~/.chimaera/agents/agy/1.5.26/bin/agy cargo test -p chimaera-agent --test acp_live antigravity_session_allow_covers_later_mcp_calls -- --ignored --test-threads=1 --nocapture` — passed (`agy 1.5.26`, 11 s): a stand-in `probe` MCP server, two `ping` calls in one turn, one card answered with Allow for this session, the second call ran with no card. `antigravity_stream_replay_and_resume` (stream, replay, resume, approvals, controls) — passed on the same build (58 s). `grok_stream_replay_and_resume` (grok 1.0.70) and `cursor_stream_replay_and_resume` (cursor-agent 2026.10.14-941492e) — passed, unchanged by this path (their asks offer `allow_always`).

## Pass 75 — 2026-12-05: the Claude half of `just chat-smoke` on native Windows (claude 2.1.337)

The Claude tests of `tests/live.rs` against the real, signed-in Claude Code 2.1.337 on Windows Server 2025 (Git for Windows, Node 26, no Python), haiku. A first full Claude run passed 22 and failed 5; this pass made the failing tests portable and ran each of them again alone, plus the one that had passed on a failed `python3`.

### Observed

- **The Bash tool is Git Bash.** `claude.exe` starts `C:\Program Files\Git\bin\bash.exe -c "source ~/.claude/shell-snapshots/snapshot-bash-….sh … && export TEMP=… TMP=… && … { eval '<command>' < /dev/null; } && { … pwd -P >| …/claude-<xxxx>-cwd; }"`. The launcher starts `usr\bin\bash.exe` with the same command line; that shell starts a `conhost.exe` and the command (`usr\bin\sleep.exe`, command line `"…\sleep.exe" 86284`). The command's Windows parent (the shell's forked child) has already exited; Git's `ps -e` still lists it under the shell's msys pid with its Windows pid.
- **Command hooks run through Git Bash too:** a PostToolUse command hook's process had `bash.exe` as its parent, for the parent agent's call and for its subagent's.
- **Stop:** with a background `sleep 86284` running, `ChatManager::kill` closed stdin; claude did not exit within `KILL_GRACE` (3 s), the Job Object kill ended it (`Exited {status: 1}` after 3.2 s; 3.7 s in a first run), and 0.5 s later the launcher, the MSYS shell, its `conhost.exe` and `sleep.exe` were all gone. Background work does not survive a stop on Windows.
- **Project folder:** the cwd `C:\Users\ADMINI~1\AppData\Local\Temp\chimaera-chat-smoke-n1lVTR` (the 8.3 short `%TEMP%`) is stored as `~/.claude/projects/C--Users-ADMINI-1-AppData-Local-Temp-chimaera-chat-smoke-n1lVTR`: every character but an ASCII letter or digit becomes `-`, and the short name is kept as given; the records' `cwd` is the same backslashed short path. A background task writes `<TEMP>\claude\<16 hex>\<session uuid>\tasks\<task id>.output`.
- `python3` on a Windows box without Python is the WindowsApps Store alias: it prints "Python was not found; …" and exits 49 at once. The subagent sleepers in `claude_background_tasks_frees_a_parent_waiting_on_a_subagent` and `claude_send_now_spares_background_agents` had ended in 3 to 7 s, so the first failed (`async=false`) and the second passed with its background agent barely alive. A foreground `node -e 'setTimeout(()=>{},40000)'` ran its full 40 s through the Bash tool and was not refused as a standalone `sleep`.
- `claude_exit_plan_mode_approval_roundtrip`, `claude_foreground_bash_never_enters_the_background_set` and `claude_mid_turn_send_queues_natively` had failed "initialize: timed out waiting for agent output" (the 20 s `HANDSHAKE`) while the machine was heavily loaded; run again alone, all three passed within it.

### Adopted

- Nothing in the driver: the Windows stop already ends the whole tree.
- `tests/live.rs`: `sleeper(secs)` (python3 on Unix, byte-for-byte as before; `node -e 'setTimeout(…)'` on Windows) and `append_stdin_to(log)` (the python3 hook on Unix; on Windows a Node script beside the log, run as `node "<path>"`, which parses alike in Git Bash, `cmd.exe` and PowerShell) replace the inline `python3` in the two Claude tests. `driver_stop_ends_claudes_detached_background_work` finds the command's processes through `command_processes` / `still_running`: pgrep as before on Unix; on Windows `Win32_Process` (command line, parent, creation time) plus Git's MSYS `ps`, matched by pid and creation time after the stop, and its LIVE line names the tree.

### Not adopted (recorded for later)

- `claude_hooks_fire_alongside_stream_json` stays `cfg(unix)`: its hook is a `#!/bin/sh` script calling curl. The daemon's own Windows hook command is not covered live by this suite.
- The Codex test `driver_codex_send_now_answers_every_waiting_message` still asks for `python3`; Codex was not run on Windows.
- Whether claude ever exits on its own after stdin closes on Windows (it outlived the 3 s grace twice) was not measured past the grace.

### Gate (Pass 75)

- Live, claude 2.1.337, each test alone: `driver_stop_ends_claudes_detached_background_work` twice ("LIVE background stop: ran as [bash.exe(15348) under claude.exe, bash.exe(15172) under bash.exe, conhost.exe(688) under bash.exe, sleep.exe(16192) under bash.exe (msys)]; survived []"; the first run's walk had not yet followed the MSYS parent and missed `sleep.exe`), `claude_background_tasks_frees_a_parent_waiting_on_a_subagent` ("backgrounded=true async=true read_first=true agent=completed parent_hook=true"), `claude_send_now_spares_background_agents` (`send_now: "stopped"`, agent_ended=false, read=true), and the three handshake tests: all passed. Eight billed runs.
- Hermetic: `cargo test -p chimaera-agent`, fmt and clippy clean.

## Pass 76 — 2026-12-06: agy's start on a busy Windows machine (agy 1.5.25)

A managed Antigravity install on Windows ended "Installed · Chat companion missing", "Version unknown", and its "Set up chat" reinstalled agy and failed again: the install's `agy --version` check did not finish within 60 s, the catalog's 2 s version probe timed out too, and with no version chat fell back to the standalone server, which Windows never has. Measured on Windows Server 2025, 8 CPUs, against the installed agy 1.5.25 (281 MB, Go, signed by Google), with Node `child_process` harnesses, PowerShell `Process` counters and agy's own `~/.gemini/antigravity-cli/log`.

### Observed

- **Idle**, `agy --version` takes 0.4–0.5 s (0.3–0.5 s of CPU, about 100 MB touched in 15,000–27,000 page faults); `agy acp` answers `initialize` in about 2 s, and agy's log shows `session/new` booting its backend ("initialized server successfully in 1.2s").
- **With other sessions' parallel cargo builds running** (CPU at 100%, Defender scanning their output): `--version` took 1–104 s in plain spawns, 50 s and 59 s in sampled runs, 4 min 35 s from Git Bash and once 350 s. In a 50 s run agy had used 0.9 s of CPU; after its first 7 s it read nothing and faulted no more pages, its threads listed `Ready` (runnable, unscheduled). `agy acp` reached its own `main` about 46 s after the spawn, answered `initialize` at once, and had not answered `session/new` 30 s later; the user's earlier probe saw `initialize` at 29 s and `session/new` at 46 s; agy's log once showed its backend boot taking 15.4 s.
- **With 16 busy loops on the 8 CPUs** (a stand-in for a build), alternating runs: `--version` passed 60 s in four of five default runs (the fifth, as the loops ended, 24.6 s) against 2.6–9.1 s (median 7.4 s) with `GOMAXPROCS=1`. `agy acp` with the default answered nothing in 300 s; with `GOMAXPROCS=1` it answered `initialize` at 14.5 s and `session/new` at 20.6 s.
- agy honours `GOMAXPROCS`: its log said "Setting GOMAXPROCS to 1" for that run, where it otherwise sets 4 for its server.
- Not the daemon's spawn: a plain Node spawn (no Job Object, normal priority) and Git Bash reproduced every delay. The install's check already set `AGY_CLI_DISABLE_AUTO_UPDATE`; with or without it `--version` took the same, and agy held no TCP connection three minutes into a 4.5-minute run. No below-normal priority applies to these spawns (only plugin jobs use it).
- On this box a `RealTime`-priority process and Defender (`MsMpEng`) also took CPU; the slowdown followed the load, not one run.

### Adopted

- `launcher::VERSION_PROBE_ENV` (`GOMAXPROCS=1`) on every `--version`: the catalog's probe and the managed install's check (`install::run_program_bounded`). Never on an agent session: its tools (a `go test` the agent runs) would inherit it.
- A managed install's check that times out no longer fails the install: the package is on disk, checked and activated by then; the log says the version did not answer in time and which version is installed (`install::print_version`).
- A managed agent whose `--version` gave no answer reports the version its package folder was installed as (`activation::package_version`, through `launcher::version_of`). A catalog refresh that finds the same unchanged executable keeps the version it read instead of running the agent again.
- Windows: chat runs `agy acp` when the version is unknown (`launcher::agy_cli_serves_chat`), a known-old agy is `outdated`, and `chat_setup_required` is never set for Antigravity (`launcher::chat_setup_offered`): there is no companion to set up. macOS and Linux are unchanged.
- An Antigravity chat's startup deadline is 180 s (`chat::AGY_HANDSHAKE_TIMEOUT`); every startup timeout now says whether the agent had answered at all (`driver::handshake_timeout_reason`, from `JsonlStream::frames_read`).

### Not adopted (recorded for later)

- `GOMAXPROCS` on an `agy acp` chat: it would start in seconds where it now cannot, but the agent's tools would inherit the variable. If agy ever scrubs it from its tools' environment, or takes a flag of its own, revisit.
- The catalog probe's 2 s budget is unchanged; a user's own (unmanaged) agy whose probe times out has no version, which Windows now treats as able to chat.

### Gate

- Live, an isolated debug daemon with 16 busy loops on the 8 CPUs: Settings → Agents → Antigravity → Install succeeded; the install's `--version` (with `GOMAXPROCS=1`) printed `1.5.25`. The catalog's 2 s probe still gave no answer under that load, and the daemon logged the package-version fallback. The row read "Antigravity 1.5.25 · Installed · Supports chat and terminal · Managed by Chimaera · Up to date"; the catalog had `version: "1.5.25"`, `chat_capable: true`, `chat_setup_required: false`. "Open chat" spawned `agy.exe acp`, which answered `initialize` 25 s after the spawn, still under the load, and the chat reached "Antigravity is ready". Over 7 minutes of catalog refreshes the daemon logged each agent's resolution once.
- `acp_live` `antigravity_stream_replay_and_resume` against agy 1.5.25: streaming, replay, same-id resume and model readback passed. Then the turn asked to write `allow.txt` completed without a `session/request_permission`, and the test failed at its approval step. That is the pinned 1.5.18 path drifting or this host's agy settings; it is not startup, which this pass does not touch. Left for the next agy pin bump.

## Pass 77 — 2026-12-06: Cursor CLI on native Windows (cursor 2026.12.04-3564be9)

The managed install on Windows had been written from the vendor's `install.ps1` alone (issue #477): whether the package ships `cursor-agent.exe` or only a `.cmd` was open, and that decides how every Cursor process starts.

### Observed

- The package (`downloads.cursor.com/lab/2026.12.04-3564be9/windows/x64/agent-cli-package.zip`, 80,530,993 bytes, 376 files, about 270 MB unpacked, one `dist-package/` folder) holds `cursor-agent.cmd`, `cursor-agent.ps1`, a bundled `node.exe` (Node 24), `index.js` and its chunks, `node_modules/`, `rg.exe`, `crepectl.exe`, `cursorsandbox.exe` and `cursor-askpass.cmd`. There is no `cursor-agent.exe`.
- The `.cmd` runs `powershell.exe -NoProfile -ExecutionPolicy Bypass -File cursor-agent.ps1 %*`. The `.ps1` sets `CURSOR_INVOKED_AS` (the CLI reads it only to name itself `cursor-agent` rather than `agent`) and `NODE_COMPILE_CACHE`, then runs `node.exe index.js $args`: beside itself, else the newest `versions\<YYYY.MM.DD[-HH-MM-SS]-commit>`.
- Through the `.cmd`, `--version` took 6.5 s against 4.2 s for `node.exe index.js --version`. ACP over pipes worked through the chain (UTF-8 intact: a method named `café/☃` came back unchanged), but every argument passed cmd.exe and then PowerShell 5.1's re-quoting.
- `cursor-agent acp` does not exit when its stdin closes, whether started through the `.cmd` or directly; the daemon's process tree ends it.

### Adopted

- `chimaera_core::script_launcher::redirect`: a spawn of `cursor-agent.cmd` / `.ps1` runs the release's `node.exe index.js` with the `.ps1`'s environment. `proc::command` and the PTY session spawn apply it, so chat, the version check, sign-in, `status`, `mcp list` and the terminal view all start node directly. Live, each was the daemon's (or the ConPTY's) direct child, with no cmd.exe or powershell.exe.
- `TESTED_CURSOR_VERSION` 2026.12.04-3564be9.

### Gate

- Live, isolated debug daemon: Settings → Agents → Cursor CLI → Install ended "Installed" in about 25 s (`versions\2026.12.04-3564be9\` with the launchers above it, pointer `../cursor/<package>/cursor-agent.cmd`, version read). Sign-in from the card (`NO_OPEN_BROWSER=1 cursor-agent login`, the owner finished it in a browser) turned `signed_in` true.
- A chat read `notes.txt`, ran `node --version` after an Allow once, and edited `greet.py` to `"! 100% & done"`, byte-exact on disk. Extensions → Connections listed a workspace `.cursor/mcp.json` server as `needs_approval`. The terminal view showed Cursor's trust prompt and TUI and took typed input.
- `acp_live` `cursor_stream_replay_and_resume` with `CHIMAERA_TEST_CURSOR` naming the managed `cursor-agent.cmd`: passed (31 s).

## Pass 78 — 2026-12-06: `agy acp` 1.5.25 on native Windows, and why it has no Auto mode there (agy 1.5.25)

A user's Antigravity chat on this Windows box raised 15 permission requests, one per shell command and file write, each offering only `allow` / `deny`. The mode picker showed Default, Accept edits and Plan, while on their Mac agy opens in Auto. Pass 76's `acp_live` run on 1.5.25 had also failed at its approval step. Probed on Windows Server 2025 Datacenter (build 26100.7462) against the managed agy 1.5.25. The probes were Node harnesses over `agy acp` stdio, plus `agy --help`, `agy acp --help`, `agy changelog`, agy's log under `~/.gemini/antigravity-cli/log` and the binary's strings.

### Observed

**Modes and Auto**
- `session/new` lists `default` / `accept-edits` / `plan`, in `modes.availableModes` and in the `mode` config option.
- `session/set_mode {modeId: "auto"}` answers `-32602 "Auto mode is not available: it needs the OS terminal sandbox and may not be rolled out to you yet"`.
- agy's log at start: "Terminal sandbox unavailable: sandboxing on Windows requires Windows 11 24H2 or later with the August 2026 or later update: process security environments are not supported: The specified module could not be found."
- agy's changelog:
  - Auto first came to Linux and macOS, later "Windows 11 version 24H2 and later for personal Google Accounts";
  - the default Agent Mode is Auto "wherever Auto mode is available and in Default elsewhere";
  - `agy acp` offers `auto` "wherever the CLI itself offers Auto mode".
- No Windows build difference and no Chimaera filter: the adapter takes agy's list as sent.

**What asks** (fresh temporary workspaces, tiny billed turns)
- `default`: 1 `session/request_permission`, for `echo probe-shell`. Writing a new `probe.txt` did not ask; that is why Pass 76's `allow.txt` step found no request.
- `accept-edits`: the shell command asked; a new file and an edit of an existing `notes.txt` did not.
- The ask in `accept-edits` carries `_meta.antigravity.autoReview {decision: "escalated", mode: "accept-edits", trigger: {type: "default_fallback"}}`, on the request params and on the row's `pending` `tool_call_update`. The unasked calls carried none.
- `initialize` advertises `agentCapabilities._meta.antigravity.autoReview: true`. It also advertises `sessionCapabilities.fork` (new; ACP `session/fork`, not adopted).
- Options are still `allow` (allow_once) / `deny` (reject_once) only.

**`--dangerously-skip-permissions`**
- On `agy acp` and the TUI, "Auto-approve all tool permission requests". agy's system command denylist still blocks, and plan approval still waits.
- The session lists the same three modes and opens in `default`. The same command-and-write turn raised 0 requests against 1 without the flag.
- Unknown mode ids (`always-proceed`, `turbo`, `bypassPermissions`, `dangerously-skip-permissions`, `yolo`) answer "Unknown mode: …".
- agy's `toolPermission` setting (`always-proceed` "(turbo)", `request-review`, `strict`, `proceed-in-sandbox`) lives in the user's global agy settings, and `agy acp` takes no `--settings`; not probed.

### Adopted

- `TESTED_AGY_CLI_VERSION` = 1.5.25. No adapter change: the `autoReview` metadata is ignored, and the card is unchanged.
- `acp_live`'s approval case (allow / deny / stop) asks `agy acp` for a shell command instead of a file write. The agent picks the command, since its shell may be Windows PowerShell, and the check reads a UTF-16 file as PowerShell 5.1's `>` writes it. The standalone server keeps the file-write prompt.
- The facts are in [acp.md](acp.md#runtimes-and-launch) and acp.md's Permissions section; the chat-mode and agents feature pages say Auto follows the host.

### Not adopted

- A launch-gated no-prompt mode (agy's `--dangerously-skip-permissions`, a relaunch in place on `session/resume`): chat does not offer Claude's launch-gated Bypass permissions either. One decision for every agent: martinappberg/chimaera#527.

### Gate

- `CHIMAERA_TEST_AGY_ACP=<managed agy.exe 1.5.25> cargo test -p chimaera-agent --test acp_live antigravity -- --ignored --test-threads=1 --nocapture`, the Antigravity case of `just chat-smoke-acp`, passed in 124 s. It covers streaming, replay, same-id resume, model readback, the combined model id, the shell-output preamble, the question form, the steered turn and allow / deny / stop with queue cancellation. The Grok and Cursor cases were not run here; Cursor's ran in Pass 77.

## Pass 79 — 2026-12-06: Cursor's own updater against a managed copy (cursor 2026.12.04-3564be9)

Cursor's TUI advertises "Run `cursor-agent update`", and the managed install had never been checked against it (left open by Pass 77).

### Observed

- Read from the Windows bundle (`src/commands/update.ts`, `update-core.ts`, `install-core-win32.ts`): every update installs into the vendor's own root, never the running copy. That root is `%LOCALAPPDATA%\cursor-agent\versions\<release>` with launchers copied up, and the update adds it to `HKCU\Environment` `Path` through `reg.exe`. The PATH step also runs when the check finds nothing newer.
- Read from the same release's Linux x64 and macOS arm64 packages (`linux/x64` 178,078,613 bytes, `darwin/arm64` 176,059,360 bytes; their JS only, each bundle bakes in its own platform's installer). Both carry one `install-core-posix` logic, and `update-core` calls it only when a newer release is published; "Already up to date" writes nothing. An update:
  - downloads with `curl` and checks the published sha256;
  - unpacks with `tar` into `~/.local/share/cursor-agent/versions/.<release>`, then renames that into place under `~/.local/share/cursor-agent/.install.lock`;
  - points `~/.local/bin/{agent,cursor-agent}` at it and writes `~/.local/bin/cursor`, a script that execs the next `cursor` on the PATH (the editor), else `agent`;
  - starts `cursor-agent cleanup-install-versions <release>` detached.

  The running copy is never the target, a managed one included. On both platforms the TUI's background run tries the Grok Build switch before the update (`unsupported_platform` only on Windows). Both are inside the same `!disableAutoUpdate` guard. `AGENT_CLI_UPDATE_CHECK_URL` and its host check are the same code as on Windows.
- Run against the managed copy (its `node.exe index.js update`, `LOCALAPPDATA` pointed at a scratch folder): "Already up to date", exit 0. The user `Path` gained `<scratch>\cursor-agent`, a folder that does not exist (restored by hand). In the package, only stale `versions\<release>\.running\<pid>` in-use markers were removed; no code file changed.
- An interactive or print run starts that same update in the background 2 s in, unless the hidden root option `--disable-auto-update` is given. `acp` loads none of it. The box's user `Path` already ended in `%LOCALAPPDATA%\cursor-agent` with no such folder, consistent with Pass 77's terminal-view runs.
- `AGENT_CLI_UPDATE_CHECK_URL` replaces the update-check URL and is refused, before any request, unless its host is `cursor.com` or `downloads.cursor.com`. With `https://chimaera-updates-this-cursor/`, `update` printed "Error: Update failed: Refusing the update check URL: its host has to be cursor.com or downloads.cursor.com, not chimaera-updates-this-cursor." and exited 1, and the user `Path` and the scratch root were unchanged.
- An interactive `update` or `/update` first tries the Grok Build host switch when the account's gate is open (`updateMaySwitchToGrok`); the variable does not reach that step. Not exercised.

### Adopted

- `runtimes::CURSOR_NO_SELF_UPDATE` on every managed-Cursor spawn (`managed_agent_env`) and in the Unix shim's managed fallback.
- `runtimes::CURSOR_NO_AUTO_UPDATE` (`--disable-auto-update`) on a managed Cursor's terminal view, both from a fresh terminal and from the chat→terminal switch, and ahead of whatever a user types through the Unix shim (a root option: `--version`, `status`, `mcp list` and `update` all accepted it first). It is the only thing that keeps the macOS/Linux background Grok switch from running.
- All of it is shared code (`runtimes.rs`, `spawn.rs`, `chat.rs`), the same on macOS, Linux and Windows.
- A user's own Cursor keeps its updater.

### Gate

- Live, isolated debug daemon, managed Cursor 2026.12.04-3564be9, signed in. The `%LOCALAPPDATA%\cursor-agent` entry was taken out of the user `Path` for the run and restored afterwards. "Open Cursor CLI in the terminal" started `node.exe …\versions\2026.12.04-3564be9\index.js --disable-auto-update`. Its environment block (read from the process) held `AGENT_CLI_UPDATE_CHECK_URL=https://chimaera-updates-this-cursor/` and `CURSOR_INVOKED_AS=cursor-agent.cmd`. Past the MCP prompt the TUI ran a turn and stayed up over a minute. The user `Path` did not change, and `%LOCALAPPDATA%\cursor-agent` was never created.
- The ACP chat process of the same daemon carries no such variable (it loads no update code).
- The Unix shim's Cursor script, generated by `shim_script` and run under `sh` with a fake managed binary: a typed `cursor-agent -p hi` and `cursor-agent status` reached the managed copy with the variable set and `--disable-auto-update` first; `cursor-agent update` printed the shim's "managed by chimaera" refusal and exited 1; a user's own `cursor-agent` on the PATH got neither. macOS and Linux were not run live (no such host here).
- Not run: `/update` inside the TUI, since this account's TUI shows the Grok Build tip and the switch it may start is not Chimaera's to try. The same refusal was shown by `update` on the CLI directly (Observed).

## Pass 80 — 2026-12-06: a polite stop on Windows (claude 2.1.337, codex 0.174.0, agy 1.5.25)

On Windows, `proc::terminate_pid` was a no-op, so every stop chimaera started (closing a chat, a view switch, a rewind, the daemon's exit) closed the agent's stdin and waited out `KILL_GRACE` before the Job Object ended the tree. With a background Bash running, Claude sat out the full 3 s and then died with status 1 (Pass 75). The open question: whether some console event stops each agent the way SIGTERM does on Unix.

### Observed

- Ctrl+Break is the only console event a process can send another one that isn't the whole console's Ctrl+C. `GenerateConsoleCtrlEvent` reaches only processes sharing the caller's console. A child the console-less daemon spawns with `TREE_CREATION_FLAGS` gets a hidden console of its own and leads its own process group, so the daemon attaches to that console (`AttachConsole(pid)`), sends `CTRL_BREAK_EVENT` to the group, then frees it again. A process that has a console of its own cannot attach to another, so the break isn't sent from there.
- Claude 2.1.337 handles the break the way it handles SIGTERM, measured from the stop (standalone probe, `-p --input-format stream-json`, spawned the daemon's way):

  | Situation | Signal | Result |
  |---|---|---|
  | Idle | break only | exit 0 in 0.45 s |
  | Idle | stdin close only | exit 0 in 0.63 s |
  | `run_in_background` `sleep 300` running | break only | exit 0 in 0.56 s; the job was empty right after |
  | `run_in_background` `sleep 300` running | break + stdin close | exit 0 in 0.73 s; the job was empty right after |
  | Mid-turn, a foreground `sleep 30` | break + stdin close | exit 0 in 0.66 s; tree gone |
- `codex app-server` 0.174.0 has no break handler:
  - break only: `0xC000013A` (`STATUS_CONTROL_C_EXIT`) in 22 ms;
  - stdin close: exit 0 in 55 ms.
- `agy acp` 1.5.25:
  - break only: exit 0 in 36 ms;
  - stdin close: exit 0 in 36 ms;
  - both: `0xC000013A` in 34 ms.
- Console ctrl handlers: while a console control handler runs (or is parked), console API calls from any other thread of that process (`FreeConsole`, `AttachConsole`) block until the process ends. On the handler's own thread they work. tokio's Windows handler parks for the terminating events, so a daemon in the foreground of a console whose window closed could not send its agents a break: its stop stalled at the first `AttachConsole` until Windows ended it about 5 s after the close.

### Adopted

- `proc::terminate_pid` on Windows sends Ctrl+Break into the child's own console. `Driver::stops_on_ctrl_break` is true for Claude only; `ChildGuard::terminate` sends the break only then. Codex and the ACP agents keep the stdin close they already exit on: a break kills Codex outright.
- `proc::on_console_end` (core) is the daemon's console-close, logoff and shutdown handler. On its own thread it frees the console, starts the graceful stop, then sends the stop's breaks for the other threads (a 1 s wait each). The daemon's window-message side (`chimaera-server` `session_end.rs`) is outside this crate.

### Gate

- `chimaera-core` `tests/ctrl_break.rs`: a detached copy of the test spawns `ping` the daemon's way, and `terminate_pid` reaches it ("Control-Break" printed). It fails when `terminate_pid` returns without sending.
- Live, isolated debug daemon with a Claude chat (a `run_in_background` `sleep 600` running), a Codex chat and an agy chat; DELETE `/sessions/{id}` per chat, times from the stop to the reap:

  | Agent | With the break | Without it (`stops_on_ctrl_break` false) |
  |---|---|---|
  | Claude | 433 ms and 510 ms, status 0; the `sleep` gone | 3039 ms, status 1 (job kill); the `sleep` lived until then |
  | Codex | 57 ms and 74 ms, status 0 | 56 ms, status 0 |
  | agy | 113 ms and 104 ms, status 0 | 389 ms, status 0 |

  Codex and agy never get the break, so their two columns differ only by run.
- A view switch from chat to terminal with Claude's background `sleep` running answered in 725 ms. Claude was reaped in 379 ms with status 0.

## Pass 81 — 2026-12-06: why `codex_collab_subagent_can_outlive_parent_turn` timed out on native Windows (codex 0.174.0)

On Windows Server 2025 with the managed codex-cli 0.174.0, `codex_collab_subagent_can_outlive_parent_turn` failed with "recv: timed out waiting for agent output", in the full `just chat-smoke` run and alone. Every other Codex case passed. It passed on macOS and Linux through codex 0.172.0 (Pass 63's 44/44).

### Observed

- One billed run alone, with the test's frames dumped. The parent delegated (`subAgentActivity {started}`), answered LAUNCHED, and its `turn/completed {completed}` arrived before the child's frames: the cross-turn ordering the test pins held.
- The child then started `commandExecution` for `"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe" -Command 'sleep 12'` and codex sent the server request `item/commandExecution/requestApproval` on the child thread: `commandActions [{command: "sleep 12", type: "unknown"}]`, `environmentId: "local"`, `availableDecisions ["accept", {acceptWithExecpolicyAmendment: {execpolicy_amendment: ["sleep","12"]}}, "cancel"]`, `proposedExecpolicyAmendment ["sleep","12"]`, no `reason`. The probe's loop answers no server requests, so nothing more arrived until the 120 s budget ran out.
- The thread was opened with only `cwd`, so it ran under the user's default policy. On macOS and Linux that runs `sleep` in the sandbox without asking. On Windows, with no Windows sandbox set up, codex asks before a command it does not classify as safe. Not a driver fault: the driver turns this request into an approval card like any other, and nothing in the process tree, the framing or the spawn's quoting was involved.

### Adopted

- The test opens its thread with `approvalPolicy: "never"` and `sandbox: "danger-full-access"`, as `codex_steer_ends_a_parent_wait_on_a_subagent` already does: it pins cross-turn ordering, not approvals. No driver change.

### Gate

- `codex_collab_subagent_can_outlive_parent_turn` alone on Windows Server 2025, codex-cli 0.174.0: failed before the change (the frames above), passed after it in 20.6 s. Not re-run on macOS or Linux; the steer test passes there with the same thread params (Pass 63).

## Pass 82 — 2026-12-07: each agent's command sandbox on native Windows (codex 0.174.0, agy 1.5.25, claude 2.1.337, cursor 2026.12.04-3564be9)

Windows Server 2025 Datacenter, build 26100.7462, logged in as the built-in Administrator (UAC on, `ConsentPromptBehaviorAdmin` 0: elevation happens without a prompt here, unlike a normal Windows 11 account). The question: whether each agent has a sandbox on Windows, how it is switched on and read from outside, what the agent does without it, and for Codex what its TUI's first-run setup does and whether `codex app-server` shares it.

### Observed

- **Codex app-server schema** (`generate-ts`, 0.174.0): `windowsSandbox/readiness` (no params) → `{status: "ready" | "notConfigured" | "updateRequired"}`; `windowsSandbox/setupStart {mode: "elevated" | "unelevated", cwd?}` → `{started}`; notification `windowsSandbox/setupCompleted {mode, success, error}`. `config/read` returns `config.windows.sandbox` (`elevated` | `unelevated` | `mxc`) and `allow_mxc`; `ConfigRequirements.allowedWindowsSandboxImplementations` lets an organization restrict the backends. `WindowsWorldWritableWarningNotification {samplePaths, extraCount, failedScan}` also exists (not seen live).
- **Readiness against scratch `CODEX_HOME`s, no turn:** an empty home → `notConfigured`; `[windows] sandbox = "unelevated"` alone → `ready`; `"mxc"` alone → `ready` (although Codex's own log on this host says "MXC availability: false"); `"elevated"` alone, or with only `.sandbox/setup_marker.json` → `updateRequired`; `"elevated"` with the marker and `.sandbox-secrets/sandbox_users.json` → `ready`; the marker without the config key → `notConfigured`. So readiness follows the config key, and for `elevated` the setup's files; it does not check that a backend works on this Windows.
- **What the TUI's first-run setup did** (a `codex` TUI run here on 2026-12-07, in a test folder, had picked the default sandbox; read from `~/.codex/.sandbox/sandbox.2026-12-07.log` and the files, nothing in `~/.codex` changed): `codex-windows-sandbox-setup.exe` ensured the local users `CodexSandboxOffline` and `CodexSandboxOnline`, configured five firewall rules (`codex_sandbox_offline_block_*`: outbound, inbound and loopback for the offline user) and 12 WFP filters, granted a read-attributes ACE on the profile, then wrote `.sandbox/setup_marker.json {version: 5, offline_username, online_username, created_at, proxy_ports, allow_local_binding, read_roots, write_roots}`, `.sandbox-secrets/sandbox_users.json`, `.sandbox-bin/` and `[windows] sandbox = "elevated"` in `config.toml`. Then a "read-acl-only" run granted the sandbox users read access across the profile folders: it took 7 minutes on this home. The setup lives in the user's Codex config and home, so the TUI and `codex app-server` share it: an app-server reads the same `config.toml` and the same `.sandbox*` folders.
- **`windowsSandbox/setupStart {mode: "unelevated"}`** in a scratch home answered `{started: true}` at once, sent `setupCompleted {success: true}`, and wrote `[windows] sandbox = "unelevated"` to that home's `config.toml`. No administrator rights asked. The elevated mode was not started here (see Gate).
- **Commands, by state** (the real app-server against a local scripted Responses server, so nothing was billed; the command wrote a file in the workspace and one in `%USERPROFILE%`, then ran `whoami`):
  - Not set up, thread with `permissions: ":workspace"`, `approvalPolicy: "on-request"` (Chimaera's Auto): the thread reports `sandbox {type: "workspaceWrite"}`, and the command arrives as `item/commandExecution/requestApproval`. Declined: nothing ran. Accepted: it ran as `administrator` with no confinement and wrote outside the workspace. So whatever is approved, by the user or by Auto review, runs unsandboxed.
  - `unelevated`, thread opened with only `cwd`: the thread is `readOnly`, the command ran without asking and its writes were denied (`Access to the path … is denied`).
  - `unelevated`, `:workspace` or `sandbox: "workspace-write"`: Codex refused to run the command: `UnsupportedOperation("windows unelevated restricted-token sandbox cannot enforce split writable root sets directly; refusing to run unsandboxed")`, the same with the workspace outside `%TEMP%`. The tool output says so to the model; no approval is asked. So Codex's non-admin sandbox does not serve Chimaera's Auto modes on 0.174.0.
  - `elevated`, from a scratch home holding copies of the existing setup's marker and secrets: `ready`, but the command failed with `CreateProcessWithLogonW failed: 267` (the sandbox user had no access to that workspace folder, which the copied setup never granted). Not a real-setup result; the real home was not used for a turn.
- **Claude Code** (docs, code.claude.com/docs/en/sandboxing): its sandbox needs macOS, Linux or WSL2; on native Windows it runs commands unsandboxed, and `sandbox.failIfUnavailable: true` makes it exit at startup instead.
- **Antigravity** (docs, antigravity.google/docs/sandbox; Pass 78's log line): commands run in an AppContainer inside a process security environment, which needs Windows 11 24H2 or later with the August 2026 update (KB5120998: builds 26100.9278 and 26200.9278). Switched on by `enableTerminalSandbox` / `toolPermission: "proceed-in-sandbox"` in agy's settings, `--sandbox`, or auto mode. Where it is missing, agy hides `auto` and asks before each command (Pass 78). No readiness read exists; Microsoft lists the feature for Windows 11 only, so a Server edition is taken as without it (inferred).
- **Cursor** (docs.grok.com run-modes and sandbox pages; cursor.com/blog/agent-sandboxing): Seatbelt on macOS, Landlock + seccomp on Linux, and the Linux sandbox inside WSL2 for Windows users; the native-Windows docs name none. The Windows package ships `cursorsandbox.exe` (Pass 77); what it confines was not probed.
- **Codex MXC** (docs, learn.chatgpt.com/docs/windows/windows-sandbox.md): the `mxc` backend uses the same Windows process isolation, needs no administrator setup, and fails strictly when unavailable; `[features] prefer_mxc` uses it when available. Not observable on this Server box.

### Adopted

- `GET /api/v1/agents/sandbox` (`agent_probe/sandbox.rs`): on Windows a row per chat agent, `state` `on` | `not_set_up` | `unavailable` | `not_offered` | `unknown`, with text, Codex's backend, a warning for `unelevated`, and `setup` where the app can run one. Codex's row comes from a short-lived app-server's `windowsSandbox/readiness` + `config/read`, cached a minute. agy's row comes from the registry's build, UBR and installation type. Off Windows the list is empty.
- `POST /api/v1/agents/codex/sandbox/setup` runs `windowsSandbox/setupStart {mode: "elevated"}` in the background, waits up to 10 minutes for `setupCompleted` (the administrator prompt waits on a person), then lets the app-server's tree finish, up to 15 minutes, before ending it, because the read-ACL run continues after the completion. The unelevated mode is never offered: it refuses Chimaera's Auto modes.
- The UI: Settings → Agents shows each state with **Set up** for Codex (a confirm dialog that says what Codex changes and that Windows asks for administrator permission). The chat's mode menu marks Codex's Full access (and Auto review while not set up) and Claude's Auto and Don't ask with "no sandbox", plus a line under the modes. A Codex chat shows a one-line notice with Set up.
- Only each agent's own sandbox, never a Chimaera wrapper around the agent process (restricted token, AppContainer, WSL), not for a no-prompt mode either (maintainer, 2026-12-07). An agent with no Windows sandbox is said to have none, and modes that run commands unasked are marked.

### Gate

- Hermetic: `agent_probe::sandbox::tests` (the states, the Windows-version rule, the registry read), `tests::agents::agent_sandbox_report_is_windows_only_and_authed`, and `workspace/agentSandbox.test.ts`.
- Live, isolated debug daemon with `CODEX_HOME` on scratch homes: Settings showed Claude "Not offered", Codex "Not set up" with Set up and "Needs administrator", Antigravity "Not available on this Windows version"; the scratch homes for `elevated` and `unelevated` gave "On" and the non-admin warning. A Codex chat showed the notice and the mode marks; Set up opened the confirm dialog from Settings and from the mode menu. The elevated setup itself was not started from the app: on this machine it would re-run Codex's machine-wide setup for the accounts the user's own `~/.codex` already uses.

## Pass 83 — 2026-12-07: asking a Cursor package whether it takes `--disable-auto-update` (cursor 2026.12.04-3564be9)

Windows Server 2025, an isolated debug daemon, a managed Cursor installed through `POST /agents/cursor/setup`.

### Observed

- `--disable-auto-update` is a commander option registered with `.hideHelp()` (read in the release's bundle): no `--help` lists it, so help text cannot say whether a build takes it. Commander parses root options before it acts on `--version`, so `<cursor> --disable-auto-update --version` prints the version on a build that takes the option and, by commander's rules (not run here: no such build), fails with "unknown option" and nothing on stdout on one that does not.
- On 2026.12.04-3564be9 the question (run as `cursor-agent.cmd`, redirected to the bundled `node.exe index.js`, with `AGENT_CLI_UPDATE_CHECK_URL` set) answered with the version, and nothing was written: `%LOCALAPPDATA%\cursor-agent` still did not exist afterwards.

### Adopted

- `runtimes::cursor_no_auto_update` asks each package once per daemon process (keyed by its canonical program path, concurrent callers share one question, a timeout is not kept). The option goes on a managed Cursor's terminal view (`managed_tui_args_for`: a fresh terminal and the chat→terminal switch) and in its shims only after a yes; until then, and on a build that refuses it, the update-check pin alone refuses the update, and the terminal still starts. A shim written before the answer is rewritten once it is a yes (`regenerate_shims`).

### Gate

- Hermetic: `runtimes::updater_tests` (no option until known, one question per package), the Unix shim test and `windows_shims::tests::a_managed_cursor_runs_its_bundled_node_with_its_pins`.
- Live, isolated debug daemon: right after the install the background question answered yes and the Windows shim config gained `managed-arg=--disable-auto-update`; "Open Cursor CLI in the terminal" (`POST /sessions` kind agent, agent cursor) started `node.exe …\index.js --disable-auto-update` and was still alive 30 s later.


## Pass 84 — 2026-12-10 — Sleep and wake: what a resume drops, how fast each agent comes back

### Findings

- Start-to-ready times for a resumed process, per agent, and the cache read of a resumed 498k-token Claude conversation: [cross-agent.md](cross-agent.md#sleep-and-wake).
- Claude 2.1.337: a `destination: "session"` permission rule is gone after `--resume`; `apply_flag_settings {settings: {permissions}}` restores rules and additional directories, merged over the `--settings` file ([claude-code.md](claude-code.md#models-effort-ultracode-and-fallbacks)). `SessionStart` hooks fire on every resume.
- One Codex app-server can hold several threads and unloads an unsubscribed one after about a minute (four threads: about 630 MB loaded, about 190 MB after 70 s), and one `agy acp` process can hold several sessions. Not adopted: a process per chat keeps a crash to one chat, and stopping it frees everything.
- Neither Codex nor the ACP agents report work a tool left running, and stopping the process ends it. Codex 0.164.0 does leave the sign in its items: a command it was told not to wait for (`sleep 600`) is a `commandExecution` that started and has no completion when the turn ends, a direct child of the app-server in its own process group. Its `codex-code-mode-host` helper starts with the first command and stays, and the MCP servers it launches are its children too, so a child's age alone says nothing.
- Codex 0.164.0 and gpt-6-luna, live in the app: a command answered `acceptForSession` is asked for again by the resumed process, and with the session's grant handed back the same command runs unasked after a sleep. `agy acp` 1.5.26: `session/resume` works for a session no turn ran in, and a woken chat answers from the earlier turn.
- `agy acp` 1.5.26 and Gemini 4 Neon, live in the app: a command it was told not to wait for (`sleep 600`) is an `execute` tool call still `in_progress` when the turn ends (`in_progress`, `pending`, `in_progress`, then the turn's end with no final status), running as a direct child of `agy acp` in a process group of its own. The same check as for Codex therefore covers it: the chat refused to sleep while the command ran.
- Claude 2.1.337, live in the app under a one-minute idle setting: a turn whose only activity was one silent 150 s command stayed awake throughout, a pending permission ask refused a sleep ("it is working"), and a `run_in_background` task refused it ("it has work running in the background") until the task ended.
- Claude 2.1.337 with a project `SessionStart` / `Stop` / `SessionEnd` hook and a project stdio MCP server, live in the app: a sleep fires `SessionEnd` (reason `other`) and ends the server's process; a wake fires `SessionStart` with source `resume` and starts the server anew, so state it kept in memory is gone (a counter was back at 1). The permission mode picked in the header (Auto) held across the sleep and the server's tool ran with no ask.
- Codex 0.164.0: `thread/resume` of a thread no turn ran in fails, "no rollout found" ([codex.md](codex.md)).

### Adopted

- `lib.rs`: a session outlives its process (`Process::{Live, Stopping, Asleep}`), `ChatManager::{sleep, wake, busy, adopt_asleep, fail_wake}`, `AgentEvent::Asleep`, `DriverExit::Slept`, `ChatInfo.asleep`, held commands and `AgentCommand::while_asleep`, `SessionGrants` and the remembered process-only settings.
- `claude.rs`, `codex.rs`, `acp.rs`: each records its session grants and gives them to the next process.
- Server: `chat/sleep.rs` (the idle sweep, the wake, `POST /sessions/{id}/sleep`, the check for a command still running under Codex and ACP agents), and a restart that leaves chats with nothing to pick up asleep.

### Gate (Pass 84)

- `just chat-smoke` on Claude 2.1.337: every Claude test passed (36 of 44 in the run). The 8 that failed were the Codex tests that use the default model, on Codex 0.164.0, whose turns the service refused (`model_not_found`: that CLI version did not know the account's default model); `codex exec` failed the same way outside Chimaera.
- The Codex tests again on Codex 0.176.0: 15 of 16 passed. `driver_codex_developer_note_reaches_fresh_and_resumed_threads` failed on the test's own question: the default model answered "I can’t share hidden developer instructions." in place of the code word. Left to the next drift pass, which owns the move to 0.176.0.
- After the second review's fixes, live in the app on Claude 2.1.341: a message sent 30 ms after a sleep was asked for was held through the stop and answered by the woken process; a view switch asked for during a wake was refused (409) while the message went through; a sleeping chat switched to a terminal and back, then answered.
- `just chat-smoke-acp`: 4 of 4 passed (`agy acp` 1.5.26 twice, Grok Build, Cursor CLI).

## Pass 85 — 2026-12-10 — drift pass for every driven CLI (claude 2.1.341, codex 0.176.0, grok 1.0.106, agy acp 1.5.28, cursor 2026.12.10)

Method: each CLI updated to its latest release, then three raw-client probes (stream-json, app-server JSON-RPC, ACP) with the drivers' own argv and handshake params in throwaway workspaces, the Codex schema diff (`generate-ts`, `generate-json-schema`, 0.172.0 against 0.176.0), each CLI's changelog for the range, and both live gates. No breaking drift in any driver.

### Findings and adoptions

- **Claude Code 2.1.341** (pin moved from 2.1.332). Every frame type, control answer and capability token `claude.rs` reads is still there. `system/init.capabilities` went from 23 to 27 tokens (`silent_resend_files_v1` removed, not used); `set_model` to an unknown model now answers `Model '…' not found`; additive keys nobody reads (`written_at`, task `run_id`, `display_name` on asks, `auto_mode_offered` and `planFilePath` on the ExitPlanMode ask, `work_in_flight` and `host_worded_ask_rules` in the `initialize` answer). ADOPTED: (1) the `Interrupt` hook, the only hook a stopped turn fires (no `Stop`, no `StopFailure`), is written into the session's settings for 2.1.335 and later and ends the turn of a terminal session; 2.1.333 warns about the unknown hook and its TUI blocks on a settings dialog, hence the version gate. A chat ignores it for state: the protocol owns a chat's turn ends. (2) A `command_lifecycle` `cancelled` frame with `idle: true` (`lifecycle_idle_v1`) ends a turn that is still open with no result owed. (3) The slash catalog hides `__remote-workflow` and `workflow-launch-exec` and shows `menuDescription` when a row has one. (4) A background task's age comes from its `start_time` (epoch ms). Declined: `work_in_flight`, which has no consumer while the driver spawns every CLI it initializes. Open, the maintainer's call, none built: `--allow-account-switch` for a `-p` resume under another account (changelog only, rolling out); an auto-mode answer on the plan card when `auto_mode_offered` is set; the 2.1.337 error turn when auto mode's checker cannot run; Accept edits asking before every `mv` (2.1.340).
- **Codex 0.176.0** (pin moved from 0.172.0). Nothing the driver sends or maps changed: `ThreadItem`, `ServerRequest`, the approval decisions, `Model` and `SkillMetadata` are identical in the generated schema; the additions (five client requests, `thread/sample/textDelta`, `Turn.clientTurnId`, which no `turn/start` field sets) are unused. `-c` is deprecated for the TUI and limited to a fixed key list (0.175.0): every key Chimaera passes is on it, `app-server` is exempt, and an unknown key now stops the TUI from starting. The config default model opens and completes a turn on this version. ADOPTED: (1) "Allow for this session" on an MCP tool ask, offered only when the request's `_meta.persist` lists `session` and answered with `_meta: {persist: "session"}` on the reply (Pass 18 had put `persist` inside `content`, which Codex ignores); "always" is never offered, since it writes the user's `config.toml`; the tool name is read from `_meta.tool_name` first. (2) `skills/changed`, which 0.176.0 sends once plugin skills finish loading, re-lists the skills (a list taken before it had 31 rows against 87 after). (3) A web search row is titled from the completed item: the query is empty at `item/started`, so the row used to stay "search: ". Up to ten result links follow, bounded. (4) The `thread/tokenUsage/updated` that follows a `thread/resume` answer is kept through the handshake, so a resumed chat shows its context meter before its first turn. (5) The hook inventory reads a hook's `command` from `hooks/list`, which also covers hooks declared in `plugin.json` or `config.toml`. Declined: the plan-mode `gpt-5.5` fallback stays, `Settings.model` being a required string. Not seen: `item/permissions/requestApproval`.
- **Grok Build 1.0.106** (pin moved from 1.0.70). The handshake is identical apart from the version; shell, edit and MCP permission shapes, cancel, queueing, `set_mode` and `_x.ai/session/info` are unchanged. A `search_tool` row now precedes an MCP call (lazy tool discovery; the existing re-titling covers it). ADOPTED: (1) Full access is switched by `session/resume {…, _meta: {yoloMode}}`, at once and mid-turn too, with no model turn; `_x.ai/sessions/changed … yolo` reports it; a reopened chat states the saved value, since a fresh process without `yoloMode` reports `yolo: false`; a mid-session resume keeps model and effort; the `/always-approve` prompt remains the fallback for a Grok that answers `-32601` or `-32602`. (2) Turn usage is read from `result._meta.usage`, whose `inputTokens` already includes cached reads. (3) `auto_compact_at` comes from `autoCompactThresholdPercent`. BUILT, NOT ON: mid-turn messages by `_x.ai/interject {sessionId, text}`. Grok answers `{result: {status: "queued"}}`, echoes `_x.ai/session/interjection` and the running turn reads the text at its next model call (seen live once, during a shell call); content blocks are refused (`-32602`). The driver's path for it (`AcpAdapter::interjects`) is off for Grok: Grok's allowance ran out before three cases could be probed (an interjection during the final streamed reply, a Stop after the echo, and whether a pending interjection is carried into the next prompt), and message delivery is not shipped on an unprobed wire. Until then a Grok message sent mid-turn queues, as before. Plan mode stays unoffered: the plan-approval reply shape is still unknown.
- **Antigravity `agy acp` 1.5.28** (pin moved from 1.5.26). The handshake differs only in `promptCapabilities.audio: true`; permissions are still Allow and Deny only, `call_mcp_tool` and `update_steps` are unchanged; chunks now carry `messageId` (`step-N`), ignored. ADOPTED: a shell command with no output ("Command exited with code N.\n\nNo output from the command.") draws no output. Recorded, not adopted: `session/fork` with nested `_meta.jetbrains.air.fork.messageId` branches after that turn (`sessionCapabilities.fork` was already advertised on 1.5.26), and a PDF sent as a `resource` block is read. Both need a journal or message-shape change (a per-turn `messageId`; a non-image attachment block), which is a decision of its own.
- **Cursor CLI 2026.12.10-878bda3** (pin NOT moved: 2026.10.22-27dcf5f on main when this pass ran, 2026.12.04-3564be9 since the native Windows branch merged, Pass 77). `initialize`, `authenticate`, `session/new` and the command list are byte-identical to 2026.10.14. No turn could be run: every prompt on the probed login answers "Upgrade your plan to continue" as message text with `end_turn`, on the old build too, so this is the login's state and not the version. Recorded from the handshake and the bundle, unverified live: `clientCapabilities._meta.parameterizedModelPicker` gives plain model ids with effort, context and fast controls; a refused `cursor/ask_question` falls back to permission cards and a refused `cursor/create_plan` counts as accepted, so the "declined" Notice is inexact; `_meta.subagents` advertises `sessionCapabilities.subagents`.

### Gate (Pass 85)

- `just chat-smoke` on claude 2.1.341 and codex 0.176.0, final driver code: 45 of 45 passed. `driver_codex_developer_note_reaches_fresh_and_resumed_threads` was reworded first: asked to quote its developer instructions, 0.176.0's default model refuses, so the note is now an instruction to act on. New case `driver_codex_mcp_session_allow_asks_once`: a stand-in MCP server with two tools; the first tool asks once, its second call runs with no card, the other tool's first call still asks. The Codex cases were run once more after the last change (17 of 17).
- `just chat-smoke-acp`: `antigravity_stream_replay_and_resume` and `antigravity_session_allow_covers_later_mcp_calls` passed on agy 1.5.28. `grok_stream_replay_and_resume` passed on grok 1.0.106 before the adoptions (the 1.0.70 driver against the new CLI); after them it could not complete: the login's rolling usage allowance ran out ("Rate limited"). The Full access resume was seen live in a raw-client probe (on mid-turn, the same turn's later `rm` and MCP call unasked; off again; a fresh process reports `yolo: false`) and in the first part of one driver run. `cursor_stream_replay_and_resume` fails on both 2026.12.10 and 2026.10.14 with "Upgrade your plan to continue": the login's plan state, which is why the Cursor pin did not move.
- The `Interrupt` hook through a real daemon (isolated state dir, a Claude terminal on 2.1.341): `running` with a now-line during a shell call; Esc; `finished` within a second, now-line cleared, the Timeline episode closed as interrupted. Against the older builds: 2.1.333 `-p` warns about the unknown hook and its TUI stops on a settings dialog; 2.1.336 takes it.
- `just check`: passed.

## Pass 86 — 2026-12-10 — Antigravity cuts a long prompt off the end

### Findings

- A Claude chat forked to `agy acp` 1.5.28 answered that the copied conversation was cut and it could not see the user's message. agy's own transcript log of the first prompt holds `<USER_REQUEST>\n` and the text cut at exactly 192,000 bytes, then `<truncated 32180 bytes>`: the daemon's handoff (head 32 KiB + tail 184 KiB of rows, plus the host frame) went first, so the cut took the newest rows and the user's words ([acp.md](acp.md#turns-queue-and-cancellation)).
- The same fork showed eight "This agent does not support that chat control" notices before its first message: the web UI pushed `set_thinking` while it replayed the copied Claude history, whose `capabilities` listed the switch, and the Antigravity driver answered each. Not a wire fact; fixed in the web UI (a setting is pushed only once replay reaches the head).

### Adopted

- `AcpAdapter::prompt_text_cap` (192,000 for both Antigravity servers) and `model::fit_fork_context`: the copy is fitted beside the user's text when the prompt is sent; the whole copy stays held for a retry.

### Gate (Pass 86)

- Live on `agy acp` 1.5.28 with Gemini 4 Neon: `antigravity_long_fork_copy_keeps_the_users_words` (a 250 KB copy, a code word in the user's message and another in the newest copied row: the reply named both) and `antigravity_stream_replay_and_resume` passed. Grok and Cursor were not run: their adapters have no cap and their prompts are unchanged.
- Live in the app (isolated daemon, a stand-in Claude chat forked to `agy acp`): the UI without the fix journaled "This agent does not support that chat control" on opening the fork; with the fix, none.

## Pass 87 — 2026-12-11 — Codex: a mode change announces a null effort (codex 0.176.0)

### Findings

- Read from a live chat's journal (Windows, `gpt-6.2-sol` at effort `low`): every `thread/settings/update` that set a mode (`permissions`, `approvalPolicy`, `approvalsReviewer`, `collaborationMode: null`, no `effort`) was followed within 20 ms by `thread/settings/updated` with `effort: null`. That held for a user's pick and for the handshake's re-applied mode after a sleep's wake. The next `thread/resume` still answered `reasoningEffort: "low"`. Whether the turns between ran at the model's default was not told apart: this model's default is `low` ([codex.md](codex.md#approvals-and-permission-modes)).

### Adopted

- A mode's `thread/settings/update` also carries the effort in effect (`effort`, when the driver holds one), so a mode change never moves the effort.

### Gate (Pass 87)

- Pass 88 exercised this change on Codex 0.177.3. The journal kept a non-default effort across a mode switch.

## Pass 88 — 2026-12-11 — GPT-6.3 Astra and the five chat providers

Compared the release feeds used by the daemon with the installed CLIs on macOS. Ran the Codex app-server and Claude Code initialization probes in a disposable workspace. The Windows check cross-compiles the workspace. The live observations below are from macOS.

### Findings and changes

- Codex 0.176.0 → 0.177.3. The experimental TypeScript schema diff changes only the telemetry exporter and thread turn metadata types. The adapter already reads the new model and its seven effort choices from [the account catalog](codex.md#models-effort-and-settings). The launcher offers GPT-6.3 Astra before the first chat from CLI 0.177.1, the [ChatGPT sign-in minimum](https://help.openai.com/en/articles/12003714-chatgpt-business-models-and-limits). The fallback now lists Luna for 5.6. A live catalog still replaces the fallback in full.
- In the isolated workbench, Astra at `persistent` kept that effort when switched to Plan. Switching to GPT-6.2 Sol selected `low`, its own default. Back on Astra, switching to Read only kept `low`. The reply to 6 × 7 was 42 and survived reload with the model, effort and mode. The new mapper test covers the effort in both Plan settings fields. The picker now fits `ultra` and `persistent` side by side and showed all seven levels at 375 px.
- Claude Code 2.1.341 → 2.1.346. The native release feed was ahead of npm. Verified the native binary against the manifest SHA-256. Compared both binaries by explicit path. CLI help, model IDs and effort choices matched. Model descriptions changed and one [command](claude-code.md#handshake-and-initialize) appeared intermittently.

### Gates (Pass 88)

- `just chat-smoke` passed 45/45 on Codex 0.177.3 and the installed Claude Code. The Claude symlink moved from 2.1.341 to 2.1.346 during the run. Reran all 28 Claude cases against the native 2.1.346 release with the same live test binary (`--ignored --skip codex --test-threads=3`). All 28 passed. `just chat-mods-smoke` also passed on 2.1.346. The Claude and Codex pins move to 2.1.346 and 0.177.3.
- `just chat-smoke-acp` ran twice. All three Antigravity cases passed on both 1.5.28 and 1.5.29. Grok 1.0.106 passed both times. Cursor reached the first prompt and returned "Upgrade your plan to continue" on both 2026.12.10-878bda3 and 2026.12.10-bbb5732. Each run finished 4/5. The Antigravity CLI pin moves to 1.5.29. Cursor stays at 2026.12.04-3564be9 until a turn can be verified.
- `just win-check`, the UI build, Svelte check and Vitest passed. `just check` passed with `RUST_TEST_THREADS=4` after the unchanged relay test `a_terminal_moves_more_than_a_window_each_way` failed on its output count in the first run and in isolation. The separate daemon suite passed too.

## Pass 89 — 2026-12-11 — Voice conversation discovery for kai

- Compared `codex app-server generate-ts` with and without `--experimental` on 0.177.3. Queried the [voice list](codex.md#realtime-voice) over stdio without opening a thread.
- Inspected the [voice call context](claude-code.md#voice-call-context) descriptions in Claude Code 2.1.341. The maintainer separately reported that `/voice call` did not work in the terminal. The cause is unknown.
- Tested voice with silent WebRTC and then a synthesized question on an ephemeral thread. Adopted explicit v3 after the default start failed. In the isolated app, expanded and minimized between questions and switched from sample.md to report.md. The spoken replies identified each file. No physical microphone used. Kept the existing driver pins. All 45 live tests in `just chat-smoke` passed before rebasing onto the native Windows branch.

## Pass 90 — 2026-12-16 — Codex slow completion and Send now

- Compared the generated 0.177.3 and 0.178.0 TypeScript schemas. Turn start, steer, interrupt, started and completed shapes match. A final answer can arrive well before the end of a turn. The [driver](codex.md#mid-turn-messages-steer-and-queue) uses it only for an activity hint.
- Isolated 0.178.0 app-server with a loopback Responses fixture and temporary homes. A three-second SQLite writer lock on the state or thread history database held up completion for about three seconds after the answer. Locks on logs or turn metadata did not. Short shared-home and node-local runs without an injected lock both completed promptly. This establishes a possible source of delay, without diagnosing any particular host.
- In the isolated daemon, held back the terminal notification for four seconds. Enter and after-turn follow-ups both survived repeated Send now and a socket reconnect. The browser showed both waiting labels and one follow-up answer. With a real interruption and its notification held for 65 seconds, the journal had one abort, one sent update and one completed follow-up.
- Mapper tests cover delayed reads, an outstanding steer at turn end, duplicate notifications, the two-minute bound and the shorter explicit Stop.
- `just chat-smoke` passed 45/45 with Claude Code 2.1.346 and Codex 0.178.0. Send now answered both waiting messages together, then the after-turn message separately. Advanced `TESTED_CODEX_VERSION` from 0.177.3 to 0.178.0.

## Pass 91 — 2026-12-31 — agy sign-in moved to `agy login`

- Found from a real host: a fresh managed install of agy 1.6.6 succeeded, then its sign-in failed at once. The daemon ran `agy -p /skills`, whose signed-out print mode no longer offers a login.
- Ran the login surfaces of 1.6.1 and 1.6.6 on macOS arm64, and 1.6.6 on Linux x64, with empty throwaway homes; read 1.5.30's `login --help` and `--status`. Fed a made-up code over a pipe and over a pty. Facts are in [acp.md](acp.md). 1.6.2–1.6.5 were not run; agy's public changelog names 1.6.6 as the release that made signed-out print mode fail at once. With stdout a terminal too, at 80 and 4000 columns, the page and prompt come out as the same plain text, the page unwrapped. **Windows was not run:** there the login goes through a ConPTY.
- Adopted: `agy login --no-browser` from 1.5.28, print mode only for a version known to be older. The CLI pin stays at 1.5.29: no chat turn was run in this pass.

## Pass 92 — 2026-12-31 — agy's scheduled tasks

- Found from a real chat on agy 1.6.6: the agent called its `schedule` tool and answered, and the chat kept working for good, its row spinning. The adapter had no handling for the tool, and agy holds the prompt open while the task lives.
- Probed `agy acp` 1.6.1 raw on macOS in throwaway workspaces: a recurring cron, a one-shot, `IsDaemon` true and false, a run with text and a command, a second prompt while waiting, one during a daemon run, `manage_task` list and kill, `session/cancel` with and without a prompt open, and close then `session/resume`. Facts are in [acp.md](acp.md#antigravity-schedules). **1.6.6 was not run here;** its reported frames up to the wait are the same.
- Also found: the runs of a daemon task were dropped, since they arrive with no turn open, and an idle chat could be put to sleep under one, which ends it.
- Adopted: the settled row, the schedule on the Ahead card, `turn_waiting` (an additive event), one turn per run, and a restart message that names the lost tasks. Not adopted: ending the turn at `usage_update`, since a tool call can follow it.
- A later round on 1.6.1 found three more: a background command's row stays `in_progress` while the agent answers, the tail of an answer can follow its `usage_update` under the same `messageId`, and a prompt sent right behind `session/cancel` runs.
- Gates: the three Antigravity live cases passed on 1.6.1 and the Grok case on the installed Grok Build. Cursor was not run (its plan limit, Pass 88). The CLI pins stay.
