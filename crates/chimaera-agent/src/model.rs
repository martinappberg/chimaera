//! The normalized agent-event vocabulary — one ACP-shaped model that every
//! driver (claude stream-json, codex app-server, future ACP agents) maps
//! into, and the only thing the journal, the WS channel, and the chat UI
//! ever see. Field taxonomy follows the Agent Client Protocol where it has
//! an opinion (tool kinds, permission option kinds) so a Tier C generic ACP
//! client can slot in without a UI change.
//!
//! Size caps live here, at event construction, because every byte admitted
//! into an `AgentEvent` is a byte the journal stores, the ring holds, and
//! every attached client replays — the daemon shares login nodes, so events
//! are bounded at the source, not at the sinks.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashMap, fmt};

/// Provider-generated error messages can name a placeholder rather than a
/// model. Never use those markers as a selection, including from old journals.
pub fn is_real_model(model: &str) -> bool {
    !model.trim().is_empty() && !model.trim().starts_with('<')
}

/// Stored tool output cap: enough to read a failure, never a log dump.
pub const TOOL_OUTPUT_HEAD: usize = 12 * 1024;
pub const TOOL_OUTPUT_TAIL: usize = 4 * 1024;
/// Per-file diff cap; a bigger change renders as "open the file".
pub const DIFF_FILE_BUDGET: usize = 64 * 1024;
/// All diff content admitted per turn.
pub const DIFF_TURN_BUDGET: usize = 256 * 1024;
/// Background-task set bound: beyond this the oldest entries drop (the tray
/// is a glance surface; every `BackgroundTasks` event carries the whole set,
/// so the set size is the event size).
pub const BG_TASKS_CAP: usize = 32;
/// One-line cap for background-task descriptions and close summaries.
pub const BG_LABEL_MAX: usize = 200;
/// Bound for a close's output-file PATH — never ellipsized (a truncated
/// path is a corrupt path); an oversized one is dropped whole.
pub const BG_PATH_MAX: usize = 1024;
/// One-line cap for the `SessionStatus` fields (a status line, not prose).
pub const STATUS_DETAIL_MAX: usize = 256;
/// Distinct unhandled agent→client request kinds (claude control subtypes,
/// codex server-request methods) a session remembers having announced. Each
/// kind is noticed once; the name is agent-influenced, so the set is bounded.
pub const UNHANDLED_REQUESTS_CAP: usize = 64;
/// Cap for an unhandled request's name in a notice or error reply.
pub const UNHANDLED_REQUEST_NAME_MAX: usize = 80;
/// `UserMessage.origin` for the message the daemon sends a resurrected
/// session when a restart cut its work off (see `ChatManager::command_as`).
pub const ORIGIN_RESTART: &str = "restart";
/// `UserMessage.origin` for the message the daemon sends an agent it
/// started again to apply a setting, which ended its scheduled tasks. Not a
/// pick-up: it does not count toward the restart-loop guard.
pub const ORIGIN_RELAUNCH: &str = "relaunch";
/// `UserMessage.origin` for a worker's `tell_mastermind` message the daemon
/// delivered to an auto-mode Mastermind — journals written before agent
/// communication replaced it; nothing sends it any more.
pub const ORIGIN_WORKER: &str = "worker";
/// `UserMessage.origin` for messages from other agents the daemon delivered
/// as a send (a Codex steer, a wake, the user's hand-over of an inbox): the
/// text is the header-framed messages, never the user's own words.
pub const ORIGIN_AGENT: &str = "agent";
/// `UserMessage.origin` for the workspace Mastermind's message to an agent:
/// direction the user sanctioned by appointing it, not the user's words.
pub const ORIGIN_MASTERMIND: &str = "mastermind";
/// `UserMessage.origin` for a message the user sent with a click in an HTML
/// page the agent embedded in its answer (the page API's `send`): the
/// user's own message, worded by the page. Its text begins with the page's
/// name (`[from the page “…”] `) so the agent knows where it came from; the
/// transcript shows that as a tag instead. The only origin a window may ask
/// for on a send (`ws.rs`).
pub const ORIGIN_PAGE: &str = "page";
/// `UserMessage.origin` for the first message of a context-linked thread:
/// the daemon's quoted look at the conversation it was started from
/// (`[context from "…" (…) — …]`, `> ` lines, `[end of context…]`), then the
/// user's own first message when they gave one. The transcript shows the
/// block as a closed disclosure; only what follows it is the user's words.
pub const ORIGIN_THREAD: &str = "thread";
/// Caps on an [`AgentEvent::AgentMessage`]: the Timeline's own text cap, and
/// a one-line name.
pub const AGENT_MESSAGE_TEXT_MAX: usize = 2 * 1024;
pub const AGENT_MESSAGE_NAME_MAX: usize = 200;
/// One-line cap for a `ToolSummary` label (live ones are ~30 chars).
pub const TOOL_SUMMARY_MAX: usize = 200;
/// Tool ids one `ToolSummary` may name (a batch is a single model reply).
pub const TOOL_SUMMARY_IDS_CAP: usize = 64;
/// Head kept of a subagent's closing words on `SubagentFinished` — a preview;
/// the full answer stays on the agent's own row.
pub const SUBAGENT_RESULT_MAX: usize = 4 * 1024;
/// Bound on tracked plan entries. Same reasoning as [`BG_TASKS_CAP`]: the plan
/// is a glance surface and every `Plan` event carries the whole list, so the
/// list size IS the event size. Claude's task list is agent-created and
/// unbounded upstream; the oldest entries are shed past this.
pub const PLAN_TASKS_CAP: usize = 64;
/// One-line cap for a plan entry's subject / active form / owner.
pub const PLAN_LABEL_MAX: usize = 200;
/// Cap for a plan entry's description (a sentence or two in a panel, not
/// prose). Worst case `PLAN_TASKS_CAP` × this stays far under the journal's
/// 256 KiB per-entry cap, which would otherwise replace the whole `Plan`
/// event with an Error and blank the panel for every client.
pub const PLAN_DESC_MAX: usize = 500;
/// Bound on a plan entry's `blocked_by` list. Ids are tiny ("1", "2"); this
/// only stops a hostile stream from growing the set without end.
pub const PLAN_BLOCKED_CAP: usize = 16;
/// Bound on a chat's open items (`AgentEvent::OpenItems`): a glance list the
/// agent restates whole, so the list size is the event size. The daemon's
/// `open_items` tool refuses a longer list rather than shedding one.
pub const OPEN_ITEMS_CAP: usize = 5;
/// An open item's `id`: the agent's own stable name for it.
pub const OPEN_ITEM_ID_MAX: usize = 40;
/// An open item's `question`, one line.
pub const OPEN_ITEM_QUESTION_MAX: usize = 120;
/// An open item's `pick`: what the agent is going with.
pub const OPEN_ITEM_PICK_MAX: usize = 80;
/// An open item's `why` and `because`, a sentence or two each.
pub const OPEN_ITEM_TEXT_MAX: usize = 240;
/// Bound on an open item's `options`: the alternatives to `pick` the agent
/// names, none when there are none.
pub const OPEN_ITEM_OPTIONS_CAP: usize = 5;
/// An option's `name`, one line, like `pick`.
pub const OPEN_ITEM_OPTION_NAME_MAX: usize = 80;
/// An option's `note`: what choosing it would mean, a short sentence.
pub const OPEN_ITEM_OPTION_NOTE_MAX: usize = 160;
/// Items one `open_items` call may settle with `state: "decided"`.
pub const OPEN_ITEMS_DECIDED_CAP: usize = 5;
/// Bound on [`AgentEvent::OpenItems`]'s `closed` record.
pub const OPEN_ITEMS_CLOSED_CAP: usize = 10;
/// Per-workflow bound on stored per-agent entries — exactly the client's
/// dot-row budget (`DOTS_MAX` in BackgroundTray), so nothing is journaled
/// that never paints. A workflow can spawn up to 1000 agents lifetime; the
/// newest entries win and the `agents_total`/`agents_done` aggregates stay
/// honest beyond the cap.
pub const WF_AGENTS_CAP: usize = 24;
/// Set-wide bound on stored agent entries ACROSS the whole background set.
/// The `BackgroundTasks` event carries the entire set, and the journal
/// replaces any entry over its 256 KiB cap with an Error — which would wipe
/// the tray for every client. This budget keeps the worst-case event far
/// under that cap; when exceeded, the oldest tasks' dot rows are shed
/// (their honest aggregates remain).
pub const WF_AGENTS_SET_BUDGET: usize = 96;
/// One-line cap for a workflow agent's label and result preview.
pub const WF_AGENT_LABEL_MAX: usize = 120;
/// Total serialized-size backstop for a permission/approval input preview
/// ([`cap_preview`]). Leaf-capping alone bounds each string, but a WIDE
/// structure (an array/object with thousands of small leaves — a codex MCP
/// `tool_params`) can still overrun the journal's 256 KiB entry cap, which
/// replaces the whole `PermissionRequest` with an Error while the driver's
/// `pending_approvals` keeps waiting on its now-invisible request id — a turn
/// stuck with no way to approve or deny. Kept well under 256 KiB so the
/// event stays admissible even beside its sibling fields.
pub const PREVIEW_TOTAL_BUDGET: usize = 64 * 1024;
/// Agent-provided composer catalog bound. Codex skills and Claude commands
/// are filesystem/plugin influenced and the complete Init event is journaled.
/// The count alone no longer bounds the event (256 full rows with skill
/// paths would pass the journal's 256 KiB line cap), so [`cap_slash_catalog`]
/// also holds the serialized rows to [`SLASH_CATALOG_BUDGET`]. Claude 2.1.332
/// lists 86 commands on an ordinary account, before any MCP-server skill;
/// the earlier cap of 64 cut `/insights`, `/recap`, `/goal` and the rest of
/// the tail off the end.
pub const SLASH_COMMANDS_CAP: usize = 256;
/// Serialized-size budget for one catalog's rows, well under the journal's
/// 256 KiB line cap beside the models and modes the same event carries.
pub const SLASH_CATALOG_BUDGET: usize = 96 * 1024;
pub const SLASH_NAME_MAX: usize = 128;
pub const SLASH_DESCRIPTION_MAX: usize = 320;
pub const SKILL_PATH_MAX: usize = 1024;
/// Claude's own ceiling on session jobs (`CronCreate` refuses past 50); every
/// `Schedule` event carries the whole set, so the set size is the event size.
pub const SCHEDULE_JOBS_CAP: usize = 50;
/// One-line cap for a wakeup's reason, a job's schedule text, and the
/// prompt preview either one will send.
pub const SCHEDULE_TEXT_MAX: usize = 500;
/// Cap for a goal's objective: Claude refuses a `/goal` condition past 4000
/// characters, and Codex's objective is the same kind of sentence.
pub const GOAL_TEXT_MAX: usize = 4000;
/// Cap for a goal check's reason and a goal end's reason (the evaluator's
/// one or two sentences).
pub const GOAL_REASON_MAX: usize = 1000;

// AgentCommand ingress budgets. These are enforced again by ChatManager
// immediately before enqueue, so non-WebSocket callers cannot bypass them.
// The browser's current legitimate maximum is one text block, eight selected
// skills, and four images.
pub const COMMAND_BLOCKS_MAX: usize = 13;
pub const COMMAND_IMAGES_MAX: usize = 4;
pub const COMMAND_SKILLS_MAX: usize = 8;
pub const COMMAND_TEXT_BLOCK_MAX: usize = 256 * 1024;
pub const COMMAND_TEXT_TOTAL_MAX: usize = 256 * 1024;
pub const COMMAND_IMAGE_BASE64_MAX: usize = 2 * 1024 * 1024;
pub const COMMAND_IMAGE_BASE64_TOTAL_MAX: usize = 8 * 1024 * 1024;
pub const COMMAND_MEDIA_TYPE_MAX: usize = 64;
/// An image block's saved-copy path (daemon-stamped; bounded for callers
/// that build commands programmatically).
pub const COMMAND_PATH_MAX: usize = 4096;
pub const COMMAND_ID_MAX: usize = 1024;
pub const COMMAND_SELECTOR_MAX: usize = 256;
pub const COMMAND_DESTINATION_MAX: usize = 64;
pub const COMMAND_FEEDBACK_MAX: usize = 64 * 1024;
pub const COMMAND_ANSWER_QUESTIONS_MAX: usize = 16;
pub const COMMAND_ANSWER_CHOICES_MAX: usize = 16;
pub const COMMAND_ANSWER_VALUE_MAX: usize = 16 * 1024;
pub const COMMAND_ANSWER_TOTAL_MAX: usize = 64 * 1024;
pub const COMMAND_MCP_SERVER_MAX: usize = 512;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    /// Latest startup phase, cleared by Init/Error/Exited. Additive and
    /// journaled so an attaching client can explain a slow initialization.
    StartupProgress {
        detail: String,
    },
    /// The agent accepted the copied fork context. ACP attaches it to the
    /// first real prompt; persist acceptance so retries/restarts don't lose
    /// a rejected handoff or repeatedly inject an accepted one.
    ForkContextConsumed,
    /// Full control snapshot for this adapter process. Additive: old clients
    /// ignore it and old journals use the original drivers' compatibility map.
    Capabilities {
        capabilities: crate::capabilities::ChatCapabilities,
    },
    /// Catalog refresh without restarting the process or clearing live work.
    Catalog {
        models: Vec<ModelInfo>,
        modes: Vec<ModeInfo>,
        slash_commands: Vec<SlashCommand>,
    },
    /// The driver handshake completed; the session is live.
    Init {
        /// The agent's own session handle (claude session id / codex thread
        /// id) — the resume key for the chat⇄terminal toggle.
        native_session_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        /// Permission/approval modes this agent offers (claude permission
        /// modes; codex approval policies). Empty = agent has no mode concept.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        modes: Vec<ModeInfo>,
        #[serde(skip_serializing_if = "Option::is_none")]
        current_mode: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        slash_commands: Vec<SlashCommand>,
        /// Model catalog reported by the agent itself (codex model/list);
        /// empty = the UI falls back to the curated list.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        models: Vec<ModelInfo>,
        /// The agent CLI's `--version` line as the launcher probed it at
        /// spawn (`None` when the probe failed) — journaled so a drifted
        /// binary is diagnosable after the fact; the harness's drift Notice
        /// keys off the same value. Additive: old clients ignore it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_version: Option<String>,
        /// The agent offers Remote Control on this deployment (claude
        /// `initialize.remote_control_available`; absent on older CLIs =
        /// offered). Codex's Remote Control is a property of its shared
        /// app-server daemon, not of a per-session app-server, so its driver
        /// reports false and only relays status. Additive: old clients
        /// ignore it; old journals replay false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        remote_control_available: bool,
        /// The user's/org's own default says "turn Remote Control on at
        /// start" (claude `initialize.remote_control_auto_enable`) — the
        /// verdict official IDE hosts act on. Chimaera only acts on it when
        /// its own setting asks (see `SpawnSpec.remote_control`).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        remote_control_auto_enable: bool,
        /// The bridge as it stands when this Init is emitted. Init is a
        /// complete process snapshot — and claude re-emits `system/init`
        /// mid-process (after the first user message, after a background
        /// task settles), so the snapshot is what lets consumers reset on a
        /// NEW process without wiping a live bridge on a repeated Init.
        /// Absent = no bridge (a fresh process, or an older journal).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remote_control: Option<RemoteControlSnapshot>,
    },
    TurnStarted {
        turn_id: String,
    },
    /// Streamed agent prose. Live drivers merge deltas through [`Coalescer`],
    /// so chunk boundaries fall wherever it happened to flush (its ~100ms
    /// tick, the size cap, a block or turn boundary); transcript seeding
    /// emits one chunk per text block. Only the concatenation is meaningful.
    MessageChunk {
        turn_id: String,
        text: String,
    },
    /// Stable provider identity for subsequent prose in this turn. Allows
    /// native render hooks to address a message without replaying UI handles.
    MessageIdentity {
        turn_id: String,
        message_id: String,
    },
    /// Streamed reasoning/thinking; the same chunking contract as `MessageChunk`.
    ThoughtChunk {
        turn_id: String,
        text: String,
    },
    /// Live thinking-token estimate (claude system/thinking_tokens) — the
    /// "thinking · ~N tokens" status signal; fires even when the thinking
    /// display is summarized and no thought text streams. `0` is "thinking,
    /// no estimate" (codex: a reasoning item started).
    ThinkingTokens {
        tokens: u64,
    },
    /// Echo of what the user sent — journaled so replay rebuilds both sides
    /// of the transcript without a second store.
    UserMessage {
        text: String,
        #[serde(default, skip_serializing_if = "is_zero")]
        attachments: u32,
        /// The daemon's saved copies of the image attachments (absolute paths
        /// on the session's host, in attachment order) — what a client draws
        /// as the message's thumbnails. May be shorter than `attachments`: a
        /// save can fail, and old journals, Remote Control messages and
        /// transcript-seeded history carry none. Additive.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachment_paths: Vec<String>,
        /// Client-minted delivery key (claude checkpoint uuid / codex
        /// clientUserMessageId) — what a later `UserMessageUpdate` resolves.
        /// Absent on pre-upgrade journals and transcript-seeded messages.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        /// The agent has NOT read this message yet: it was sent while a turn
        /// was running and waits for the agent's next step (or, with
        /// `after_turn`, for the turn to end). Resolved by a
        /// `UserMessageUpdate`; default false = delivered.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        queued: bool,
        /// A queued message the user asked to hold until the running turn
        /// ends (`SendAfterTurn`), rather than have the agent read at its
        /// next step. Only meaningful with `queued`. Additive.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        after_turn: bool,
        /// Where a message the user did NOT type in this workbench came from:
        /// `"remote"` = a Remote Control client (phone / claude.ai) injected
        /// it through the agent's own bridge, so it never crossed chimaera's
        /// composer; [`ORIGIN_RESTART`] = the daemon sent it itself after a
        /// restart cut work off ([`ORIGIN_RELAUNCH`]: after a relaunch for a
        /// setting); [`ORIGIN_WORKER`] = a worker's message the
        /// daemon delivered to the Mastermind; [`ORIGIN_PAGE`] = a click in a
        /// page the agent embedded. Absent = this workbench's composer.
        /// Additive.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin: Option<String>,
    },
    ToolCall {
        id: String,
        kind: ToolKind,
        title: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        locations: Vec<String>,
        status: ToolStatus,
        /// This tool owns process-scoped work that may outlive the parent
        /// turn. Codex collab agents are real child threads and keep sending
        /// frames after the parent answers; clients must not reconcile their
        /// rows at the parent's turn boundary. Additive/false by default so
        /// old journals and ordinary tools keep their existing semantics.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        cross_turn: bool,
        /// The full command an execute tool ran (claude Bash/PowerShell,
        /// codex command executions), clipped to `COMMAND_CAP`. The `title`
        /// is a one-line label and truncates early; clients that scan the
        /// command — the turn-end gallery finds the files a script wrote in
        /// it — need the whole thing, `cd "…/long/path" && …` prefix and
        /// all. Additive: absent for every other tool and on old journals.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
    },
    ToolCallUpdate {
        id: String,
        status: ToolStatus,
        #[serde(skip_serializing_if = "Option::is_none")]
        content: Option<ToolContent>,
    },
    /// Optional provider facts for native render hooks. Input is retained only
    /// when complete within its budget; never fabricate a truncated object.
    ToolRenderData {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<Value>,
    },
    /// Live tool-output append (codex streams command output as it runs).
    /// Clients append to the tool's output; a later `ToolCallUpdate` with
    /// content is authoritative and replaces the accumulated stream.
    ToolOutputDelta {
        id: String,
        text: String,
    },
    /// Full plan snapshot (agents resend the whole list on change).
    Plan {
        entries: Vec<PlanEntry>,
    },
    PermissionRequest {
        request_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        tool_call_id: Option<String>,
        title: String,
        options: Vec<PermissionOption>,
        /// Raw tool input for the expandable detail view.
        input_preview: Value,
        /// Plan markdown when this request is a plan approval (claude
        /// ExitPlanMode) — present ⇒ the client renders a plan-approval card
        /// instead of the generic permission card. Capped at construction.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plan: Option<String>,
    },
    PermissionResolved {
        request_id: String,
        option_id: String,
    },
    /// MCP input and browser requests have their own reply shape. Answers
    /// are absent from resolution events so private form values are not journaled.
    ElicitationRequest {
        request_id: String,
        server: String,
        message: String,
        elicitation: crate::elicitation::Elicitation,
    },
    ElicitationResolved {
        request_id: String,
        action: String,
    },
    /// The agent asked the user structured questions (claude AskUserQuestion
    /// via can_use_tool; codex item/tool/requestUserInput). Answered with
    /// the `Answer` command.
    QuestionRequest {
        request_id: String,
        questions: Vec<Question>,
        /// Absolute Unix-millisecond deadline for an agent-owned auto-skip
        /// (codex `autoResolutionMs`). Absolute, rather than a duration, so a
        /// reconnect/replay never restarts the countdown. Claude omits it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expires_at_ms: Option<u64>,
    },
    QuestionResolved {
        request_id: String,
        /// The user's chosen labels per question id — journaled so history
        /// (and every replay) can show the question WITH its answer. Empty =
        /// resolved without one (cancelled, expired, or a pre-answers
        /// journal). Additive optional field: old journals deserialize to
        /// empty, old clients ignore it.
        #[serde(default, skip_serializing_if = "std::collections::HashMap::is_empty")]
        answers: std::collections::HashMap<String, Vec<String>>,
    },
    ModeChanged {
        mode_id: String,
        /// The user picked this mode (a SetMode ack), as opposed to the
        /// agent changing it on its own (claude's plan-mode exit, an applied
        /// setMode suggestion). Only picks feed the per-agent prefs.
        /// Additive: absent = false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        chosen: bool,
    },
    /// Effort/ultracode truth read back from the agent (claude get_settings
    /// applied.{effort,ultracode}; codex thread open/settings read-backs).
    EffortState {
        #[serde(skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        ultracode: bool,
        /// This read-back follows the user's own SetEffort (not a spawn
        /// bootstrap read or the agent resetting effort on a model switch).
        /// Only picks feed the per-agent prefs. Additive: absent = false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        chosen: bool,
    },
    /// Whether the agent compacts on its own when the context fills, as the
    /// agent reports it (claude: get_settings `effective.autoCompactEnabled`,
    /// absent = the CLI's default, on; get_context_usage
    /// `isAutoCompactEnabled` adds the environment overrides). Latest-wins;
    /// emitted only by agents that can switch it per session (codex cannot,
    /// PROTOCOL.md Pass 50).
    AutoCompact {
        enabled: bool,
        /// The environment variable that holds it off whatever the setting
        /// says (`DISABLE_AUTO_COMPACT`, `DISABLE_COMPACT`); no switch can
        /// turn it on. Additive: absent = nothing in the way.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        disabled_by: Option<String>,
        /// What the user picked, when this read-back settles their own
        /// SetAutoCompact: remembered for the conversation, even where the
        /// environment keeps `enabled` false. Additive: absent = no pick.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        picked: Option<bool>,
    },
    TurnCompleted {
        turn_id: String,
        usage: Usage,
    },
    TurnAborted {
        turn_id: String,
        reason: String,
        /// The abort was a deliberate user stop (the interrupt command), a
        /// fact the driver knows structurally — consumers render it quiet
        /// (idle rail, muted notice), never as a failure. Optional-with-
        /// default so pre-upgrade journals deserialize (false) and failure
        /// aborts serialize byte-identically to before.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        interrupted: bool,
    },
    /// Context-window occupancy after a turn (claude: get_context_usage;
    /// codex: tokenUsage vs modelContextWindow).
    ContextUsage {
        total_tokens: u64,
        max_tokens: u64,
        percentage: f64,
        /// Where on this window the agent compacts on its own, in tokens,
        /// only while it applies a threshold someone set (PROTOCOL.md Pass
        /// 55): claude's `CLAUDE_AUTOCOMPACT_PCT_OVERRIDE` from its merged
        /// settings, against the threshold it reports; codex's
        /// `model_post_turn_compact_threshold_percent` from the thread open.
        /// Absent at an agent's own default, with auto-compact off, and on
        /// every pre-upgrade journal line.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        auto_compact_at: Option<u64>,
    },
    /// The agent is summarizing its conversation to reclaim context. This is
    /// a real, sometimes-long lifecycle rather than a transcript notice:
    /// claude reports `system/status` compacting + compact_result/boundary,
    /// while codex reports a contextCompaction item started/completed pair.
    /// Journal it so reconnect/replay cannot turn active compaction back into
    /// an unexplained "working" spinner.
    ContextCompaction {
        phase: CompactionPhase,
        /// Claude's compact_boundary reports how much context was summarized.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pre_tokens: Option<u64>,
        /// What started it, where the wire says: claude's compact_boundary
        /// `trigger`, codex's requesting turn (a `thread/compact/start` turn
        /// is manual, any other compaction is the agent's own). Additive:
        /// absent = unknown.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trigger: Option<CompactionTrigger>,
    },
    /// Account usage windows (claude get_usage; rendered by the /usage panel).
    UsageReport {
        windows: Vec<UsageWindow>,
    },
    /// Streamed rate-limit telemetry (claude rate_limit_event; codex
    /// account/rateLimits/updated) — header state, not a transcript block.
    RateLimit {
        /// Most-constrained window, 0-100.
        utilization: f64,
        #[serde(skip_serializing_if = "Option::is_none")]
        resets_at: Option<String>,
        /// Which window ("session limit", "weekly limit", …).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        /// The agent reports the limit as actually hit (requests failing).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        limit_reached: bool,
        /// Every window reported alongside (Claude's `unifiedWindows`,
        /// Codex's primary/secondary), for the header's usage popover; the
        /// fields above stay the most constrained one. Empty from older
        /// journals and agents that report one window.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        windows: Vec<UsageWindow>,
    },
    /// The serving model changed mid-conversation (claude
    /// model_refusal_fallback / model_consent_fallback; codex
    /// model/rerouted) — keeps the model chip honest. `retract_current_turn`
    /// = the flagged output was withdrawn and the fallback retries (clients
    /// drop the current turn's trailing prose). The agent's own banner text
    /// rides a separate Notice.
    ModelSwitched {
        #[serde(skip_serializing_if = "Option::is_none")]
        from: Option<String>,
        to: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        retract_current_turn: bool,
    },
    /// An assistant message superseded earlier output (claude `supersedes`
    /// uuids): the current turn's trailing prose is replaced, not appended.
    MessagesSuperseded,
    /// The last `utf16_len` UTF-16 code units of this turn's thought stream
    /// were not reasoning after all: clients cut them off the turn's trailing
    /// thought row (dropping a row left with only whitespace), and the same
    /// text follows as `MessageChunk`s. Claude narration (prose shipped as a
    /// thinking block) that streamed as thought before its signature said so.
    /// Additive: a client that ignores it shows the thought copy as well.
    ThoughtRetracted {
        turn_id: String,
        utf16_len: usize,
    },
    /// The agent named this conversation (claude generate_session_title;
    /// codex thread/name/updated) — feeds the workbench naming chain.
    SessionTitle {
        title: String,
    },
    /// A user-message checkpoint anchor. `user_message_id` is the uuid the
    /// client minted onto the outbound user frame (rewind_files key);
    /// `preceding_uuid` is the last transcript message before it (the
    /// conversation-fork resume point). None = nothing precedes it.
    Checkpoint {
        user_message_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preceding_uuid: Option<String>,
    },
    /// Answer to a `Rewind` command. `applied:false` = dry-run report for
    /// the confirm dialog; `applied:true` = files were restored.
    RewindResult {
        user_message_id: String,
        can_rewind: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files_changed: Vec<String>,
        applied: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// MCP server inventory (answer to `GetMcp`; claude mcp_status).
    McpServers {
        servers: Vec<McpServerInfo>,
    },
    /// Informational transcript notice (model rerouted, context compacted…).
    Notice {
        text: String,
    },
    /// The CLI suggests a next prompt (claude prompt_suggestion) — composer
    /// ghost text, accepted with one click/Tab.
    PromptSuggestion {
        text: String,
    },
    /// Journal head marker after compaction: entries before this were dropped.
    Truncated,
    /// The session moved between chat and terminal mode (the toggle), or
    /// its process started again in place.
    ModeSwitch {
        to: SessionUi,
        /// The process started again for a new sign-in: what the old one
        /// said about its account (the usage limits, a limit reached) is no
        /// longer about this conversation.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        sign_in: bool,
    },
    /// Boundary between a copied source-journal prefix and the destination
    /// session's own events. A portable handoff's old native ids are display
    /// history only; consumers use this marker to keep them from becoming
    /// actionable rewind/fork points in the fresh agent conversation.
    Forked {
        source_agent: String,
        source_seq: u64,
        native: bool,
    },
    Error {
        message: String,
        /// Fatal = the driver is dead; non-fatal = noted in the transcript.
        fatal: bool,
        /// The message reads like a missing or rejected login
        /// (`sign_in_failure`): the host's cue to ask the CLI's own status
        /// again and show its sign-in, never a verdict by itself. Set once,
        /// in the pump, for every driver.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        sign_in: bool,
    },
    Exited {
        #[serde(skip_serializing_if = "Option::is_none")]
        status: Option<i32>,
    },
    /// The agent process was stopped because the chat sat idle; the chat
    /// stays open and the next command starts a process that resumes the
    /// native conversation ([`crate::ChatManager::sleep`]). Journaled in
    /// place of that process's `Exited`, and again when a daemon restart
    /// leaves a chat asleep. An `Init` ends it.
    Asleep,
    /// Delivery resolution for a `queued` UserMessage, matched by `id`:
    /// claude flushes its held FIFO after the current turn settles; codex
    /// resolves when the FIFO opens its next turn or the steer RPC answers.
    /// `cancelled` is the user's own pull-back
    /// (`CancelQueued`). Replay is self-correcting — the journal carries the
    /// queued echo and this update through the same reducer, so a
    /// queued-then-sent message renders exactly once, a queued-never-sent one
    /// replays in its final dropped state, and a cancelled one vanishes.
    UserMessageUpdate {
        id: String,
        state: UserMessageState,
    },
    /// The live set of the agent's BACKGROUND tasks — claude's backgrounded
    /// Bash / workflows riding the `task_*` system frames with a
    /// non-`local_agent` task_type (plus anything `background_tasks_changed`
    /// reports, including a backgrounded subagent). LEVEL-SET semantics:
    /// every event carries the WHOLE set (empty = none running), so consumers
    /// replace rather than patch and replay's final state is simply the last
    /// event seen. `closed` rides the tasks that left the set at this event
    /// WITH a verdict — the task_notification close, the only frame that
    /// carries one (set-removals and terminal task_updated patches don't;
    /// they just shrink `tasks`) — one-shot notice material, not state.
    /// APPENDED last: strictly additive, so old journals never carry it and
    /// old clients skip the unknown tag.
    BackgroundTasks {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tasks: Vec<BackgroundTask>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        closed: Vec<BackgroundTaskClose>,
    },
    /// The agent's own post-turn status line for the whole session (claude
    /// `system/post_turn_summary`; codex has no equivalent frame today) —
    /// the at-a-glance "where things stand" row for rails and dashboards.
    /// LATEST-WINS: each event supersedes the previous one, so a consumer
    /// keeps only the newest and replay's final state is the last event
    /// seen. Strictly additive: old journals never carry it, old clients
    /// skip the unknown tag.
    SessionStatus {
        /// Machine-readable category, verbatim (`review_ready`, …).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        category: Option<String>,
        /// The human-readable one-liner — capped at construction.
        detail: String,
        /// The agent flags this status as waiting on the user.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        needs_action: bool,
    },
    /// Remote Control lifecycle — the agent's own "take this session with
    /// you" bridge (claude: the `remote_control` control round-trip plus
    /// `system/bridge_state` frames; codex: `remoteControl/status/changed`).
    /// LATEST-WINS like `SessionStatus`: a consumer keeps the newest, replay
    /// converges on the last one, and a fresh `Init` resets it (the bridge is
    /// process-owned — it dies with the driver process). Strictly additive:
    /// old journals never carry it, old clients skip the unknown tag.
    RemoteControl {
        state: RemoteControlState,
        /// The session's own page on the vendor's site (claude
        /// `session_url`, e.g. `https://claude.ai/code/session_…`) — what a
        /// UI links to. Present from the enable ack on; absent when off or
        /// when the vendor reports status without a link (codex).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_url: Option<String>,
        /// The display name the session was registered under (claude
        /// `name`; codex `serverName`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        /// The vendor's own words when `state` is `error` (or a detail on a
        /// bridge state change) — capped at construction.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    /// A short past-tense label for one batch of tool calls ("Listed files
    /// in directory") — claude's `tool_use_summary` frame, written by a small
    /// model when the host opts in and landing about one model round after
    /// the batch. Keyed by the batch's tool call ids, so a consumer labels
    /// whatever group holds them. Strictly additive.
    ToolSummary {
        /// Capped at [`TOOL_SUMMARY_MAX`].
        summary: String,
        /// Capped at [`TOOL_SUMMARY_IDS_CAP`].
        tool_ids: Vec<String>,
    },
    /// A subagent finished its work — the transcript's "agent finished"
    /// line. Emitted ONCE per subagent by the driver that knows the real end
    /// (claude: the `task_notification` verdict — for a backgrounded agent
    /// that is long after its launch row completed; codex: the child thread's
    /// turn end). Strictly additive.
    SubagentFinished {
        /// The subagent's transcript row (tool call id), when it has one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        /// What the agent was asked to do (description / nickname), capped.
        label: String,
        /// `completed` | `failed` | `stopped`.
        status: String,
        /// The agent's closing words (its answer or verdict summary): the
        /// head, capped at [`SUBAGENT_RESULT_MAX`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<String>,
        /// Driver-built stats line ("12 tools · 34k tokens · 2m 03s").
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stats: Option<String>,
    },
    /// What the driver has learned about one subagent since its row opened:
    /// which model actually serves it and the agent's own handle for it.
    /// LATEST-WINS per `id`; a field the driver has not learned yet is
    /// absent, and a later event never clears a known one. Strictly additive.
    SubagentInfo {
        /// The subagent's transcript row (tool call id).
        id: String,
        /// The agent's own key for the subagent — what
        /// `GET /sessions/{id}/subagents/{agent_id}/transcript` takes
        /// (claude: the task id, which also names its transcript file;
        /// codex: the child thread id).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_id: Option<String>,
        /// The model serving the subagent, in the agent's own words (claude:
        /// the served id on its frames; codex: the child thread's model).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        /// The agent's name for the kind of subagent (claude
        /// `subagent_type`, codex `agentRole`), verbatim.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_type: Option<String>,
    },
    /// Output tokens the agent has generated so far in the running turn —
    /// the live status line's counter (claude: each API call's own
    /// `message_delta` usage summed across the turn, plus the in-flight
    /// thinking estimate; codex: the thread's output total minus its value
    /// at turn start). LATEST-WINS within a turn; a new turn starts at 0.
    /// Throttled at the driver. Strictly additive.
    TurnTokens {
        output: u64,
    },
    /// The agent's own one-line phrase for what it is doing right now
    /// (claude `system/task_summary {detail}`, "Counting files") — the
    /// status line's activity text. LATEST-WINS; `None` clears it; a turn
    /// end clears it too. Capped at [`STATUS_DETAIL_MAX`]. Strictly additive.
    ActivityLine {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    /// A message from another agent in the workspace that reached this
    /// session as context rather than as a send (claude: a hook's
    /// `additionalContext` at its next step), so no `UserMessage` records it.
    /// Journal-only: the DAEMON appends it (`ChatManager::annotate`); no
    /// driver emits it. `message` is its Timeline seq — the id replies name.
    /// Build with [`AgentEvent::agent_message`] (caps). APPENDED last:
    /// additive.
    AgentMessage {
        message: u64,
        from_sid: String,
        from_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_agent: Option<String>,
        text: String,
        /// Sent to everyone in the workspace, not to this session alone.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        broadcast: bool,
        /// From the workspace Mastermind: direction, not a peer's note.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        mastermind: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to: Option<u64>,
    },
    /// What the agent has scheduled to resume itself: claude's pending
    /// `ScheduleWakeup` (a self-paced `/loop`) and its session jobs
    /// (`CronCreate`, what `/loop <interval>` makes). Claude has no control
    /// that lists either, so the driver derives the set from the tools'
    /// calls and results. LEVEL-SET: every event carries the whole schedule
    /// (empty = nothing pending), consumers replace rather than patch, and
    /// replay's final state is the last event seen. Jobs survive a
    /// `--resume`; a wakeup does not (PROTOCOL.md Pass 47). APPENDED last:
    /// strictly additive.
    Schedule {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        wakeup: Option<ScheduledWakeup>,
        /// Capped at [`SCHEDULE_JOBS_CAP`].
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        jobs: Vec<ScheduledJob>,
    },
    /// The session's goal (claude `/goal`, a session Stop hook the agent's
    /// small model checks each time the agent stops; codex `thread/goal/*`).
    /// LATEST-WINS: `goal` is the goal as it stands (`None` = no goal).
    /// `ended` is one-shot transcript material on the event that ended a
    /// goal — achieved, failed or cleared — never state. APPENDED last:
    /// strictly additive.
    Goal {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        goal: Option<GoalState>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ended: Option<GoalEnd>,
    },
    /// Why the turn that just started began with no message from anyone:
    /// a wakeup or a job fired (claude), or the agent continued toward its
    /// goal (codex). Emitted right after that turn's `TurnStarted`. A turn
    /// the agent started for another reason (a monitor event, finished
    /// background work) carries none. APPENDED last: strictly additive.
    TurnCause {
        turn_id: String,
        /// `wakeup` | `job` | `goal`.
        kind: String,
        /// The wakeup's reason, or the prompt the job sent — the agent's
        /// own words, capped at [`SCHEDULE_TEXT_MAX`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
        /// A job's schedule in the agent's words ("Every 10 minutes").
        #[serde(default, skip_serializing_if = "Option::is_none")]
        schedule: Option<String>,
    },
    /// What waits on the user while the agent keeps working: choices it
    /// would otherwise have asked about, each with its recommendation
    /// (`pick`). Notes, never blocking. Journal-only: the DAEMON appends it
    /// (`ChatManager::annotate`) from the agent's `open_items` MCP tool; no
    /// driver emits it. LEVEL-SET: `items` is the whole standing list (empty
    /// = none), consumers replace. At most [`OPEN_ITEMS_CAP`] items, each
    /// field capped (`OPEN_ITEM_*`), checked by the tool before the event is
    /// built. `closed` is a record of THIS event only — what the call settled
    /// ([`ClosedItem`]) — never state: folds and replays use `items`.
    /// APPENDED last: additive.
    OpenItems {
        items: Vec<OpenItem>,
        /// At most [`OPEN_ITEMS_CLOSED_CAP`]; omitted when empty.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        closed: Vec<ClosedItem>,
    },
    /// The agent proposes handing a side task to a new thread (a
    /// conversation under this one): a card where it was said, with the
    /// agent and model to start it on left to the user. Journal-only: the
    /// DAEMON appends it (`ChatManager::annotate`), from the agent's
    /// `suggest_thread` MCP tool and again when the user starts the thread;
    /// no driver emits it. An UPSERT by `id` (unique in the chat): the first
    /// event is the card, a later one with the same `id` updates it. The
    /// one that marks it started carries `started` (the new thread's
    /// `origin`), the one that settles it otherwise carries `closed`; both
    /// may leave `title` and `prompt` empty: consumers merge, never blank. Build with [`AgentEvent::thread_suggestion`] (caps).
    /// APPENDED last: additive.
    ThreadSuggestion {
        id: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        title: String,
        /// The first message the thread gets.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        prompt: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
        /// The agent it proposes (an agent id), and that agent's model.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        started: Option<String>,
        /// Settled without a thread: `dismissed` by the user, or `here` (the
        /// user asked the agent to do it in this conversation).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        closed: Option<String>,
        /// The agent proposes it as a session of its own (a row beside this
        /// one) instead of a thread under it: work that stands apart. The
        /// user may start it either way. Omitted when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        standalone: bool,
    },
    /// The open turn has answered and only waits for something that will
    /// resume it (`waiting: true`), or is working again (`false`). `agy acp`
    /// holds its prompt open while a task it scheduled is alive, and says
    /// nothing when a run it started on its own is over, so this is not an
    /// end: consumers read the session as idle, keep the turn open, and
    /// expect either `waiting: false` or the turn's own end. APPENDED last:
    /// additive.
    TurnWaiting {
        turn_id: String,
        waiting: bool,
    },
}

/// Bounds on [`AgentEvent::ThreadSuggestion`]'s strings.
pub const THREAD_SUGGESTION_ID_MAX: usize = 64;
pub const THREAD_SUGGESTION_TITLE_MAX: usize = 120;
pub const THREAD_SUGGESTION_WHY_MAX: usize = 240;
pub const THREAD_SUGGESTION_PROMPT_MAX: usize = 8000;

impl AgentEvent {
    /// An [`AgentEvent::ThreadSuggestion`] with its strings capped.
    #[allow(clippy::too_many_arguments)]
    pub fn thread_suggestion(
        id: &str,
        title: &str,
        prompt: &str,
        why: Option<&str>,
        agent: Option<&str>,
        model: Option<&str>,
        started: Option<&str>,
        closed: Option<&str>,
    ) -> Self {
        AgentEvent::ThreadSuggestion {
            id: truncate_label(id, THREAD_SUGGESTION_ID_MAX),
            title: truncate_label(title, THREAD_SUGGESTION_TITLE_MAX),
            prompt: truncate_label(prompt, THREAD_SUGGESTION_PROMPT_MAX),
            why: why.map(|w| truncate_label(w, THREAD_SUGGESTION_WHY_MAX)),
            agent: agent.map(|a| truncate_label(a, THREAD_SUGGESTION_ID_MAX)),
            model: model.map(|m| truncate_label(m, AGENT_MESSAGE_NAME_MAX)),
            started: started.map(|s| truncate_label(s, THREAD_SUGGESTION_ID_MAX)),
            closed: closed.map(|s| truncate_label(s, THREAD_SUGGESTION_ID_MAX)),
            standalone: false,
        }
    }

    /// A [`AgentEvent::ThreadSuggestion`] proposed as a session of its own.
    pub fn standalone(mut self) -> Self {
        if let AgentEvent::ThreadSuggestion { standalone, .. } = &mut self {
            *standalone = true;
        }
        self
    }

    /// An [`AgentEvent::AgentMessage`] with its strings capped at
    /// construction (the journal, ring and clients never see more).
    #[allow(clippy::too_many_arguments)]
    pub fn agent_message(
        message: u64,
        from_sid: &str,
        from_name: &str,
        from_agent: Option<&str>,
        text: &str,
        broadcast: bool,
        mastermind: bool,
        reply_to: Option<u64>,
    ) -> Self {
        AgentEvent::AgentMessage {
            message,
            from_sid: truncate_label(from_sid, AGENT_MESSAGE_NAME_MAX),
            from_name: truncate_label(from_name, AGENT_MESSAGE_NAME_MAX),
            from_agent: from_agent.map(|a| truncate_label(a, AGENT_MESSAGE_NAME_MAX)),
            text: truncate_label(text, AGENT_MESSAGE_TEXT_MAX),
            broadcast,
            mastermind,
            reply_to,
        }
    }
}

/// The live bridge carried on `Init` (see `AgentEvent::Init.remote_control`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteControlSnapshot {
    pub state: RemoteControlState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Where the Remote Control bridge stands. `Connecting` covers claude's
/// enable-in-flight window and its `ready` bridge state (worker up, backend
/// not yet attached); `Connected` is the bridge live against the vendor's
/// backend; `Error` is a refused enable or a bridge failure (`detail` says
/// why); `Off` is disabled, disconnected for good, or the process gone.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RemoteControlState {
    Off,
    Connecting,
    Connected,
    Error,
}

/// One running background task (a `BackgroundTasks` set member).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct BackgroundTask {
    /// The agent's own task key — what a `StopTask` sends back verbatim.
    pub id: String,
    /// The agent's lane name, verbatim (`local_bash`, `local_workflow`, …).
    pub task_type: String,
    pub description: String,
    /// The agent's own status word (`running` until a task_updated patch).
    pub status: String,
    /// Epoch ms the task started — the elapsed display's anchor, journaled
    /// so replay shows honest ages. The agent's own start time where its
    /// wire carries one (claude 2.1.341 `start_time`), else the driver's
    /// first sight.
    pub started_at_ms: u64,
    /// The workflow's `meta.name` (claude `task_started.workflow_name`,
    /// `local_workflow` lanes only) — the row's title. All the workflow
    /// fields below are additive: old journals/clients skip them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_name: Option<String>,
    /// Per-agent progress for a workflow lane (claude `task_progress
    /// .workflow_progress`, folded on state transitions only) — the dot
    /// row. Capped at [`WF_AGENTS_CAP`] keeping the newest; the aggregates
    /// below stay honest beyond the cap.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<WorkflowAgent>,
    /// Agents the wire has reported so far (spawned or queued — the CLI
    /// lists an agent once it exists, so "total" grows as the script runs).
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub agents_total: u64,
    /// Agents whose wire state is `done`.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub agents_done: u64,
    /// A watch rather than a job: claude's `Monitor` tool rides the same
    /// `local_bash` lane as a backgrounded command, but it streams events
    /// into the conversation (each one wakes the agent) until its source
    /// ends. Known from the launching tool call. Additive.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub monitor: bool,
    /// Housekeeping the agent flags `ambient` (claude 2.1.281): the tray may
    /// list it, the transcript never announces it. Additive.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ambient: bool,
    /// The model serving a subagent lane (claude `local_agent`), once the
    /// driver has seen it. Additive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The tool_use that launched this task (claude `task_started
    /// .tool_use_id`) — driver-internal card binding, never on the wire:
    /// it rides the task identity through the live set and the departed
    /// buffer so the close can land a final line on the launching card.
    #[serde(skip)]
    pub tool_use_id: Option<String>,
}

/// One workflow agent's progress (a `BackgroundTask::agents` member).
/// Deliberately excludes the wire's per-tick fields (tokens-while-running,
/// lastProgressAt): every field here changes only on a state transition, so
/// `PartialEq` gating keeps the journal quiet between them.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkflowAgent {
    /// The workflow's own 1-based agent number, verbatim.
    pub index: u64,
    /// The agent's display label (the script's `label` or prompt head).
    pub label: String,
    /// The wire's state word verbatim (`start`, `done`, …) — rendered
    /// generically, never remapped.
    pub state: String,
    /// Head of the agent's final text, once done.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_preview: Option<String>,
}

/// A background task leaving the set with a verdict.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct BackgroundTaskClose {
    pub id: String,
    pub description: String,
    /// completed | failed | stopped — the task_notification verdict,
    /// verbatim.
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// File holding the task's full output, when the agent reports one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_file: Option<String>,
    /// The task was a watch (`BackgroundTask.monitor`) — its end is a watch
    /// ending, not a job finishing. Additive.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub monitor: bool,
}

/// A pending self-paced wakeup (claude `ScheduleWakeup`). Claude keeps at
/// most one: a new call replaces it, `{stop: true}` cancels it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScheduledWakeup {
    /// When it fires (the result's `scheduledFor`: Claude rounds the delay
    /// up to the next minute, so this, not `delaySeconds`, is the truth).
    pub at_ms: u64,
    /// When it was scheduled — the countdown's full span.
    pub scheduled_at_ms: u64,
    /// The agent's own reason, capped at [`SCHEDULE_TEXT_MAX`].
    pub reason: String,
    /// What the wakeup will send, capped at [`SCHEDULE_TEXT_MAX`].
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prompt: String,
}

/// One session job (claude `CronCreate`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScheduledJob {
    /// The agent's own id — what `CronDelete` takes.
    pub id: String,
    /// The cron expression, verbatim (local time on the agent's host).
    pub cron: String,
    /// The agent's own words for the schedule (`humanSchedule`, "Every 10
    /// minutes"); empty when it gave none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub schedule: String,
    /// What each run sends, capped at [`SCHEDULE_TEXT_MAX`].
    pub prompt: String,
    pub recurring: bool,
    /// The next run, when known (the agent's `nextFireAt`, then advanced by
    /// the driver after each run, keeping the agent's jitter).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_at_ms: Option<u64>,
    /// When the driver first saw it.
    pub created_at_ms: u64,
    /// When a recurring job ends, where the agent said how long it lasts:
    /// claude 2.1.330's `CronCreate` result carries `maxAgeMs` (30 days).
    /// Absent on an older CLI and on a job first seen in a listing, which
    /// names no lifetime: such a job ends 7 days after `created_at_ms`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<u64>,
}

/// A goal as it stands (`AgentEvent::Goal.goal`).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct GoalState {
    /// The condition or objective, capped at [`GOAL_TEXT_MAX`].
    pub objective: String,
    /// The agent's own status word, verbatim — codex `active` | `paused` |
    /// `blocked` | `usageLimited` | `budgetLimited` | `complete`; claude
    /// `active` (its goal has no other live state).
    pub status: String,
    /// Epoch ms the goal was set.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub set_at_ms: u64,
    /// Claude: checks so far — what Claude itself calls "N turns".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turns: Option<u32>,
    /// Claude: the last check's reason it is not met yet, capped at
    /// [`GOAL_REASON_MAX`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_check: Option<String>,
    /// Codex: tokens spent on the goal so far.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_used: Option<u64>,
    /// Codex: the budget the goal stops at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_budget: Option<u64>,
    /// Codex: time spent on the goal so far.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_used_secs: Option<u64>,
}

/// How a goal ended (`AgentEvent::Goal.ended`).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct GoalEnd {
    /// `achieved` | `failed` | `cleared`.
    pub outcome: String,
    /// The goal that ended, capped at [`GOAL_TEXT_MAX`].
    pub objective: String,
    /// The final check's reason (claude), capped at [`GOAL_REASON_MAX`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turns: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<u64>,
}

/// Final delivery state of a queued user message.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UserMessageState {
    /// The agent read it: it joined the running turn at a step boundary, or
    /// opened the next turn (claude: the CLI's `command_lifecycle` `started`;
    /// codex: the steered `userMessage` item, or the turn it opened).
    Sent,
    /// The agent never saw it (the driver died with a held queue, or a codex
    /// steer failed for good).
    Dropped,
    /// The user pulled it back before the agent consumed it (the `CancelQueued`
    /// command, honored only while the message is still queued). A cancelled
    /// message never happened: clients REMOVE the bubble entirely — from both
    /// the pending stack and the transcript — and replay agrees (the journaled
    /// `UserMessage{queued}` + this update fold to nothing). APPENDED last so
    /// pre-upgrade clients that don't know the variant still deserialize every
    /// other update.
    Cancelled,
}

/// Commands a client sends into a chat session (WS frames deserialize
/// straight into this).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentCommand {
    Send {
        blocks: Vec<ContentBlock>,
    },
    Permission {
        request_id: String,
        option_id: String,
        /// Where an "always allow" rule is saved (claude destinations:
        /// localSettings / userSettings / projectSettings / session).
        /// None = the agent's suggested default.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        destination: Option<String>,
        /// Free text riding the decision. On a deny: the user's reason
        /// (claude: appended to the deny message with interrupt:false;
        /// codex: steered into the running turn after the decline). On a
        /// plan approval: comments (claude: updatedInput.userFeedback/
        /// userComments). Empty/None = the bare decision.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        feedback: Option<String>,
    },
    Elicitation {
        request_id: String,
        action: crate::elicitation::ElicitationAction,
        #[serde(default)]
        content: Value,
    },
    Interrupt,
    SetMode {
        mode_id: String,
    },
    SetModel {
        model_id: String,
    },
    /// Reasoning-effort selection (codex: updates thread settings, with the
    /// next `turn/start` as a compatibility fallback; drivers without an
    /// effort concept ignore it).
    SetEffort {
        effort_id: String,
    },
    /// Extended-thinking toggle (claude: set_max_thinking_tokens 31999/0).
    SetThinking {
        enabled: bool,
    },
    /// Session ultracode toggle (claude apply_flag_settings {ultracode}) —
    /// xhigh effort + standing dynamic-workflow orchestration.
    SetUltracode {
        enabled: bool,
    },
    /// Session auto-compact toggle, always the user's pick (claude
    /// apply_flag_settings {autoCompactEnabled}: the session's flag layer,
    /// never a settings file; a reopen carries the pick in the generated
    /// `--settings` file instead). Codex has no switch and does not
    /// advertise it.
    SetAutoCompact {
        enabled: bool,
    },
    /// Answer a QuestionRequest: question id → chosen labels (free text
    /// rides as a label).
    Answer {
        request_id: String,
        answers: HashMap<String, Vec<String>>,
    },
    /// Ask the agent for account usage (claude get_usage -> UsageReport).
    GetUsage,
    /// Compact the conversation context (codex thread/compact/start; the
    /// compaction runs as its own turn whose contextCompaction item lands
    /// the "context compacted" notice). Claude compacts via its own
    /// `/compact` slash command — the composer sends that as prompt text,
    /// so this command is a documented no-op there.
    Compact,
    /// Checkpoint rewind (claude rewind_files). Dry-run answers with a
    /// `RewindResult` report; apply restores the files on disk. The
    /// conversation-side fork (--fork-session) is a server concern.
    Rewind {
        user_message_id: String,
        #[serde(default)]
        dry_run: bool,
    },
    /// Move a running tool call to the background (claude background_tasks,
    /// the TUI's Ctrl-B).
    BackgroundTool {
        tool_call_id: String,
        /// The daemon freed the main thread so it reads a message from
        /// another agent now (agent communication): its notice says so, and
        /// a call that finished first (a benign race) says nothing.
        /// Additive: absent from the UI's own Ctrl-B.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        for_message: bool,
    },
    /// Stop a running task — a subagent row id or a background task's
    /// native key (claude stop_task, generic over its task registry).
    StopTask {
        task_id: String,
    },
    /// Ask for the MCP server inventory (-> McpServers).
    GetMcp,
    /// Enable/disable an MCP server for this session (claude mcp_toggle).
    SetMcpEnabled {
        server: String,
        enabled: bool,
    },
    /// Reconnect a failed MCP server (claude mcp_reconnect).
    ReconnectMcp {
        server: String,
    },
    /// Pull back a still-queued user message before the agent reads it
    /// (`id` = the queued `UserMessage.id`). Honored only while the message is
    /// genuinely waiting: claude withdraws it from the CLI's queue
    /// (`cancel_async_message`), codex removes it from its next-run FIFO, and
    /// both emit `UserMessageUpdate{Cancelled}`. A message the agent already
    /// holds for its next step (a codex steer) or has read can't be un-said:
    /// the driver answers with a `Notice` instead. APPENDED last: strictly
    /// additive, so a pre-upgrade client that never sends it is unaffected.
    CancelQueued {
        id: String,
    },
    /// Promote one queued Codex follow-up into the currently running turn.
    /// The Codex driver maps this to `turn/steer`; if the run ended before
    /// the command arrived, the selected message opens the next turn instead.
    /// Claude has no separate queue-vs-steer control and ignores this command.
    /// Kept for older clients: the UI now offers `SendNow`, and a plain mid-
    /// turn `Send` already steers. APPENDED last so existing command tags and
    /// clients remain untouched.
    SteerQueued {
        id: String,
    },
    /// Turn the agent's Remote Control bridge on or off for this session
    /// (claude: the `remote_control` control request; codex: a Notice — its
    /// bridge is daemon-level and has no per-session RPC). `name` is the
    /// display name to register under (claude `name`); the driver picks a
    /// default when absent. Answered by `RemoteControl` events. APPENDED
    /// last: additive for pre-upgrade clients.
    SetRemoteControl {
        enabled: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// `Send`, but held until the running turn ends instead of being read at
    /// the agent's next step (claude: `priority:"later"`; codex: the
    /// next-run FIFO). Idle, it is an ordinary send. APPENDED last: additive.
    SendAfterTurn {
        blocks: Vec<ContentBlock>,
    },
    /// Deliver a queued message now (`id` = its `UserMessage.id`): end the
    /// running turn so it — and every other message still waiting — is read
    /// at once. Both drivers interrupt the turn; the waiting messages then
    /// open the next turn together. A no-op once the message was read.
    /// APPENDED last: additive.
    SendNow {
        id: String,
    },
    /// Join the RUNNING turn at the agent's next step, or not at all: never
    /// opens a turn, and a message that misses its turn is never re-driven
    /// into the next one. `id` is the caller-minted delivery key (a uuid):
    /// its `UserMessage` echo (queued) and the `UserMessageUpdate` that
    /// settles it — `Sent` when read, `Dropped` when it missed or no turn
    /// was running — carry it. Codex steers; Claude answers `Dropped` at
    /// once (its queue runs a missed message as the next turn, so the daemon
    /// reaches a Claude session through hooks instead). The daemon's agent
    /// messages use it — a message must not start a turn the user's wake
    /// policy didn't allow. APPENDED last: additive.
    SendIfRunning {
        id: String,
        blocks: Vec<ContentBlock>,
    },
    /// Set the session's goal, replacing any goal there is (codex
    /// `thread/goal/clear` then `thread/goal/set`). `token_budget` stops the
    /// goal at that many tokens. Claude sets goals by its own `/goal`
    /// command, sent as a message. APPENDED last: additive.
    SetGoal {
        objective: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token_budget: Option<u64>,
    },
    /// Pause the goal: no new turn starts toward it (codex `status: paused`).
    PauseGoal,
    /// Resume a paused or stopped goal (codex `status: active`, which starts
    /// a turn at once).
    ResumeGoal,
    /// Drop the goal (codex `thread/goal/clear`); a running turn finishes.
    ClearGoal,
}

/// A client command exceeded one of the daemon's bounded-ingress budgets.
/// Kept separate from driver availability errors so transports can report a
/// precise one-command refusal without terminating a healthy agent session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandValidationError {
    message: String,
}

impl CommandValidationError {
    fn limit(field: &str, actual: usize, max: usize) -> Self {
        Self {
            message: format!("{field} exceeds {max} byte/item limit (got {actual})"),
        }
    }
}

impl fmt::Display for CommandValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CommandValidationError {}

fn check_command_len(field: &str, actual: usize, max: usize) -> Result<(), CommandValidationError> {
    if actual > max {
        Err(CommandValidationError::limit(field, actual, max))
    } else {
        Ok(())
    }
}

/// What a command does to a session whose process was stopped for being
/// idle ([`AgentCommand::while_asleep`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhileAsleep {
    /// It needs the agent: held, and a process is started for it.
    Wake,
    /// The thinking switch: held for the next process without starting
    /// one. A client sends it by itself whenever it connects, and that must
    /// not wake every sleeping chat a window shows.
    Hold,
    /// It answers or steers something only a running process has.
    Drop,
}

impl AgentCommand {
    /// See [`WhileAsleep`]. Exhaustive on purpose: a new command decides.
    pub fn while_asleep(&self) -> WhileAsleep {
        match self {
            Self::Send { .. }
            | Self::SendAfterTurn { .. }
            | Self::GetUsage
            | Self::Compact
            | Self::Rewind { .. }
            | Self::GetMcp
            | Self::ReconnectMcp { .. }
            | Self::SetRemoteControl { .. }
            | Self::SetGoal { .. }
            | Self::PauseGoal
            | Self::ResumeGoal
            | Self::ClearGoal
            // A pick the user made in the header: its chip follows the
            // agent's acknowledgement, so it must not wait for a message.
            | Self::SetMode { .. }
            | Self::SetModel { .. }
            | Self::SetEffort { .. }
            | Self::SetUltracode { .. }
            | Self::SetAutoCompact { .. }
            | Self::SetMcpEnabled { .. } => WhileAsleep::Wake,
            Self::SetThinking { .. } => WhileAsleep::Hold,
            Self::Permission { .. }
            | Self::Elicitation { .. }
            | Self::Interrupt
            | Self::Answer { .. }
            | Self::BackgroundTool { .. }
            | Self::StopTask { .. }
            | Self::CancelQueued { .. }
            | Self::SteerQueued { .. }
            | Self::SendNow { .. }
            | Self::SendIfRunning { .. } => WhileAsleep::Drop,
        }
    }

    /// Whether `other` sets the same thing as this setting command, so the
    /// later one replaces the earlier.
    pub fn same_setting(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::SetMcpEnabled { server: a, .. }, Self::SetMcpEnabled { server: b, .. }) => {
                a == b
            }
            _ => std::mem::discriminant(self) == std::mem::discriminant(other),
        }
    }

    /// Drop a send's blocks that carry nothing for the agent: whitespace-only
    /// text and images without data. An agent reads an empty block as a
    /// message that "came through empty", so no client's leftover may reach
    /// one. Runs before [`Self::validate_ingress`], which then refuses a send
    /// with nothing left.
    pub fn strip_empty_blocks(&mut self) {
        if let Some(blocks) = self.send_blocks_mut() {
            blocks.retain(ContentBlock::has_content);
        }
    }

    /// Validate every client-controlled collection and string before this
    /// command enters the driver's bounded channel. WebSocket framing has its
    /// own earlier byte ceiling; this remains authoritative for programmatic
    /// callers such as the workspace Mastermind MCP.
    pub fn validate_ingress(&self) -> Result<(), CommandValidationError> {
        if let Self::SendIfRunning { id, .. } = self {
            check_command_len("send id", id.len(), COMMAND_ID_MAX)?;
        }
        match self {
            Self::Send { blocks }
            | Self::SendAfterTurn { blocks }
            | Self::SendIfRunning { blocks, .. } => {
                check_command_len("send blocks", blocks.len(), COMMAND_BLOCKS_MAX)?;
                if !blocks.iter().any(ContentBlock::has_content) {
                    return Err(CommandValidationError {
                        message: "a send needs text or an image".into(),
                    });
                }
                let mut images = 0usize;
                let mut skills = 0usize;
                let mut text_total = 0usize;
                let mut image_total = 0usize;
                for block in blocks {
                    match block {
                        ContentBlock::Text { text } => {
                            check_command_len("text block", text.len(), COMMAND_TEXT_BLOCK_MAX)?;
                            text_total = text_total.saturating_add(text.len());
                        }
                        ContentBlock::Image {
                            media_type,
                            data,
                            path,
                        } => {
                            images = images.saturating_add(1);
                            if let Some(path) = path {
                                check_command_len("image path", path.len(), COMMAND_PATH_MAX)?;
                            }
                            check_command_len(
                                "image media_type",
                                media_type.len(),
                                COMMAND_MEDIA_TYPE_MAX,
                            )?;
                            check_command_len(
                                "image base64",
                                data.len(),
                                COMMAND_IMAGE_BASE64_MAX,
                            )?;
                            image_total = image_total.saturating_add(data.len());
                        }
                        ContentBlock::Skill { name, path } => {
                            skills = skills.saturating_add(1);
                            check_command_len("skill name", name.len(), SLASH_NAME_MAX)?;
                            check_command_len("skill path", path.len(), SKILL_PATH_MAX)?;
                        }
                    }
                }
                check_command_len("send images", images, COMMAND_IMAGES_MAX)?;
                check_command_len("send skills", skills, COMMAND_SKILLS_MAX)?;
                check_command_len("send text", text_total, COMMAND_TEXT_TOTAL_MAX)?;
                check_command_len(
                    "send image base64",
                    image_total,
                    COMMAND_IMAGE_BASE64_TOTAL_MAX,
                )?;
            }
            Self::Permission {
                request_id,
                option_id,
                destination,
                feedback,
            } => {
                check_command_len("request_id", request_id.len(), COMMAND_ID_MAX)?;
                check_command_len("option_id", option_id.len(), COMMAND_SELECTOR_MAX)?;
                if let Some(destination) = destination {
                    check_command_len(
                        "permission destination",
                        destination.len(),
                        COMMAND_DESTINATION_MAX,
                    )?;
                }
                if let Some(feedback) = feedback {
                    check_command_len("permission feedback", feedback.len(), COMMAND_FEEDBACK_MAX)?;
                }
            }
            Self::Elicitation {
                request_id,
                content,
                ..
            } => {
                check_command_len("request_id", request_id.len(), COMMAND_ID_MAX)?;
                check_command_len(
                    "MCP form data",
                    serde_json::to_vec(content).map_or(usize::MAX, |v| v.len()),
                    crate::elicitation::ELICITATION_BYTES,
                )?;
            }
            Self::SetMode { mode_id } => {
                check_command_len("mode_id", mode_id.len(), COMMAND_SELECTOR_MAX)?;
            }
            Self::SetModel { model_id } => {
                check_command_len("model_id", model_id.len(), COMMAND_SELECTOR_MAX)?;
            }
            Self::SetEffort { effort_id } => {
                check_command_len("effort_id", effort_id.len(), COMMAND_SELECTOR_MAX)?;
            }
            Self::Answer {
                request_id,
                answers,
            } => {
                check_command_len("request_id", request_id.len(), COMMAND_ID_MAX)?;
                check_command_len(
                    "answer questions",
                    answers.len(),
                    COMMAND_ANSWER_QUESTIONS_MAX,
                )?;
                let mut answer_total = 0usize;
                for (question_id, choices) in answers {
                    check_command_len("question id", question_id.len(), COMMAND_ID_MAX)?;
                    check_command_len("answer choices", choices.len(), COMMAND_ANSWER_CHOICES_MAX)?;
                    for choice in choices {
                        check_command_len("answer value", choice.len(), COMMAND_ANSWER_VALUE_MAX)?;
                        answer_total = answer_total.saturating_add(choice.len());
                    }
                }
                check_command_len("answer text", answer_total, COMMAND_ANSWER_TOTAL_MAX)?;
            }
            Self::Rewind {
                user_message_id, ..
            } => {
                check_command_len("user_message_id", user_message_id.len(), COMMAND_ID_MAX)?;
            }
            Self::BackgroundTool { tool_call_id, .. } => {
                check_command_len("tool_call_id", tool_call_id.len(), COMMAND_ID_MAX)?;
            }
            Self::StopTask { task_id } => {
                check_command_len("task_id", task_id.len(), COMMAND_ID_MAX)?;
            }
            Self::SetMcpEnabled { server, .. } | Self::ReconnectMcp { server } => {
                check_command_len("MCP server", server.len(), COMMAND_MCP_SERVER_MAX)?;
            }
            Self::CancelQueued { id } | Self::SteerQueued { id } | Self::SendNow { id } => {
                check_command_len("queued message id", id.len(), COMMAND_ID_MAX)?;
            }
            Self::SetRemoteControl { name, .. } => {
                if let Some(name) = name {
                    check_command_len("remote control name", name.len(), COMMAND_SELECTOR_MAX)?;
                }
            }
            Self::SetGoal { objective, .. } => {
                if objective.trim().is_empty() {
                    return Err(CommandValidationError {
                        message: "a goal needs an objective".into(),
                    });
                }
                check_command_len("goal objective", objective.len(), GOAL_TEXT_MAX)?;
            }
            Self::Interrupt
            | Self::SetThinking { .. }
            | Self::SetUltracode { .. }
            | Self::SetAutoCompact { .. }
            | Self::GetUsage
            | Self::Compact
            | Self::GetMcp
            | Self::PauseGoal
            | Self::ResumeGoal
            | Self::ClearGoal => {}
        }
        Ok(())
    }

    /// The content of a send, whichever way it is delivered.
    pub fn send_blocks(&self) -> Option<&Vec<ContentBlock>> {
        match self {
            Self::Send { blocks }
            | Self::SendAfterTurn { blocks }
            | Self::SendIfRunning { blocks, .. } => Some(blocks),
            _ => None,
        }
    }

    /// The caller-minted delivery key of a send that carries one
    /// ([`Self::SendIfRunning`]); other sends get theirs from the driver.
    pub fn send_id(&self) -> Option<&str> {
        match self {
            Self::SendIfRunning { id, .. } => Some(id),
            _ => None,
        }
    }

    /// [`Self::send_blocks`], mutably (the daemon saves image copies into it).
    pub fn send_blocks_mut(&mut self) -> Option<&mut Vec<ContentBlock>> {
        match self {
            Self::Send { blocks }
            | Self::SendAfterTurn { blocks }
            | Self::SendIfRunning { blocks, .. } => Some(blocks),
            _ => None,
        }
    }

    /// Heap bytes this command can leave resident while waiting for the agent
    /// to consume it. Only sends retain bulk payloads; the other variants are
    /// independently leaf-capped and live only in the bounded command channel.
    pub fn retained_send_bytes(&self) -> Option<usize> {
        let blocks = self.send_blocks()?;
        let mut bytes = std::mem::size_of_val(blocks.as_slice());
        for block in blocks {
            bytes = bytes.saturating_add(match block {
                ContentBlock::Text { text } => text.len(),
                ContentBlock::Image {
                    media_type,
                    data,
                    path,
                } => media_type
                    .len()
                    .saturating_add(data.len())
                    .saturating_add(path.as_ref().map_or(0, String::len)),
                ContentBlock::Skill { name, path } => name.len().saturating_add(path.len()),
            });
        }
        Some(bytes)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UsageWindow {
    pub label: String,
    /// 0-100 (the get_usage scale; the streamed rate_limit_event uses 0-1).
    pub utilization: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text {
        text: String,
    },
    /// Base64 payload, already client-side downscaled/capped; the journal
    /// stores a placeholder, never the bytes.
    Image {
        media_type: String,
        data: String,
        /// Where the daemon saved a copy of this image on the session's host
        /// (its uploads landing pad), so the echoed `UserMessage` can show the
        /// picture after replay. Display metadata only: drivers never hand it
        /// to the agent, and the daemon's WebSocket ingress replaces whatever
        /// a client put here with its own save (or nothing).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    /// Codex `skills/list` selection. The text block retains the user's
    /// visible `/skill-name` token; this companion block is the app-server's
    /// native invocation signal.
    Skill {
        name: String,
        path: String,
    },
}

impl ContentBlock {
    /// Whether the block carries anything for the agent: non-blank text, an
    /// image with data, or a skill invocation.
    pub fn has_content(&self) -> bool {
        match self {
            Self::Text { text } => !text.trim().is_empty(),
            Self::Image { data, .. } => !data.is_empty(),
            Self::Skill { name, .. } => !name.is_empty(),
        }
    }
}

/// The text of a user message: its text blocks joined, non-text blocks dropped —
/// the prompt string both drivers hand their child. Shared so the two `Send`
/// handlers can't drift.
pub fn blocks_text(blocks: &[ContentBlock]) -> String {
    blocks
        .iter()
        .filter_map(|b| match b {
            ContentBlock::Text { text } if !text.trim().is_empty() => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The saved copies of a send's images, in order — what the `UserMessage`
/// echo carries as `attachment_paths`. Shared so the two `Send` handlers
/// can't drift.
pub fn image_paths(blocks: &[ContentBlock]) -> Vec<String> {
    blocks
        .iter()
        .filter_map(|b| match b {
            ContentBlock::Image { path, .. } => path.clone(),
            _ => None,
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionUi {
    Chat,
    Term,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CompactionPhase {
    Started,
    Completed,
    Failed,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CompactionTrigger {
    /// The agent compacted on its own as the context filled.
    Auto,
    /// The user asked (/compact, the usage meter's Compact).
    Manual,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModeInfo {
    pub id: String,
    pub label: String,
}

/// One model in the agent's own catalog, with its effort menu when the
/// agent scopes efforts per model (claude initialize.models
/// supportedEffortLevels; codex supportedReasoningEfforts).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelInfo {
    pub id: String,
    pub label: String,
    /// One-line blurb ("Opus 4.8 with 1M context · Best for…").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The runtime model id this picker value resolves to (claude reports
    /// `resolvedModel` distinct from `value`; the current-model highlight
    /// matches on either).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
}

/// One question in a QuestionRequest (ACP-ish: id + prompt + options).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Question {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub header: String,
    pub question: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<QuestionOption>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub multi_select: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct QuestionOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

/// Parse the `options` array of a driver's raw question value into normalized
/// [`QuestionOption`]s. Shared by both question mappers (claude
/// `AskUserQuestion`, codex `item/tool/requestUserInput`) — the option shape is
/// identical even though the enclosing `Question` fields differ.
pub fn question_options(q: &Value) -> Vec<QuestionOption> {
    q["options"]
        .as_array()
        .map(|opts| {
            opts.iter()
                .filter_map(|o| {
                    Some(QuestionOption {
                        label: o["label"].as_str()?.to_string(),
                        description: o["description"].as_str().unwrap_or_default().to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// One MCP server row in the /mcp panel.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpServerInfo {
    pub name: String,
    /// connected | failed | pending | disabled | needs-auth (agent's words).
    pub status: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub tools: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Bound a composer catalog at construction: at most [`SLASH_COMMANDS_CAP`]
/// rows and [`SLASH_CATALOG_BUDGET`] serialized bytes, keeping the agent's
/// own order. Rows are dropped whole from the end; a cut name or path would
/// invoke something else.
pub fn cap_slash_catalog(rows: impl IntoIterator<Item = SlashCommand>) -> Vec<SlashCommand> {
    let mut kept = Vec::new();
    let mut bytes = 0usize;
    for row in rows {
        if kept.len() == SLASH_COMMANDS_CAP {
            break;
        }
        // The serialized length, so a description full of characters JSON
        // escapes cannot pass the budget at six bytes each.
        let size = serde_json::to_string(&row).map_or(usize::MAX, |json| json.len() + 1);
        if size > SLASH_CATALOG_BUDGET.saturating_sub(bytes) {
            break;
        }
        bytes += size;
        kept.push(row);
    }
    kept
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SlashCommand {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Present for Codex `skills/list` rows. Additive on the daemon↔UI wire;
    /// Claude's own slash catalog leaves it absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_path: Option<String>,
}

/// ACP tool-kind taxonomy; drivers map their native tool names into this so
/// the UI picks glyphs/renderers without knowing agent specifics.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    Read,
    Edit,
    Delete,
    Move,
    Search,
    Execute,
    Think,
    Fetch,
    /// A subagent (claude Task tool / task_* status frames).
    Agent,
    Other,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToolContent {
    Output {
        text: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        truncated: bool,
    },
    Diff {
        path: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        old_text: Option<String>,
        new_text: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        truncated: bool,
    },
    /// Codex-style per-turn aggregated changes (one card, many files).
    Batch { diffs: Vec<ToolContent> },
}

/// Bytes of an execute tool's `command` kept on the wire: head and tail,
/// so a pathological one-liner (a heredoc, an inlined script) stays bounded
/// while the paths it names up front and at the end survive.
pub const COMMAND_CAP: usize = 8 * 1024;

/// `cmd` within `COMMAND_CAP`: whole when it fits, else its head and tail
/// around an elision marker, cut on char boundaries.
pub fn clip_command(cmd: &str) -> String {
    if cmd.len() <= COMMAND_CAP {
        return cmd.to_string();
    }
    let half = COMMAND_CAP / 2;
    let mut head_end = half;
    while !cmd.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = cmd.len() - half;
    while !cmd.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    format!("{}\n…\n{}", &cmd[..head_end], &cmd[tail_start..])
}

/// One plan row. `content` is the display text every source fills (claude's
/// task `subject`, a TodoWrite `content`, a codex plan `step`); everything
/// below it is richness only claude's `Task*` family carries, so it is all
/// optional-and-omitted. That is what keeps older claude CLIs (TodoWrite) and
/// codex serializing byte-identically to before these fields existed.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlanEntry {
    pub content: String,
    pub status: PlanStatus,
    /// The agent's own task id ("1", "2", …) — the key `TaskUpdate` addresses
    /// and the id `blocked_by` refers to. Absent for TodoWrite/codex plans.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Present-continuous form ("Running tests") shown while in progress.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_form: Option<String>,
    /// What the task actually entails — the detail behind the subject.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Owning agent name, once claimed. The multi-agent "who has this" signal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// Ids of still-open tasks that must finish first. Orthogonal to `status`
    /// (a blocked task is still `Todo`) — the client derives its own glyph, so
    /// "not started" and "can't start" stop looking identical.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_by: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    #[default]
    Todo,
    InProgress,
    Done,
}

/// Mode id for launch-gated ACP no-prompt mode (`agy acp
/// --dangerously-skip-permissions`, `cursor-agent --force acp`). Distinct from
/// every native ACP mode id so the server knows when a pick crosses the
/// relaunch boundary.
pub const ACP_BYPASS_MODE: &str = "bypass-permissions";

/// Consistent display label for the no-prompt mode across every agent (#527).
pub const NO_PROMPT_MODE_LABEL: &str = "Full access";

/// Whether `mode_id` is a no-prompt / skip-permissions mode on any agent.
/// Such modes are kept per conversation (surviving resume, restart, and
/// relaunch) but never saved as a new-chat default in [`crate::journal::AgentPrefsStore`].
pub fn is_no_prompt_mode(mode_id: &str) -> bool {
    matches!(
        mode_id,
        "full-access" | "bypassPermissions" | "always-approve" | ACP_BYPASS_MODE
    )
}

/// One entry of [`AgentEvent::OpenItems`]: a `question` and the agent's
/// recommendation (`pick`), each one line. The rest is what the agent chose
/// to add, each omitted when empty: `why` what depends on the choice,
/// `because` why it recommends `pick`, `options` the other choices (at most
/// [`OPEN_ITEM_OPTIONS_CAP`], never `pick` itself). `raised_ms` is when the
/// daemon first saw this `id` in the chat's list; `updated_ms` when any of
/// its text last changed (equal to `raised_ms` until then). Both are daemon
/// stamps (epoch ms), never the agent's.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct OpenItem {
    pub id: String,
    pub question: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub why: String,
    pub pick: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub because: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<OpenOption>,
    pub raised_ms: u64,
    pub updated_ms: u64,
}

/// One alternative to an open item's `pick`: its `name` (one line, at most
/// [`OPEN_ITEM_OPTION_NAME_MAX`]) and, when the agent gave one, a `note` on
/// what choosing it would mean (at most [`OPEN_ITEM_OPTION_NOTE_MAX`]).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct OpenOption {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// One entry of [`AgentEvent::OpenItems`]'s `closed`: an item this event
/// settled. `decided` = the agent went with `pick` itself (it sent the item
/// with `state: "decided"`); `false` = the item left the list without a
/// decision (dropped: answered, or no longer mattering). `raised_ms` is the
/// standing item's when the id was open before, else the event's time.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClosedItem {
    pub id: String,
    pub question: String,
    pub pick: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub because: Option<String>,
    /// The item's other choices, as the card showed them; omitted when none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<OpenOption>,
    pub decided: bool,
    pub raised_ms: u64,
}

impl OpenItem {
    /// Same text, stamps aside: whether an update leaves `updated_ms` alone.
    pub fn same_text(&self, other: &OpenItem) -> bool {
        self.id == other.id
            && self.question == other.question
            && self.why == other.why
            && self.pick == other.pick
            && self.because == other.because
            && self.options == other.options
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PermissionOption {
    pub id: String,
    pub label: String,
    pub kind: PermissionOptionKind,
}

/// ACP permission-option taxonomy: claude allow/deny and codex
/// accept/acceptForSession/decline/cancel both map onto these four.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PermissionOptionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Usage {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub input_tokens: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub output_tokens: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub total_tokens: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub duration_ms: u64,
    /// Model context window size, when the agent reports it (codex does).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}
fn is_zero_u64(n: &u64) -> bool {
    *n == 0
}

/// v4-shaped uuid from process entropy; drivers mint these onto outbound
/// message frames (claude checkpoint keys, codex clientUserMessageId).
/// Only transcript-uniqueness matters.
pub fn fresh_uuid() -> String {
    use rand::Rng;
    let mut b = [0u8; 16];
    rand::rng().fill_bytes(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h =
        |r: std::ops::Range<usize>| -> String { b[r].iter().map(|x| format!("{x:02x}")).collect() };
    format!(
        "{}-{}-{}-{}-{}",
        h(0..4),
        h(4..6),
        h(6..8),
        h(8..10),
        h(10..16)
    )
}

/// Agents on Windows name files natively (`C:\x\y`); the wire carries one
/// path form (`chimaera_core::paths::wire_path`). Every path an event hands
/// the UI goes through here before it is journaled or answered: the live
/// pump (`ChatManager::absorb`), a seeded journal (`journal::seed_journal`),
/// an imported transcript and a subagent's conversation, so imported history
/// and live rows name a file the same way. A no-op off Windows, where a
/// backslash is an ordinary filename byte.
pub fn wire_paths(ev: &mut AgentEvent) {
    #[cfg(windows)]
    wire_paths_windows(ev);
    #[cfg(not(windows))]
    let _ = ev;
}

/// The Windows half of [`wire_paths`], compiled everywhere so its rules are
/// testable on any host.
pub fn wire_paths_windows(ev: &mut AgentEvent) {
    use chimaera_core::paths::wire_path_windows as wire;
    match ev {
        AgentEvent::ToolCall { locations, .. } => {
            for location in locations.iter_mut() {
                *location = wire(location);
            }
        }
        AgentEvent::ToolCallUpdate {
            content: Some(content),
            ..
        } => wire_content_paths(content),
        AgentEvent::RewindResult { files_changed, .. } => {
            for file in files_changed.iter_mut() {
                *file = wire(file);
            }
        }
        AgentEvent::BackgroundTasks { closed, .. } => {
            for close in closed.iter_mut() {
                if let Some(file) = close.output_file.as_mut() {
                    *file = wire(file);
                }
            }
        }
        _ => {}
    }
}

/// A diff's file, and every file of a Codex per-turn batch.
fn wire_content_paths(content: &mut ToolContent) {
    match content {
        ToolContent::Diff { path, .. } => *path = chimaera_core::paths::wire_path_windows(path),
        ToolContent::Batch { diffs } => diffs.iter_mut().for_each(wire_content_paths),
        _ => {}
    }
}

/// Head+tail truncation for stored tool output (the marks.rs philosophy:
/// the start explains what ran, the end holds the verdict). Returns the
/// capped text and whether truncation happened.
pub fn cap_output(text: &str) -> (String, bool) {
    cap_head_tail(text, TOOL_OUTPUT_HEAD, TOOL_OUTPUT_TAIL)
}

/// One-line label truncation with a plain ellipsis — for tool titles and
/// command previews, where the head/tail "[N bytes omitted]" marker of
/// [`cap_head_tail`] would be noise. Respects char boundaries.
/// Elapsed seconds in the client's ladder ("45s", "2m 03s", "1h 02m 03s") —
/// one spelling for both drivers' progress and finish lines.
pub fn fmt_elapsed_secs(s: u64) -> String {
    if s >= 3600 {
        format!("{}h {:02}m {:02}s", s / 3600, (s % 3600) / 60, s % 60)
    } else if s >= 60 {
        format!("{}m {:02}s", s / 60, s % 60)
    } else {
        format!("{s}s")
    }
}

/// A token count for a progress or finish line ("980 tokens", "12.3k
/// tokens", "2.3M tokens") — one spelling for both drivers, matching the
/// chat status line's turn tokens. The M step starts where the k form would
/// round to "1000.0k".
pub fn fmt_tokens(n: u64) -> String {
    if n >= 999_950 {
        format!("{:.1}M tokens", n as f64 / 1_000_000.0)
    } else if n >= 1000 {
        format!("{:.1}k tokens", n as f64 / 1000.0)
    } else {
        format!("{n} tokens")
    }
}

/// What a call to chimaera's agent-communication tools is about, for its
/// card title: ` → <to>` for `message_agent`, ` → <agent>` for `read_agent`
/// (one line, capped). Empty for every other tool — both drivers append it
/// to their own MCP title, so the transcript says who a message went to.
pub fn comms_title_suffix(server: &str, tool: &str, input: &serde_json::Value) -> String {
    if server != "chimaera" {
        return String::new();
    }
    let target = match tool {
        "message_agent" => input.get("to"),
        "read_agent" => input.get("agent").or_else(|| input.get("session")),
        _ => None,
    };
    match target.and_then(|t| t.as_str()) {
        Some(t) if !t.trim().is_empty() => {
            let line = t.split_whitespace().collect::<Vec<_>>().join(" ");
            format!(" → {}", truncate_label(&line, 80))
        }
        _ => String::new(),
    }
}

pub fn truncate_label(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    format!("{}…", &text[..floor_char_boundary(text, max)])
}

/// A step's text in [`plan_reanchor_note`].
pub const PLAN_NOTE_STEP_MAX: usize = 80;
/// The whole note: the oldest completed steps fold into one count line,
/// then the last steps are cut, until it fits.
pub const PLAN_NOTE_MAX: usize = 1500;

/// What an agent is told of its plan card right after its context was
/// compacted: a long chat's summary keeps no MCP tool state, and an agent
/// that lost its plan stopped updating the card. Each step with its tool
/// status word, so the agent can resend the list as it is, then `rule`, the
/// runtime's words for keeping it. `None` when no step is left to do.
pub fn plan_reanchor_note(entries: &[PlanEntry], rule: &str) -> Option<String> {
    if !entries.iter().any(|e| e.status != PlanStatus::Done) {
        return None;
    }
    let lines: Vec<String> = entries
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let status = match e.status {
                PlanStatus::Done => "completed",
                PlanStatus::InProgress => "in_progress",
                PlanStatus::Todo => "pending",
            };
            let content = e.content.split_whitespace().collect::<Vec<_>>().join(" ");
            format!(
                "{}. {status}: {}",
                i + 1,
                truncate_label(&content, PLAN_NOTE_STEP_MAX)
            )
        })
        .collect();
    let mut shown: Vec<usize> = (0..entries.len()).collect();
    let (mut folded, mut cut) = (0usize, 0usize);
    loop {
        let mut note = String::from(
            "Plan card (your context was just compacted; this is the card the user sees):\n",
        );
        if folded > 0 {
            note.push_str(&format!("({folded} completed steps not shown)\n"));
        }
        for &i in &shown {
            note.push_str(&lines[i]);
            note.push('\n');
        }
        if cut > 0 {
            note.push_str(&format!("({cut} more steps)\n"));
        }
        note.push_str(rule);
        if note.len() <= PLAN_NOTE_MAX || shown.len() <= 1 {
            return Some(note);
        }
        match shown
            .iter()
            .position(|&i| entries[i].status == PlanStatus::Done)
        {
            Some(at) => {
                shown.remove(at);
                folded += 1;
            }
            None => {
                shown.pop();
                cut += 1;
            }
        }
    }
}

/// Cap every string leaf of a permission/approval input preview so a giant
/// payload can't bloat the journaled/replayed event, THEN backstop the whole
/// value's serialized size ([`PREVIEW_TOTAL_BUDGET`]): leaf-capping bounds
/// each string but not the breadth of a wide array/object, which could still
/// overrun the journal cap and strand the approval. Structure is preserved
/// (the UI renders specific fields); only oversized leaves are
/// head/tail-truncated, and only a preview that is STILL too big after that
/// collapses to a `{_truncated, _omitted_bytes}` marker (the field-reading
/// renderers degrade to "nothing recognized" rather than break). Shared by
/// both drivers (the symmetry invariant): claude's Write/Edit inputs and
/// codex's MCP elicitation tool_params are the same attack surface.
pub fn cap_preview(value: &serde_json::Value) -> serde_json::Value {
    let capped = cap_preview_leaves(value);
    // Wide structures survive leaf-capping — bound the whole thing so a
    // preview can never be the reason a PermissionRequest exceeds the cap.
    let len = serde_json::to_vec(&capped).map(|v| v.len()).unwrap_or(0);
    if len > PREVIEW_TOTAL_BUDGET {
        return serde_json::json!({ "_truncated": true, "_omitted_bytes": len });
    }
    capped
}

fn cap_preview_leaves(value: &serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    match value {
        Value::String(s) => Value::String(cap_output(s).0),
        Value::Array(arr) => Value::Array(arr.iter().map(cap_preview_leaves).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), cap_preview_leaves(v)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// The lines that open and close the transcript inside a portable fork's
/// handoff (`portable_context`): one JSON row per line between them.
pub const FORK_TRANSCRIPT_BEGIN: &str = "BEGIN CHIMAERA FORK TRANSCRIPT JSONL\n";
pub const FORK_TRANSCRIPT_END: &str = "\nEND CHIMAERA FORK TRANSCRIPT JSONL";
/// The row standing where transcript rows were left out of a handoff.
pub const FORK_OMISSION_ROW: &str =
    r#"{"role":"omission","content":"middle transcript rows omitted from the model handoff"}"#;

/// Fit a portable fork handoff into `budget` bytes by leaving out whole
/// transcript rows. The oldest of the recent rows go first, down to half the
/// budget; then the opening rows after the first; then the rest of the
/// recent rows, oldest first; the first row last. So the newest rows keep
/// room however tight the budget is. Every kept row is whole, and one
/// omission row marks the gap. `None` when even the frame without any row
/// is over the budget.
pub fn fit_fork_context(context: &str, budget: usize) -> Option<std::borrow::Cow<'_, str>> {
    if context.len() <= budget {
        return Some(std::borrow::Cow::Borrowed(context));
    }
    let start = context.find(FORK_TRANSCRIPT_BEGIN)? + FORK_TRANSCRIPT_BEGIN.len();
    let end = start + context[start..].rfind(FORK_TRANSCRIPT_END)?;
    let (prefix, body, suffix) = (&context[..start], &context[start..end], &context[end..]);
    let mut rows: Vec<&str> = body.split('\n').collect();
    // The gap goes where the daemon already left one, else after the
    // opening row (the task the conversation started with).
    let gap = match rows.iter().position(|row| *row == FORK_OMISSION_ROW) {
        Some(index) => {
            rows.remove(index);
            index
        }
        None => rows.len().min(1),
    };
    // Each kept row costs its bytes and one newline beside the omission row.
    let mut size = prefix.len()
        + FORK_OMISSION_ROW.len()
        + suffix.len()
        + rows.iter().map(|row| row.len() + 1).sum::<usize>();
    let (mut head_end, mut tail_start) = (gap, gap);
    let mut tail_bytes: usize = rows[gap..].iter().map(|row| row.len() + 1).sum();
    let drop_tail = |size: &mut usize, tail_bytes: &mut usize, tail_start: &mut usize| {
        let cost = rows[*tail_start].len() + 1;
        *size -= cost;
        *tail_bytes -= cost;
        *tail_start += 1;
    };
    while size > budget && tail_bytes > budget / 2 && tail_start < rows.len() {
        drop_tail(&mut size, &mut tail_bytes, &mut tail_start);
    }
    while size > budget && head_end > 1 {
        head_end -= 1;
        size -= rows[head_end].len() + 1;
    }
    while size > budget && tail_start < rows.len() {
        drop_tail(&mut size, &mut tail_bytes, &mut tail_start);
    }
    while size > budget && head_end > 0 {
        head_end -= 1;
        size -= rows[head_end].len() + 1;
    }
    if size > budget {
        return None;
    }
    let mut out = String::with_capacity(size);
    out.push_str(prefix);
    for row in &rows[..head_end] {
        out.push_str(row);
        out.push('\n');
    }
    out.push_str(FORK_OMISSION_ROW);
    for row in &rows[tail_start..] {
        out.push('\n');
        out.push_str(row);
    }
    out.push_str(suffix);
    Some(std::borrow::Cow::Owned(out))
}

pub fn cap_head_tail(text: &str, head: usize, tail: usize) -> (String, bool) {
    if text.len() <= head + tail {
        return (text.to_string(), false);
    }
    let head_end = floor_char_boundary(text, head);
    let tail_start = ceil_char_boundary(text, text.len() - tail);
    let omitted = tail_start - head_end;
    (
        format!(
            "{}\n… [{} bytes omitted] …\n{}",
            &text[..head_end],
            omitted,
            &text[tail_start..]
        ),
        true,
    )
}

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn ceil_char_boundary(s: &str, mut idx: usize) -> usize {
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

/// Buffers streaming text deltas so seq numbers (and journal lines) land on
/// readable chunks instead of per-token spam. The pump flushes on size here
/// and on its own 100ms tick; a kind/turn switch flushes implicitly.
pub struct Coalescer {
    buf: String,
    turn_id: String,
    kind: ChunkKind,
    /// Paragraph-boundary bookkeeping, scoped PER TURN: which kinds have
    /// emitted text (`seen`) and which owe a deferred break (`pending`).
    /// `break_paragraph` only MARKS the boundary; `push` materializes the
    /// "\n\n" in front of the next non-empty text of that kind — so an empty
    /// block, an interrupted stream, or a turn switch never leaves a dangling
    /// separator, a scope's first block never opens with one, and consecutive
    /// boundaries collapse into one break. The scope resets itself whenever
    /// the pushed turn id changes, which is what makes the mechanism safe on
    /// drivers that open turns lazily or out-of-band.
    scope_turn: String,
    seen: [bool; 2],
    pending: [bool; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChunkKind {
    Message,
    Thought,
}

/// Flush-on-size threshold; keeps journal lines sparse without adding
/// visible latency (the timer flush covers the slow-stream case).
pub const COALESCE_BYTES: usize = 2 * 1024;
pub const COALESCE_INTERVAL_MS: u64 = 100;

impl Coalescer {
    pub fn new() -> Self {
        Self {
            buf: String::new(),
            turn_id: String::new(),
            kind: ChunkKind::Message,
            scope_turn: String::new(),
            seen: [false; 2],
            pending: [false; 2],
        }
    }

    const fn idx(kind: ChunkKind) -> usize {
        match kind {
            ChunkKind::Message => 0,
            ChunkKind::Thought => 1,
        }
    }

    fn enter_scope(&mut self, turn_id: &str) {
        if turn_id != self.scope_turn {
            self.scope_turn = turn_id.to_string();
            self.seen = [false; 2];
            self.pending = [false; 2];
        }
    }

    /// Mark that a block/item boundary owes a paragraph break: one assistant
    /// message routinely carries several text blocks whose separation lives
    /// in the boundary itself (the model never re-emits "\n\n" across it).
    /// The break is materialized by the next non-empty `push` of `kind` in
    /// this turn's scope — never before the scope's first text, never
    /// dangling if no text follows.
    pub fn break_paragraph(&mut self, turn_id: &str, kind: ChunkKind) {
        self.enter_scope(turn_id);
        self.pending[Self::idx(kind)] = true;
    }

    /// Start a fresh boundary scope mid-turn (a supersede: the replacement
    /// content owes nothing to prose the client is about to drop).
    pub fn reset_scope(&mut self) {
        self.seen = [false; 2];
        self.pending = [false; 2];
    }

    /// Add a delta. Returns an event to emit first when the buffered chunk
    /// must flush (kind/turn changed or the size threshold was crossed).
    pub fn push(&mut self, turn_id: &str, kind: ChunkKind, text: &str) -> Option<AgentEvent> {
        self.enter_scope(turn_id);
        let i = Self::idx(kind);
        let brk = !text.is_empty() && std::mem::take(&mut self.pending[i]) && self.seen[i];
        if !text.is_empty() {
            self.seen[i] = true;
        }
        let flushed = if !self.buf.is_empty() && (self.turn_id != turn_id || self.kind != kind) {
            self.flush()
        } else {
            None
        };
        self.turn_id = turn_id.to_string();
        self.kind = kind;
        if brk {
            self.buf.push_str("\n\n");
        }
        self.buf.push_str(text);
        if flushed.is_some() {
            return flushed;
        }
        if self.buf.len() >= COALESCE_BYTES {
            return self.flush();
        }
        None
    }

    /// Emit whatever is buffered (timer tick, block end, turn end).
    pub fn flush(&mut self) -> Option<AgentEvent> {
        if self.buf.is_empty() {
            return None;
        }
        let text = std::mem::take(&mut self.buf);
        let turn_id = self.turn_id.clone();
        Some(match self.kind {
            ChunkKind::Message => AgentEvent::MessageChunk { turn_id, text },
            ChunkKind::Thought => AgentEvent::ThoughtChunk { turn_id, text },
        })
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }
}

impl Default for Coalescer {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_counts_step_from_k_to_m() {
        assert_eq!(fmt_tokens(980), "980 tokens");
        assert_eq!(fmt_tokens(1000), "1.0k tokens");
        assert_eq!(fmt_tokens(12_345), "12.3k tokens");
        assert_eq!(fmt_tokens(999_949), "999.9k tokens");
        assert_eq!(fmt_tokens(999_950), "1.0M tokens");
        assert_eq!(fmt_tokens(2_334_950), "2.3M tokens");
    }

    /// The paragraph-boundary contract: `break_paragraph` MARKS, `push`
    /// materializes — never before the scope's first text, never dangling
    /// when no text follows, collapsed across consecutive boundaries, and
    /// reset whenever the turn changes (drivers open turns out-of-band).
    #[test]
    fn coalescer_paragraph_breaks_are_deferred_guarded_and_turn_scoped() {
        let mut c = Coalescer::new();
        // A boundary marked before any text is a no-op.
        c.break_paragraph("t1", ChunkKind::Message);
        assert!(c.push("t1", ChunkKind::Message, "one").is_none());
        // A later boundary materializes once, even when marked twice (an
        // empty block between two real ones).
        c.break_paragraph("t1", ChunkKind::Message);
        c.break_paragraph("t1", ChunkKind::Message);
        assert!(c.push("t1", ChunkKind::Message, "two").is_none());
        match c.flush() {
            Some(AgentEvent::MessageChunk { turn_id, text }) => {
                assert_eq!(turn_id, "t1");
                assert_eq!(text, "one\n\ntwo");
            }
            other => panic!("expected MessageChunk, got {other:?}"),
        }
        // A pending boundary with no following text never dangles…
        c.break_paragraph("t1", ChunkKind::Message);
        assert!(c.flush().is_none());
        // …and a turn switch starts a fresh scope: no inherited break, and
        // the kinds are independent within a scope.
        assert!(c.push("t2", ChunkKind::Message, "fresh").is_none());
        c.break_paragraph("t2", ChunkKind::Thought);
        assert!(c.push("t2", ChunkKind::Thought, "first thought").is_some()); // kind switch flushes "fresh"
        match c.flush() {
            Some(AgentEvent::ThoughtChunk { turn_id, text }) => {
                assert_eq!(turn_id, "t2");
                assert_eq!(text, "first thought"); // no break before a kind's first text
            }
            other => panic!("expected ThoughtChunk, got {other:?}"),
        }
    }

    #[test]
    fn clip_command_keeps_head_and_tail_on_char_boundaries() {
        assert_eq!(clip_command("ls -la"), "ls -la");
        // A multi-byte char straddles both cut points: neither is split.
        let long = "é".repeat(COMMAND_CAP);
        let clipped = clip_command(&long);
        assert!(clipped.starts_with("éé") && clipped.ends_with("éé"));
        assert!(clipped.contains("\n…\n"));
        assert!(clipped.len() <= COMMAND_CAP + "\n…\n".len());
        let ascii = format!("{}{}", "a".repeat(COMMAND_CAP), "z".repeat(10));
        let clipped = clip_command(&ascii);
        assert!(clipped.starts_with("aaaa") && clipped.ends_with("zzzz"));
    }

    #[test]
    fn event_serde_round_trips_with_stable_tags() {
        let ev = AgentEvent::ToolCall {
            id: "t1".into(),
            kind: ToolKind::Execute,
            title: "cargo test".into(),
            locations: vec![],
            status: ToolStatus::InProgress,
            cross_turn: false,
            command: None,
        };
        let json = serde_json::to_value(&ev).unwrap();
        assert_eq!(json["type"], "tool_call");
        assert_eq!(json["kind"], "execute");
        assert_eq!(json["status"], "in_progress");
        assert!(
            json.get("cross_turn").is_none(),
            "the additive false default stays off old wire shapes"
        );
        assert!(
            json.get("command").is_none(),
            "no command, no key — old wire shapes are byte-identical"
        );
        let back: AgentEvent = serde_json::from_value(json).unwrap();
        assert_eq!(back, ev);

        let detached = AgentEvent::ToolCall {
            id: "agent:child".into(),
            kind: ToolKind::Agent,
            title: "Agent: child".into(),
            locations: vec![],
            status: ToolStatus::InProgress,
            cross_turn: true,
            command: None,
        };
        assert_eq!(serde_json::to_value(&detached).unwrap()["cross_turn"], true);
    }

    #[test]
    fn saved_image_paths_are_additive_on_both_wire_directions() {
        // An old client's image block (no path) still deserializes, and a
        // pathless block serializes exactly as before.
        let cmd: AgentCommand = serde_json::from_str(
            r#"{"type":"send","blocks":[{"type":"image","media_type":"image/png","data":"QUJD"}]}"#,
        )
        .unwrap();
        let AgentCommand::Send { blocks } = &cmd else {
            panic!("expected Send, got {cmd:?}");
        };
        assert_eq!(
            blocks[0],
            ContentBlock::Image {
                media_type: "image/png".into(),
                data: "QUJD".into(),
                path: None,
            }
        );
        assert!(serde_json::to_value(&blocks[0])
            .unwrap()
            .get("path")
            .is_none());

        // An old journal's user message replays with no paths, and a message
        // without them keeps its old shape.
        let old: AgentEvent =
            serde_json::from_str(r#"{"type":"user_message","text":"hi","attachments":1}"#).unwrap();
        let AgentEvent::UserMessage {
            attachment_paths, ..
        } = &old
        else {
            panic!("expected UserMessage, got {old:?}");
        };
        assert!(attachment_paths.is_empty());
        assert!(serde_json::to_value(&old)
            .unwrap()
            .get("attachment_paths")
            .is_none());

        let with = AgentEvent::UserMessage {
            text: "hi".into(),
            attachments: 1,
            attachment_paths: vec!["/u/image-1.png".into()],
            id: None,
            queued: false,
            after_turn: false,
            origin: None,
        };
        let json = serde_json::to_value(&with).unwrap();
        assert_eq!(
            json["attachment_paths"],
            serde_json::json!(["/u/image-1.png"])
        );
        assert_eq!(serde_json::from_value::<AgentEvent>(json).unwrap(), with);
    }

    #[test]
    fn image_path_counts_against_the_ingress_budget() {
        let cmd = AgentCommand::Send {
            blocks: vec![ContentBlock::Image {
                media_type: "image/png".into(),
                data: "QUJD".into(),
                path: Some("p".repeat(COMMAND_PATH_MAX + 1)),
            }],
        };
        assert!(cmd.validate_ingress().is_err());
    }

    #[test]
    fn command_deserializes_from_ws_frame_shape() {
        // The optional fields are strictly additive: an old client's bare
        // frame must keep deserializing (the wire is a public contract).
        let cmd: AgentCommand = serde_json::from_str(
            r#"{"type":"permission","request_id":"r1","option_id":"allow_once"}"#,
        )
        .unwrap();
        assert_eq!(
            cmd,
            AgentCommand::Permission {
                request_id: "r1".into(),
                option_id: "allow_once".into(),
                destination: None,
                feedback: None,
            }
        );

        let cmd: AgentCommand = serde_json::from_str(
            r#"{"type":"permission","request_id":"r1","option_id":"reject_once","feedback":"use rg"}"#,
        )
        .unwrap();
        assert_eq!(
            cmd,
            AgentCommand::Permission {
                request_id: "r1".into(),
                option_id: "reject_once".into(),
                destination: None,
                feedback: Some("use rg".into()),
            }
        );

        assert!(
            serde_json::from_str::<AgentCommand>(r#"{"type":"prime_fork","blocks":[]}"#).is_err(),
            "removed internal commands must not become callable from the public WS wire"
        );
    }

    /// A blank text block or an image without data never reaches an agent:
    /// ingress strips them, and a send left with nothing is refused.
    #[test]
    fn blank_send_blocks_are_stripped_and_an_empty_send_refused() {
        let image = |data: &str| ContentBlock::Image {
            media_type: "image/png".into(),
            data: data.into(),
            path: None,
        };
        let mut cmd = AgentCommand::Send {
            blocks: vec![
                image("AAAA"),
                ContentBlock::Text {
                    text: " \n ".into(),
                },
                image(""),
                ContentBlock::Text {
                    text: "this region".into(),
                },
                ContentBlock::Text {
                    text: String::new(),
                },
            ],
        };
        cmd.strip_empty_blocks();
        assert_eq!(
            cmd,
            AgentCommand::Send {
                blocks: vec![
                    image("AAAA"),
                    ContentBlock::Text {
                        text: "this region".into()
                    },
                ],
            }
        );
        assert!(cmd.validate_ingress().is_ok());

        for blocks in [
            vec![],
            vec![ContentBlock::Text { text: "  ".into() }],
            vec![image("")],
        ] {
            let mut cmd = AgentCommand::SendAfterTurn { blocks };
            assert!(cmd.validate_ingress().is_err(), "unstripped: {cmd:?}");
            cmd.strip_empty_blocks();
            assert!(cmd.validate_ingress().is_err(), "stripped: {cmd:?}");
        }
        assert_eq!(
            blocks_text(&[
                ContentBlock::Text { text: "a".into() },
                ContentBlock::Text { text: " ".into() },
                ContentBlock::Text { text: "b".into() },
            ]),
            "a\nb"
        );
    }

    #[test]
    fn command_ingress_accepts_the_browser_send_budget() {
        let mut blocks = vec![ContentBlock::Text {
            text: "x".repeat(COMMAND_TEXT_TOTAL_MAX),
        }];
        blocks.extend((0..COMMAND_IMAGES_MAX).map(|_| ContentBlock::Image {
            media_type: "image/png".to_string(),
            data: "x".repeat(COMMAND_IMAGE_BASE64_MAX),
            path: None,
        }));
        blocks.extend((0..COMMAND_SKILLS_MAX).map(|i| ContentBlock::Skill {
            name: format!("skill-{i}"),
            path: format!("/skills/{i}/SKILL.md"),
        }));
        assert!(AgentCommand::Send { blocks }.validate_ingress().is_ok());
    }

    #[test]
    fn command_ingress_rejects_oversized_send_fields_and_aggregates() {
        let oversized_image = AgentCommand::Send {
            blocks: vec![ContentBlock::Image {
                media_type: "image/png".to_string(),
                data: "x".repeat(COMMAND_IMAGE_BASE64_MAX + 1),
                path: None,
            }],
        };
        assert!(oversized_image.validate_ingress().is_err());

        let too_many_blocks = AgentCommand::Send {
            blocks: (0..COMMAND_BLOCKS_MAX + 1)
                .map(|_| ContentBlock::Text {
                    text: String::new(),
                })
                .collect(),
        };
        assert!(too_many_blocks.validate_ingress().is_err());

        let aggregate_text = AgentCommand::Send {
            blocks: vec![
                ContentBlock::Text {
                    text: "x".repeat(COMMAND_TEXT_TOTAL_MAX / 2 + 1),
                },
                ContentBlock::Text {
                    text: "x".repeat(COMMAND_TEXT_TOTAL_MAX / 2),
                },
            ],
        };
        assert!(aggregate_text.validate_ingress().is_err());

        let too_many_skills = AgentCommand::Send {
            blocks: (0..COMMAND_SKILLS_MAX + 1)
                .map(|i| ContentBlock::Skill {
                    name: format!("skill-{i}"),
                    path: format!("/skills/{i}/SKILL.md"),
                })
                .collect(),
        };
        assert!(too_many_skills.validate_ingress().is_err());

        let oversized_skill_path = AgentCommand::Send {
            blocks: vec![ContentBlock::Skill {
                name: "skill".to_string(),
                path: "x".repeat(SKILL_PATH_MAX + 1),
            }],
        };
        assert!(oversized_skill_path.validate_ingress().is_err());
    }

    #[test]
    fn command_ingress_bounds_non_send_collections_and_strings() {
        let oversized_selector = AgentCommand::SetModel {
            model_id: "x".repeat(COMMAND_SELECTOR_MAX + 1),
        };
        assert!(oversized_selector.validate_ingress().is_err());

        let answers = (0..COMMAND_ANSWER_QUESTIONS_MAX + 1)
            .map(|i| (format!("q{i}"), vec!["yes".to_string()]))
            .collect();
        let too_many_answers = AgentCommand::Answer {
            request_id: "r".to_string(),
            answers,
        };
        assert!(too_many_answers.validate_ingress().is_err());
    }

    #[test]
    fn retained_send_bytes_counts_bulk_payload_and_excludes_controls() {
        let command = AgentCommand::Send {
            blocks: vec![
                ContentBlock::Text {
                    text: "hello".to_string(),
                },
                ContentBlock::Image {
                    media_type: "image/png".to_string(),
                    data: "base64".to_string(),
                    path: None,
                },
                ContentBlock::Skill {
                    name: "review".to_string(),
                    path: "/skills/review.md".to_string(),
                },
            ],
        };
        assert!(command.retained_send_bytes().unwrap() >= 5 + 9 + 6 + 6 + 17);
        assert_eq!(AgentCommand::Interrupt.retained_send_bytes(), None);
    }

    #[test]
    fn cap_output_keeps_head_and_tail() {
        let text = format!(
            "{}{}{}",
            "h".repeat(TOOL_OUTPUT_HEAD),
            "m".repeat(10_000),
            "t".repeat(TOOL_OUTPUT_TAIL)
        );
        let (capped, truncated) = cap_output(&text);
        assert!(truncated);
        assert!(capped.starts_with('h'));
        assert!(capped.ends_with('t'));
        assert!(capped.contains("bytes omitted"));
        assert!(capped.len() < text.len());

        let (small, truncated) = cap_output("short output");
        assert!(!truncated);
        assert_eq!(small, "short output");
    }

    #[test]
    fn cap_preview_bounds_a_wide_structure() {
        // A narrow preview passes through with its shape intact (only leaves
        // are capped) — the common case must not collapse.
        let small = serde_json::json!({"cmd": "ls", "args": ["-la", "/tmp"]});
        assert_eq!(cap_preview(&small), small);

        // A giant single leaf is head/tail-capped but structure survives.
        let big_leaf = serde_json::json!({"script": "x".repeat(200 * 1024)});
        let capped = cap_preview(&big_leaf);
        assert!(capped.get("script").is_some(), "leaf-cap keeps the shape");
        assert!(serde_json::to_vec(&capped).unwrap().len() <= PREVIEW_TOTAL_BUDGET);

        // A WIDE structure (many small leaves) survives leaf-capping yet
        // overruns the budget — it collapses to the marker so the event
        // stays under the journal cap instead of stranding the approval.
        let wide = serde_json::json!({
            "items": (0..20_000)
                .map(|i| serde_json::json!({"k": i, "v": "small"}))
                .collect::<Vec<_>>()
        });
        assert!(serde_json::to_vec(&wide).unwrap().len() > PREVIEW_TOTAL_BUDGET);
        let capped = cap_preview(&wide);
        assert_eq!(capped["_truncated"], serde_json::json!(true));
        assert!(serde_json::to_vec(&capped).unwrap().len() <= PREVIEW_TOTAL_BUDGET);
    }

    #[test]
    fn cap_head_tail_respects_char_boundaries() {
        // Multi-byte chars straddling the cut points must not panic.
        let text = "é".repeat(2000);
        let (capped, truncated) = cap_head_tail(&text, 101, 101);
        assert!(truncated);
        assert!(capped.contains("omitted"));
    }

    #[test]
    fn coalescer_merges_within_turn_and_flushes_on_switch() {
        let mut c = Coalescer::new();
        assert!(c.push("turn1", ChunkKind::Message, "hel").is_none());
        assert!(c.push("turn1", ChunkKind::Message, "lo").is_none());

        // Switching to thought flushes the buffered message first.
        let flushed = c.push("turn1", ChunkKind::Thought, "hmm").unwrap();
        assert_eq!(
            flushed,
            AgentEvent::MessageChunk {
                turn_id: "turn1".into(),
                text: "hello".into()
            }
        );

        let flushed = c.flush().unwrap();
        assert_eq!(
            flushed,
            AgentEvent::ThoughtChunk {
                turn_id: "turn1".into(),
                text: "hmm".into()
            }
        );
        assert!(c.flush().is_none());
    }

    #[test]
    fn coalescer_flushes_on_size_threshold() {
        let mut c = Coalescer::new();
        let big = "x".repeat(COALESCE_BYTES);
        let flushed = c.push("t", ChunkKind::Message, &big).unwrap();
        match flushed {
            AgentEvent::MessageChunk { text, .. } => assert_eq!(text.len(), COALESCE_BYTES),
            other => panic!("unexpected: {other:?}"),
        }
        assert!(c.is_empty());
    }
}

/// Whether an error the agent reported reads like a missing or rejected
/// login — each CLI's own words (claude's "Not logged in · Please run
/// /login" / "Invalid API key", codex's `401 Unauthorized: Missing bearer…`
/// and "Please log out and sign in again", Cursor's "Authentication
/// required" / "not signed in", Grok's "You are not authenticated", and
/// Antigravity's "Please sign in"). A bare `401` counts only in an HTTP
/// shape (`401 Unauthorized`, `status 401`, `HTTP 401`), never a line
/// number. A hint for the host, never a verdict: the CLI's status command
/// decides.
pub fn sign_in_failure(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    const CUES: [&str; 14] = [
        "401 unauthorized",
        "status 401",
        "http 401",
        "missing bearer",
        "not logged in",
        "not signed in",
        "not authenticated",
        "please sign in",
        "please log in",
        "log out and sign in again",
        "run /login",
        "authentication required",
        "invalid api key",
        "login expired",
    ];
    CUES.iter().any(|cue| lower.contains(cue))
}

#[cfg(test)]
mod sign_in_tests {
    use super::sign_in_failure;

    #[test]
    fn each_cli_s_signed_out_words_are_cues_and_a_line_number_is_not() {
        for text in [
            "unexpected status 401 Unauthorized: Missing bearer or basic authentication in header",
            "Not logged in · Please run /login",
            "Invalid API key · Please run /login",
            "Cursor CLI is not signed in on this host.",
            "Authentication required. Please run 'agent login' first",
            "You are not authenticated.",
            "Error: Please sign in to view available models.",
            "Please log out and sign in again.",
            "request failed with status 401",
        ] {
            assert!(sign_in_failure(text), "{text}");
        }
        for text in [
            "turn failed",
            "GLIBC_2.28 not found",
            "rate limit reached (status 429)",
            "panicked at src/x.rs:401:5",
            "listening on port 4011",
            "the login page loaded",
        ] {
            assert!(!sign_in_failure(text), "{text}");
        }
    }
}

#[cfg(test)]
mod slash_catalog_tests {
    use super::{
        cap_slash_catalog, SlashCommand, SKILL_PATH_MAX, SLASH_CATALOG_BUDGET, SLASH_COMMANDS_CAP,
        SLASH_DESCRIPTION_MAX,
    };

    fn row(i: usize, description: &str, path: Option<String>) -> SlashCommand {
        SlashCommand {
            name: format!("command-{i}"),
            description: description.to_string(),
            skill_path: path,
        }
    }

    #[test]
    fn a_catalog_is_cut_by_count_and_by_serialized_size() {
        // Short rows: the count is the bound, and the order is the agent's.
        let short =
            cap_slash_catalog((0..SLASH_COMMANDS_CAP + 10).map(|i| row(i, "does a thing", None)));
        assert_eq!(short.len(), SLASH_COMMANDS_CAP);
        assert_eq!(short[0].name, "command-0");
        assert_eq!(
            short.last().unwrap().name,
            format!("command-{}", SLASH_COMMANDS_CAP - 1)
        );

        // Full rows with skill paths: the size is the bound, rows stay whole.
        let full = cap_slash_catalog((0..SLASH_COMMANDS_CAP).map(|i| {
            row(
                i,
                &"x".repeat(SLASH_DESCRIPTION_MAX),
                Some("p".repeat(SKILL_PATH_MAX)),
            )
        }));
        assert!(
            full.len() < SLASH_COMMANDS_CAP && full.len() > 32,
            "{}",
            full.len()
        );
        assert!(serde_json::to_string(&full).unwrap().len() <= SLASH_CATALOG_BUDGET);
        assert!(full
            .iter()
            .all(|c| c.skill_path.as_ref().unwrap().len() == SKILL_PATH_MAX));

        // Characters JSON escapes at six bytes each count as written.
        let escaped = cap_slash_catalog(
            (0..SLASH_COMMANDS_CAP).map(|i| row(i, &"\u{1}".repeat(SLASH_DESCRIPTION_MAX), None)),
        );
        assert!(serde_json::to_string(&escaped).unwrap().len() <= SLASH_CATALOG_BUDGET);
        assert!(escaped.len() < SLASH_COMMANDS_CAP);
    }
}

#[cfg(test)]
mod plan_note_tests {
    use super::{plan_reanchor_note, PlanEntry, PlanStatus, PLAN_NOTE_MAX, PLAN_NOTE_STEP_MAX};

    fn step(content: &str, status: PlanStatus) -> PlanEntry {
        PlanEntry {
            content: content.into(),
            status,
            ..Default::default()
        }
    }

    #[test]
    fn no_plan_or_a_finished_one_says_nothing() {
        assert_eq!(plan_reanchor_note(&[], "rule"), None);
        let done = [step("a", PlanStatus::Done), step("b", PlanStatus::Done)];
        assert_eq!(plan_reanchor_note(&done, "rule"), None);
    }

    #[test]
    fn every_step_is_listed_with_its_tool_status_then_the_rule() {
        let plan = [
            step("Read the driver", PlanStatus::Done),
            step("Wire the  compact\nhook", PlanStatus::InProgress),
            step("Add ingest tests", PlanStatus::Todo),
        ];
        let note = plan_reanchor_note(&plan, "Keep it current.").unwrap();
        assert_eq!(
            note,
            "Plan card (your context was just compacted; this is the card the user sees):\n\
             1. completed: Read the driver\n\
             2. in_progress: Wire the compact hook\n\
             3. pending: Add ingest tests\n\
             Keep it current."
        );
    }

    #[test]
    fn a_long_step_is_cut_and_a_long_plan_folds_its_oldest_completed_steps() {
        let long = "x".repeat(200);
        let one = plan_reanchor_note(&[step(&long, PlanStatus::Todo)], "r").unwrap();
        assert!(one.contains(&format!("1. pending: {}…", "x".repeat(PLAN_NOTE_STEP_MAX))));

        let mut plan: Vec<PlanEntry> = (0..20)
            .map(|i| step(&format!("{i:02}{long}"), PlanStatus::Done))
            .collect();
        plan.extend((20..32).map(|i| step(&format!("{i:02}{long}"), PlanStatus::Todo)));
        plan[20].status = PlanStatus::InProgress;
        let note = plan_reanchor_note(&plan, &"r".repeat(230)).unwrap();
        assert!(note.len() <= PLAN_NOTE_MAX, "{}", note.len());
        assert!(note.contains("completed steps not shown)"), "{note}");
        // The newest completed steps and the one in progress stay.
        assert!(note.contains("21. in_progress: 20x"), "{note}");
        assert!(!note.contains("1. completed: 00x"), "{note}");

        // All pending and still too long: the last steps are cut instead.
        let pending: Vec<PlanEntry> = (0..32)
            .map(|i| step(&format!("{i:02}{long}"), PlanStatus::Todo))
            .collect();
        let note = plan_reanchor_note(&pending, "r").unwrap();
        assert!(note.len() <= PLAN_NOTE_MAX, "{}", note.len());
        assert!(
            note.contains("1. pending: 00x") && note.contains("more steps)"),
            "{note}"
        );
    }
}

#[cfg(test)]
mod wire_path_tests {
    use super::*;

    fn tool_call(locations: &[&str]) -> AgentEvent {
        AgentEvent::ToolCall {
            id: "t1".into(),
            kind: ToolKind::Edit,
            title: "Edit".into(),
            locations: locations.iter().map(|l| l.to_string()).collect(),
            status: ToolStatus::Completed,
            cross_turn: false,
            command: None,
        }
    }

    fn diff(path: &str) -> ToolContent {
        ToolContent::Diff {
            path: path.into(),
            old_text: None,
            new_text: "b".into(),
            truncated: false,
        }
    }

    #[test]
    fn every_path_an_event_carries_takes_the_wire_form() {
        let mut call = tool_call(&[r"C:\work\a.rs", r"\\?\C:\work\b.rs"]);
        wire_paths_windows(&mut call);
        assert_eq!(call, tool_call(&["C:/work/a.rs", "C:/work/b.rs"]));

        let update = |diffs| AgentEvent::ToolCallUpdate {
            id: "t1".into(),
            status: ToolStatus::Completed,
            content: Some(ToolContent::Batch { diffs }),
        };
        let mut batch = update(vec![diff(r"c:\work\a.rs"), diff(r"\\srv\share\b.rs")]);
        wire_paths_windows(&mut batch);
        assert_eq!(
            batch,
            update(vec![diff("C:/work/a.rs"), diff("//srv/share/b.rs")])
        );

        let mut closed = AgentEvent::BackgroundTasks {
            tasks: vec![],
            closed: vec![BackgroundTaskClose {
                id: "b1".into(),
                description: "build".into(),
                status: "completed".into(),
                summary: None,
                output_file: Some(r"C:\tmp\out.txt".into()),
                monitor: false,
            }],
        };
        wire_paths_windows(&mut closed);
        let AgentEvent::BackgroundTasks { closed, .. } = closed else {
            unreachable!()
        };
        assert_eq!(closed[0].output_file.as_deref(), Some("C:/tmp/out.txt"));
    }

    #[test]
    fn wire_paths_leaves_a_unix_backslash_alone() {
        let mut call = tool_call(&[r"/tmp/a\b"]);
        wire_paths(&mut call);
        let expected = if cfg!(windows) {
            "/tmp/a/b"
        } else {
            r"/tmp/a\b"
        };
        assert_eq!(call, tool_call(&[expected]));
    }
}

#[cfg(test)]
mod fork_context_tests {
    use super::*;

    fn handoff(rows: &[&str]) -> String {
        format!(
            "host words\n\n{FORK_TRANSCRIPT_BEGIN}{}{FORK_TRANSCRIPT_END}",
            rows.join("\n")
        )
    }

    fn rows_of(context: &str) -> Vec<String> {
        let start = context.find(FORK_TRANSCRIPT_BEGIN).unwrap() + FORK_TRANSCRIPT_BEGIN.len();
        let end = context.rfind(FORK_TRANSCRIPT_END).unwrap();
        context[start..end].split('\n').map(String::from).collect()
    }

    #[test]
    fn a_handoff_that_fits_is_unchanged() {
        let context = handoff(&[r#"{"role":"user","content":"a"}"#]);
        assert!(matches!(
            fit_fork_context(&context, context.len()),
            Some(std::borrow::Cow::Borrowed(_))
        ));
    }

    #[test]
    fn the_opening_and_newest_rows_stay() {
        let row = |n: usize| format!(r#"{{"role":"user","content":"{n}{}"}}"#, "x".repeat(100));
        let all: Vec<String> = (0..20).map(row).collect();
        let refs: Vec<&str> = all.iter().map(String::as_str).collect();
        let context = handoff(&refs);
        let budget = context.len() / 2;
        let fitted = fit_fork_context(&context, budget).unwrap();
        assert!(fitted.len() <= budget);
        let kept = rows_of(&fitted);
        assert_eq!(kept[0], all[0], "the opening row stays");
        assert_eq!(kept[1], FORK_OMISSION_ROW);
        assert_eq!(
            kept.last().unwrap(),
            all.last().unwrap(),
            "the newest row stays"
        );
        let tail = &kept[2..];
        assert_eq!(
            tail,
            &all[all.len() - tail.len()..],
            "the kept tail is contiguous"
        );
        assert!(fitted.ends_with(FORK_TRANSCRIPT_END));
        assert!(fitted.starts_with("host words\n\n"));
    }

    #[test]
    fn an_existing_gap_is_reused_and_a_small_tail_is_kept() {
        let context = handoff(&[
            r#"{"role":"user","content":"head one"}"#,
            r#"{"role":"assistant","content":"head two"}"#,
            FORK_OMISSION_ROW,
            r#"{"role":"user","content":"old recent"}"#,
            r#"{"role":"user","content":"newest"}"#,
        ]);
        let budget = context.len() - 10;
        let kept = rows_of(&fit_fork_context(&context, budget).unwrap());
        assert_eq!(
            kept,
            [
                r#"{"role":"user","content":"head one"}"#,
                FORK_OMISSION_ROW,
                r#"{"role":"user","content":"old recent"}"#,
                r#"{"role":"user","content":"newest"}"#,
            ]
        );
        assert_eq!(kept.iter().filter(|r| *r == FORK_OMISSION_ROW).count(), 1);
    }

    #[test]
    fn a_tight_budget_keeps_the_newest_rows_over_the_opening_ones() {
        let row = |n: usize| format!(r#"{{"role":"user","content":"{n} {}"}}"#, "q".repeat(1000));
        let all: Vec<String> = (0..60).map(row).collect();
        let mut refs: Vec<&str> = all.iter().map(String::as_str).collect();
        // A long opening (the daemon's head partition) before its gap.
        refs.insert(30, FORK_OMISSION_ROW);
        let context = handoff(&refs);
        let fitted = fit_fork_context(&context, 8_000).unwrap();
        assert!(fitted.len() <= 8_000);
        let kept = rows_of(&fitted);
        assert_eq!(kept[0], all[0], "the first row stays");
        let gap = kept.iter().position(|r| r == FORK_OMISSION_ROW).unwrap();
        assert!(gap < 30, "opening rows went to make room");
        assert_eq!(kept.last().unwrap(), all.last().unwrap());
        assert!(kept.len() - gap > 3, "the newest rows keep their room");
    }

    #[test]
    fn nothing_fits_below_the_bare_frame() {
        let row = format!(r#"{{"role":"user","content":"{}"}}"#, "a".repeat(200));
        let context = handoff(&[&row]);
        assert!(fit_fork_context(&context, 10).is_none());
        let bare = fit_fork_context(&context, context.len() - 1).unwrap();
        assert_eq!(rows_of(&bare), [FORK_OMISSION_ROW]);
    }
}
