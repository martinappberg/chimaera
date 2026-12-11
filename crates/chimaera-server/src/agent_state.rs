//! The pure agent-session state core: the [`AgentKind`] / [`AgentState`]
//! enums, the [`AgentRecord`] wrapper, and the pure hook->state and
//! title-resolution logic. No transport, filesystem, or `AppState` — the leaf
//! that both the chat glue and the PTY glue depend on, so neither has to
//! depend on the other (this is what breaks the old agents<->chat cycle).

use std::path::PathBuf;

/// Which agent CLI a kind-"agent" session runs. The login-shell PATH is
/// searched for [`AgentKind::path_bin`] (the id, except Cursor's
/// `cursor-agent`). Hook-driven attention state exists
/// only for Claude; other agents surface `agent_state: "unknown"` (the muted
/// dot in the UI) until their integrations land.
///
/// Gemini CLI's Google sign-in was retired for individual accounts on
/// 2026-06-18 (API-key auth still works); Google's successor is the
/// Antigravity CLI (binary `agy`). Gemini stays readable in old session
/// records; new launches offer Antigravity, alongside Claude, Codex and Grok.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum AgentKind {
    Claude,
    Codex,
    Gemini,
    Antigravity,
    Grok,
    Cursor,
}

impl AgentKind {
    /// The launcher catalog: what the popover offers and detection probes.
    pub(crate) const ALL: [AgentKind; 5] = [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Antigravity,
        AgentKind::Grok,
        AgentKind::Cursor,
    ];

    /// Stable id (`claude`, `codex`, `agy`, `grok`, `cursor`): the wire and
    /// settings identity, and the name of the managed tree and its shim
    /// target under `~/.chimaera/agents`. The PATH is searched for
    /// [`Self::path_bin`], which differs for Cursor.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            AgentKind::Claude => "claude",
            AgentKind::Codex => "codex",
            AgentKind::Antigravity => "agy",
            AgentKind::Gemini => "gemini",
            AgentKind::Grok => "grok",
            AgentKind::Cursor => "cursor",
        }
    }

    /// Human product name for launcher rows and error messages.
    pub(crate) fn product_name(self) -> &'static str {
        match self {
            AgentKind::Claude => "Claude Code",
            AgentKind::Codex => "Codex",
            AgentKind::Antigravity => "Antigravity",
            AgentKind::Gemini => "Gemini CLI",
            AgentKind::Grok => "Grok Build",
            AgentKind::Cursor => "Cursor CLI",
        }
    }

    /// The executable looked up on the user's PATH. It is the id except for
    /// Cursor, whose `cursor` name belongs to the editor's app launcher; the
    /// official installer links the CLI as `cursor-agent` (and `agent`).
    /// Chimaera's own managed tree and shims keep the id.
    pub(crate) fn path_bin(self) -> &'static str {
        match self {
            AgentKind::Cursor => "cursor-agent",
            other => other.as_str(),
        }
    }

    pub(crate) fn parse(s: &str) -> Option<AgentKind> {
        // Existing sessions/recents retain their identity after retirement
        // from the new-agent catalog.
        if s == "gemini" {
            return Some(AgentKind::Gemini);
        }
        AgentKind::ALL.into_iter().find(|k| k.as_str() == s)
    }

    /// Whether this agent can run as a structured chat session — a driver over
    /// stream-json (claude) / app-server (codex), not a PTY TUI. The single
    /// predicate the whole server routes through, so adding the next
    /// structured agent is a one-line change here rather than five scattered
    /// `matches!` edits. (The client-facing `AgentInfo.chatCapable` the
    /// launcher computes is this AND path-ok AND !outdated — a composite the
    /// UI consumes; this is just the protocol-capability half.)
    pub(crate) fn chat_capable(self) -> bool {
        self.chat_adapter().is_some()
    }

    /// Chat runs over the shared ACP adapter.
    pub(crate) fn is_acp(self) -> bool {
        matches!(self, Self::Antigravity | Self::Grok | Self::Cursor)
    }

    /// Whether a terminal session of this agent can resume a conversation
    /// by its native id: `claude --resume <id>`, `codex resume <id>`,
    /// `agy --conversation <id>` (`launcher::build_agent_command` /
    /// `build_agent_resume_command`). Grok and Cursor TUIs take none here.
    pub(crate) fn terminal_resume(self) -> bool {
        matches!(self, Self::Claude | Self::Codex | Self::Antigravity)
    }

    /// Whether this agent's terminal tells the daemon which conversation it
    /// is on, and keeps telling it after the user moves to another inside
    /// the TUI: Claude through its hooks' transcript path, Antigravity
    /// through its statusLine's `conversation_id`. A Codex TUI reports
    /// nothing, so a handle the daemon holds for it (the id it was resumed
    /// from) may be stale after an in-TUI `/new` or `/resume`.
    pub(crate) fn terminal_reports_conversation(self) -> bool {
        matches!(self, Self::Claude | Self::Antigravity)
    }

    /// Whether this agent's terminal and a chat run by `chat_bin` keep one
    /// conversation store, so one native id moves between the two surfaces
    /// (the view switch, a terminal resuming a chat's conversation). Claude
    /// and Codex chat through their own CLI. Antigravity does when chat is
    /// the CLI's own `agy acp`; the standalone ACP server keeps its own
    /// store (`~/.gemini/antigravity-acp`), whose ids the CLI cannot open.
    pub(crate) fn shares_conversations(self, chat_bin: &std::path::Path) -> bool {
        match self {
            Self::Claude | Self::Codex => true,
            Self::Antigravity => !chimaera_agent::acp::is_agy_standalone_server(chat_bin),
            Self::Gemini | Self::Grok | Self::Cursor => false,
        }
    }

    /// Explicit registration: a new identity must never fall through to the
    /// Codex adapter. The protocol choice does not reach the picker UI.
    pub(crate) fn chat_adapter(self) -> Option<&'static dyn chimaera_agent::driver::AgentAdapter> {
        match self {
            Self::Claude => Some(&chimaera_agent::claude::ClaudeAdapter),
            Self::Codex => Some(&chimaera_agent::codex::CodexAdapter),
            Self::Antigravity => Some(&chimaera_agent::acp::ANTIGRAVITY),
            Self::Grok => Some(&chimaera_agent::acp::GROK),
            Self::Cursor => Some(&chimaera_agent::acp::CURSOR),
            Self::Gemini => None,
        }
    }
}

/// Attention state of an agent session, derived from Claude Code hook events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AgentState {
    Running,
    NeedsPermission,
    IdlePrompt,
    Finished,
    Errored,
    RateLimited,
    /// No hook data yet (freshly spawned, or events lost).
    Unknown,
}

impl AgentState {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            AgentState::Running => "running",
            AgentState::NeedsPermission => "needs_permission",
            AgentState::IdlePrompt => "idle_prompt",
            AgentState::Finished => "finished",
            AgentState::Errored => "errored",
            AgentState::RateLimited => "rate_limited",
            AgentState::Unknown => "unknown",
        }
    }
}

/// Cap on the per-session touched-files list.
const FILES_TOUCHED_CAP: usize = 100;

/// Cap on the live-subagent set per session — bounded memory: a runaway
/// fan-out must not bloat the record or every events-bus snapshot.
const SUBAGENTS_CAP: usize = 32;

/// Cap (chars) on the small derived strings kept on the record (`now_line`,
/// subagent labels, usage model name): they ride every snapshot.
const SMALL_STRING_MAX: usize = 80;

/// One live subagent of a claude TUI session, from `SubagentStart` hook
/// payloads. Serialized straight onto the session row (`subagents[]`) —
/// additive wire shape, don't rename fields.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct SubagentInfo {
    pub(crate) id: String,
    pub(crate) label: String,
    /// ms since the Unix epoch, stamped at ingest (same clock as the PTY's
    /// `last_output_at`).
    pub(crate) started_at: u64,
}

/// Statusline-heartbeat telemetry for a claude TUI session. Values are
/// quantized at ingest (whole percent, whole cents) so micro-changes between
/// heartbeats don't defeat the events-bus snapshot dedupe.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct AgentUsage {
    pub(crate) model: Option<String>,
    /// Context-window use, whole percent 0–100.
    pub(crate) context_pct: Option<u8>,
    /// Session cost, whole US cents (serialized as dollars).
    pub(crate) cost_cents: Option<u64>,
}

impl AgentUsage {
    pub(crate) fn is_empty(&self) -> bool {
        self.model.is_none() && self.context_pct.is_none() && self.cost_cents.is_none()
    }

    /// The wire shape: `{model, context_pct, cost_usd}`, every field optional.
    pub(crate) fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "model": self.model,
            "context_pct": self.context_pct,
            "cost_usd": self.cost_cents.map(|c| c as f64 / 100.0),
        })
    }
}

/// Where a conversation sits among threads. A thread is an ordinary agent
/// session started from another one (the rail's "New thread", a fork); the
/// rail nests it under that session. One level only: a thread's own threads
/// become its siblings (`Lineage::under`).
///
/// Both ids are ORIGINS, never live session ids: reopening a conversation
/// from Recents mints a new session id, and a link by session id would lose
/// every thread of a parent that was closed and reopened.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Lineage {
    /// The session id this conversation first ran under. `None` = the id of
    /// the session carrying the record (it has never been reopened).
    pub(crate) origin: Option<String>,
    /// The `origin` of the conversation this one is a thread of.
    pub(crate) parent: Option<String>,
    /// Its place in the rail once the user has moved rows there
    /// (`agents::move_session`): lower is higher up. `None` = never placed;
    /// such rows follow the placed ones in the order they were started. A
    /// session's own, so it is kept by the ledger and not by Recents: a
    /// reopened conversation is a new row at the end.
    pub(crate) rank: Option<i64>,
    /// The parent's agent proposed this thread (`suggest_thread`) and the
    /// user started it from that card: delegated work, whose finished turns
    /// are reported to the parent (`comms::report_turn`). A thread the user
    /// started themselves is theirs to hand up. Kept by the ledger; a move
    /// to another parent and a reopen from Recents clear it.
    pub(crate) proposed: bool,
}

impl Lineage {
    /// The lineage of a new thread under the session `parent_id`, whose own
    /// lineage is `parent`. One level: started from a thread, it becomes
    /// that thread's sibling, but only while `grandparent_runs` (the
    /// thread's own parent is a running conversation). A thread whose parent
    /// has ended is drawn as a row of its own, and what is started from it
    /// must land under it, not beside a row that is not there.
    pub(crate) fn under(parent_id: &str, parent: &Lineage, grandparent_runs: bool) -> Lineage {
        let above = parent.parent.clone().filter(|_| grandparent_runs);
        Lineage {
            origin: None,
            parent: Some(above.unwrap_or_else(|| parent.origin_of(parent_id).to_string())),
            rank: None,
            proposed: false,
        }
    }

    /// This conversation's origin, for the session `id` carrying it.
    pub(crate) fn origin_of<'a>(&'a self, id: &'a str) -> &'a str {
        self.origin.as_deref().unwrap_or(id)
    }

    /// The store shape (the ledger and Recents); unset reads back as unset.
    pub(crate) fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "origin": self.origin,
            "parent": self.parent,
            "rank": self.rank,
            "proposed": self.proposed,
        })
    }

    /// Tolerant read of [`Self::to_json`]: an older file has neither field.
    pub(crate) fn from_json(value: Option<&serde_json::Value>) -> Lineage {
        let text = |key: &str| {
            value
                .and_then(|v| v.get(key))
                .and_then(|v| v.as_str())
                .filter(|s| is_lineage_id(s))
                .map(str::to_string)
        };
        Lineage {
            origin: text("origin"),
            parent: text("parent"),
            rank: value.and_then(|v| v.get("rank")).and_then(|v| v.as_i64()),
            proposed: value
                .and_then(|v| v.get("proposed"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        }
    }
}

/// A lineage id is a session id: short, printable, no separators. Checked
/// where one is read from a file or a request, since it is echoed onto the
/// wire and into agents' instructions.
pub(crate) fn is_lineage_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Server-side wrapper state for one agent session.
#[derive(Clone, Debug)]
pub(crate) struct AgentRecord {
    /// Per-session secret embedded in the hook URL; authorizes ingestion.
    pub(crate) key: String,
    /// Which agent CLI this session runs (the UI glyphs sessions by it).
    pub(crate) kind: AgentKind,
    pub(crate) state: AgentState,
    /// Latest transcript path reported by any hook payload.
    pub(crate) transcript_path: Option<PathBuf>,
    /// The folder a PTY agent was spawned in (a chat's lives on its recipe),
    /// so the conversation's Recents row can say where it ran once the PTY
    /// is gone — a worktree's conversation resumes in that worktree.
    pub(crate) spawn_cwd: Option<PathBuf>,
    /// Latest `customTitle` transcript record (wins over `ai_title`).
    pub(crate) custom_title: Option<String>,
    /// Latest `{"type":"ai-title"}` transcript record.
    pub(crate) ai_title: Option<String>,
    /// First prompt seen in a `UserPromptSubmit` hook payload; provisional
    /// display name until a real title exists.
    pub(crate) first_prompt: Option<String>,
    /// Native conversation id this session resumed, when it did. Older Claude
    /// CLIs forked a NEW session id on resume (2.1.283 keeps it), while Codex
    /// continues the same thread id; Recents needs the ancestor to recognize
    /// the live continuation.
    pub(crate) resumed_from: Option<String>,
    /// Where this conversation sits among threads (see [`Lineage`]). Kept by
    /// the ledger across a restart and by Recents across a close.
    pub(crate) lineage: Lineage,
    /// The conversation id the agent itself reports for this session, where
    /// it reports one apart from a transcript path: an Antigravity terminal's
    /// statusLine input (`conversation_id`, empty until the first prompt;
    /// it follows a `/resume` or `/new` inside the TUI). Wins over the
    /// transcript stem in [`Self::resume_id`].
    pub(crate) native_id: Option<String>,
    /// Whether this session's chat and terminal share one conversation store
    /// ([`AgentKind::shares_conversations`]), judged at each spawn: a chat by
    /// the executable it runs, a terminal by the one a chat would run now.
    /// Gates the view switch ([`Self::view_switchable`]).
    pub(crate) shares_conversations: bool,
    /// Files this session has written (PostToolUse hooks for file-writing
    /// tools): ordered, de-duplicated, most recently touched last, capped at
    /// [`FILES_TOUCHED_CAP`]. Never cleared — the list lives as long as the
    /// session.
    pub(crate) files_touched: Vec<String>,
    /// Whether the cluster context (`compute::agent_context`: in a Slurm job,
    /// or on a login node) has been delivered to this session via a hook
    /// response. Once per record:
    /// the context lands in the conversation itself, so later hooks — and a
    /// view switch, which respawns the process but keeps the record and the
    /// conversation — must not repeat it. Never true off-cluster.
    pub(crate) compute_ctx_delivered: bool,
    /// The process was started while its CLI reported no login, or died at
    /// startup for want of one: a sign-in landing later relaunches it in
    /// place (`chat::relaunch_after_sign_in`). Cleared by that relaunch.
    pub(crate) signed_out_at_start: bool,
    /// A sign-in landed while this chat was mid-turn: its process still
    /// holds the old login, and restarting it then would kill the turn. It
    /// relaunches in place once that turn ends (`chat::relaunch_after_turn`).
    pub(crate) relaunch_after_turn: bool,
    /// The agent's own telemetry says its account's limit is reached
    /// (`RateLimit {limit_reached}`, latest wins). That process keeps the
    /// login it started with, so a sign-in landing later relaunches it in
    /// place too (`chat::relaunch_after_sign_in`, while
    /// [`Self::stalled_at_limit`]).
    pub(crate) limit_reached: bool,
    /// When that limit resets, epoch seconds, where the agent said so in
    /// that form; `None` = unknown.
    pub(crate) limit_resets_at: Option<u64>,
    /// One-shot: the relaunch under way is for a new sign-in, so its journal
    /// marker says so (`ModeSwitch.sign_in`). Taken by that relaunch.
    pub(crate) relaunch_for_sign_in: bool,
    /// One-shot: target permission mode for an in-place ACP mode relaunch
    /// (`agy acp --dangerously-skip-permissions`, `cursor-agent --force acp`,
    /// #527), whether immediate or deferred until the running turn ends.
    pub(crate) relaunch_mode: Option<String>,
    /// Live subagents (SubagentStart/Stop hooks), capped at
    /// [`SUBAGENTS_CAP`]; cleared when the turn ends (Stop) or the session
    /// exits (the record dies with it).
    pub(crate) subagents: Vec<SubagentInfo>,
    /// One-line "what it's doing now" from the most recent hook event
    /// (claude TUIs only — chat rows derive richer state from the journal);
    /// replaced per event, cleared on Stop/exit.
    pub(crate) now_line: Option<String>,
    /// Latest statusline-heartbeat telemetry (claude TUIs only), quantized
    /// at ingest.
    pub(crate) usage: Option<AgentUsage>,
    /// What the session's latest attention edge was about — the opening of
    /// its final reply, a permission or question title, an error line — for
    /// the notice feed (`notices`), which consumes it. Never on the wire.
    pub(crate) notice_note: Option<NoticeNote>,
    /// The opening of the current turn's latest prose segment (chat only),
    /// capped at [`NOTICE_TEXT_MAX`] chars. A tool call starts a new segment,
    /// so at turn end this holds the start of the reply the turn ended on.
    pub(crate) reply_draft: String,
    /// The state the latest change only corrected a stale reading to (a
    /// resumed idle chat's Init after a hook read Running).
    /// The notice feed (`notices`) takes it as a baseline, not an edge, and
    /// clears it — but only while the record still reads that state: a
    /// change since (a failed process, a permission asked by a queued turn)
    /// is news as usual.
    pub(crate) state_corrected: Option<AgentState>,
    /// The hook-reported turn's start (UserPromptSubmit; cleared at Stop)
    /// and its main thread's open tool calls (own PreToolUse → PostToolUse,
    /// capped at [`chimaera_agent::MAIN_CALLS_CAP`]). Agent communication
    /// says what a claude terminal is waiting on from these. Never on the wire.
    pub(crate) turn_started_ms: Option<u64>,
    pub(crate) main_calls: Vec<chimaera_agent::BlockingCall>,
}

/// The descriptive half of an attention edge, stashed by whichever surface
/// saw it (protocol event or hook) for the notice feed to read at the edge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NoticeNote {
    pub(crate) text: String,
    /// A structured question (claude AskUserQuestion / codex
    /// requestUserInput) rather than a tool permission — both put the
    /// session in `NeedsPermission`, but the notification words differ.
    pub(crate) question: bool,
}

/// Cap on notice text (a reply opening, a permission line): notifications
/// show two or three lines at most, and the record must stay small.
pub(crate) const NOTICE_TEXT_MAX: usize = 240;

/// Collapse `text` to one trimmed line of at most [`NOTICE_TEXT_MAX`] chars
/// (an ellipsis marks a cut). Markdown emphasis/heading markers are dropped —
/// an OS notification renders them literally.
pub(crate) fn notice_line(text: &str) -> String {
    let mut out = String::new();
    let mut count = 0;
    for word in text.split_whitespace() {
        // A word of only `#`s is a heading marker; "#123" is an issue ref.
        if word.chars().all(|c| c == '#') {
            continue;
        }
        let word = word.replace("**", "").replace('`', "");
        if word.is_empty() {
            continue;
        }
        let needed = word.chars().count() + usize::from(!out.is_empty());
        if count + needed > NOTICE_TEXT_MAX {
            let room = NOTICE_TEXT_MAX.saturating_sub(count + 1);
            if !out.is_empty() && room > 0 {
                out.push(' ');
            }
            out.extend(word.chars().take(room));
            out.push('…');
            return out;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&word);
        count += needed;
    }
    out
}

impl AgentRecord {
    /// The agent's latest word on its limits, folded from a `RateLimit`
    /// event. `resets_at` is epoch seconds on the streamed events; any other
    /// form (an ISO time) is kept as unknown.
    pub(crate) fn note_limit(&mut self, limit_reached: bool, resets_at: Option<&str>) {
        self.limit_reached = limit_reached;
        self.limit_resets_at = resets_at
            .filter(|_| limit_reached)
            .and_then(|at| at.trim().parse().ok());
    }

    /// Stalled at its account's limit as far as anyone knows: the agent said
    /// reached, and the reset it named has not passed. Past it the chat has
    /// most likely nothing to wait for, so a sign-in landing for some other
    /// reason must not restart it (and whatever it runs between turns); its
    /// own `/login` still does.
    pub(crate) fn stalled_at_limit(&self, now_secs: u64) -> bool {
        self.limit_reached && self.limit_resets_at.is_none_or(|at| now_secs < at)
    }
}

impl AgentRecord {
    pub(crate) fn new(key: String, kind: AgentKind) -> Self {
        AgentRecord {
            key,
            kind,
            state: AgentState::Unknown,
            transcript_path: None,
            spawn_cwd: None,
            custom_title: None,
            ai_title: None,
            first_prompt: None,
            resumed_from: None,
            lineage: Lineage::default(),
            native_id: None,
            // Until a spawn judges it: true where every chat shares the store.
            shares_conversations: matches!(kind, AgentKind::Claude | AgentKind::Codex),
            files_touched: Vec::new(),
            compute_ctx_delivered: false,
            signed_out_at_start: false,
            relaunch_after_turn: false,
            limit_reached: false,
            limit_resets_at: None,
            relaunch_for_sign_in: false,
            relaunch_mode: None,
            subagents: Vec::new(),
            now_line: None,
            usage: None,
            notice_note: None,
            reply_draft: String::new(),
            state_corrected: None,
            turn_started_ms: None,
            main_calls: Vec::new(),
        }
    }

    /// Follow the main thread's open tool calls from one of the session's
    /// OWN hooks (a subagent's hooks are its own calls, never the
    /// session's). A failed call fires no PostToolUse here, so it stays
    /// listed until the turn ends.
    pub(crate) fn note_main_call(&mut self, event: &str, payload: &serde_json::Value, now: u64) {
        use chimaera_agent::{BlockingCall, WaitKind};
        match event {
            "UserPromptSubmit" => {
                self.turn_started_ms = Some(now);
                self.main_calls.clear();
            }
            "PreToolUse" => {
                let Some(id) = payload.get("tool_use_id").and_then(|v| v.as_str()) else {
                    return;
                };
                if id.len() > 128
                    || self.main_calls.iter().any(|c| c.id == id)
                    || self.main_calls.len() >= chimaera_agent::MAIN_CALLS_CAP
                {
                    return;
                }
                let name = payload
                    .get("tool_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("a tool");
                let input = payload.get("tool_input");
                let said = |key: &str| {
                    input
                        .and_then(|i| i.get(key))
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                };
                let (kind, title) = match name {
                    "Agent" | "Task" => (WaitKind::Subagent, said("description")),
                    "Bash" | "PowerShell" => {
                        (WaitKind::Command, said("description").or(said("command")))
                    }
                    _ => (WaitKind::Tool, None),
                };
                self.turn_started_ms.get_or_insert(now);
                self.main_calls.push(BlockingCall {
                    id: id.to_string(),
                    kind,
                    title: title
                        .unwrap_or(name)
                        .chars()
                        .take(SMALL_STRING_MAX)
                        .collect(),
                    since_ms: now,
                });
            }
            "PostToolUse" => {
                if let Some(id) = payload.get("tool_use_id").and_then(|v| v.as_str()) {
                    self.main_calls.retain(|c| c.id != id);
                }
            }
            "Stop" | "StopFailure" | "Interrupt" | "SessionEnd" => {
                self.turn_started_ms = None;
                self.main_calls.clear();
            }
            _ => {}
        }
    }

    /// Stash the descriptive half of an attention edge (see [`NoticeNote`]).
    /// Blank text clears it — a note that says nothing must not outlive the
    /// edge it was meant for.
    pub(crate) fn set_notice_note(&mut self, text: &str, question: bool) {
        let text = notice_line(text);
        self.notice_note = (!text.is_empty()).then_some(NoticeNote { text, question });
    }

    /// Append streamed prose to the reply draft, keeping only its opening:
    /// a notification quotes how the reply starts, never the whole thing.
    pub(crate) fn append_reply(&mut self, chunk: &str) {
        // Byte-cheap guard first; the char count below is bounded by it.
        if self.reply_draft.len() >= NOTICE_TEXT_MAX * 4 {
            return;
        }
        let room = (NOTICE_TEXT_MAX + 1).saturating_sub(self.reply_draft.chars().count());
        self.reply_draft.extend(chunk.chars().take(room));
    }

    /// Record a subagent start: an already-known id refreshes its label in
    /// place; past the cap the OLDEST entry falls off (a stuck stale row
    /// must never block the live one). Returns whether anything changed.
    pub(crate) fn subagent_started(&mut self, id: &str, label: &str, started_at: u64) -> bool {
        let label: String = label.chars().take(SMALL_STRING_MAX).collect();
        if let Some(existing) = self.subagents.iter_mut().find(|s| s.id == id) {
            if existing.label == label {
                return false;
            }
            existing.label = label;
            return true;
        }
        if self.subagents.len() >= SUBAGENTS_CAP {
            self.subagents.remove(0);
        }
        self.subagents.push(SubagentInfo {
            id: id.to_string(),
            label,
            started_at,
        });
        true
    }

    /// Drop a subagent by id; returns whether it was present.
    pub(crate) fn subagent_stopped(&mut self, id: &str) -> bool {
        let before = self.subagents.len();
        self.subagents.retain(|s| s.id != id);
        self.subagents.len() != before
    }

    /// Record a file write: a re-touched path moves to the end (newest last),
    /// a new one appends, and the oldest entries fall off past the cap.
    /// Returns whether the list changed (re-touching the newest is a no-op).
    pub(crate) fn touch_file(&mut self, path: &str) -> bool {
        // Hooks on Windows report native paths; the list is wire data.
        #[cfg(windows)]
        let path = &chimaera_core::paths::wire_path_windows(path);
        if self.files_touched.last().is_some_and(|last| last == path) {
            return false;
        }
        if let Some(pos) = self.files_touched.iter().position(|p| p == path) {
            self.files_touched.remove(pos);
        }
        self.files_touched.push(path.to_string());
        if self.files_touched.len() > FILES_TOUCHED_CAP {
            self.files_touched.remove(0);
        }
        true
    }

    /// Display title: latest customTitle wins over latest aiTitle.
    pub(crate) fn title(&self) -> Option<&str> {
        self.custom_title.as_deref().or(self.ai_title.as_deref())
    }

    /// Display name, naming rule zero for agents: customTitle > the agent's
    /// own live terminal title > aiTitle > first prompt (truncated) > the
    /// agent binary name ("claude"/"codex"/"gemini").
    /// The OSC title is how `/rename` (and any in-TUI naming) propagates
    /// instantly without depending on semi-documented transcript records —
    /// found in the field when a `/rename git` left the row on its
    /// first-prompt name while the subtitle already showed "✳ git".
    pub(crate) fn display_name(&self, osc_title: Option<&str>) -> String {
        self.custom_title
            .clone()
            .or_else(|| osc_title.and_then(cleaned_osc_title))
            .or_else(|| self.ai_title.clone())
            .or_else(|| self.first_prompt.as_deref().map(truncate_prompt))
            .unwrap_or_else(|| self.kind.as_str().to_string())
    }

    /// The conversation id the agent reported for this session: an
    /// agent-reported [`Self::native_id`], else the transcript filename stem
    /// `claude --resume` accepts (hooks report the transcript as
    /// `<store>/<cwd-key>/<session-id>.jsonl`).
    pub(crate) fn resume_id(&self) -> Option<String> {
        self.native_id.clone().or_else(|| {
            self.transcript_path
                .as_ref()
                .and_then(|p| p.file_stem())
                .and_then(|s| s.to_str())
                .map(str::to_string)
        })
    }

    /// Whether the session row offers the chat/terminal switch (`view_switchable`).
    /// The chat and terminal must share the conversation store. Claude and
    /// Codex switch either way (a terminal with no known id opens a fresh
    /// chat, as it always has); an ACP agent's terminal switches only once
    /// its conversation id is known, since a chat started without one would
    /// leave the terminal's conversation behind.
    pub(crate) fn view_switchable(&self, on_chat: bool) -> bool {
        self.switchable_with(self.shares_conversations, on_chat)
    }

    /// [`Self::view_switchable`] with the store verdict given: the switch
    /// route judges a terminal's by the chat a switch would start now.
    pub(crate) fn switchable_with(&self, shares_conversations: bool, on_chat: bool) -> bool {
        shares_conversations
            && (on_chat
                || !self.kind.is_acp()
                || self.resume_id().is_some()
                || self.resumed_from.is_some())
    }
}

/// Claude's terminal title, stripped of its spark prefix; `None` for empty
/// or default titles that carry no session-specific information.
fn cleaned_osc_title(raw: &str) -> Option<String> {
    let t = raw
        .trim_start_matches(['✳', '✻', '*', '⏺'])
        .trim()
        .to_string();
    match t.as_str() {
        "" | "Claude Code" | "claude" => None,
        _ => Some(t),
    }
}

/// Provisional-title cap (chars); truncation backs off to a word boundary.
const PROMPT_TITLE_MAX: usize = 60;

/// Collapse whitespace and truncate to ~60 chars at a word boundary,
/// appending an ellipsis when anything was cut. Shared with the launcher's
/// resumable-session titles so both surfaces truncate identically.
pub(crate) fn truncate_prompt(prompt: &str) -> String {
    let flat = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= PROMPT_TITLE_MAX {
        return flat;
    }
    let mut out = String::new();
    for word in flat.split(' ') {
        let sep = usize::from(!out.is_empty());
        if out.chars().count() + sep + word.chars().count() > PROMPT_TITLE_MAX {
            break;
        }
        if sep == 1 {
            out.push(' ');
        }
        out.push_str(word);
    }
    if out.is_empty() {
        // A single giant word: hard-cut it.
        out = flat.chars().take(PROMPT_TITLE_MAX).collect();
    }
    out.push('…');
    out
}

/// The file path a PostToolUse payload touched, if its tool writes files.
/// Field names verified against real hook payloads: Write/Edit (and
/// MultiEdit, same tool family) carry `tool_input.file_path`; NotebookEdit
/// carries `tool_input.notebook_path`.
pub(crate) fn touched_file(payload: &serde_json::Value) -> Option<&str> {
    let field = match payload.get("tool_name")?.as_str()? {
        "Write" | "Edit" | "MultiEdit" => "file_path",
        "NotebookEdit" => "notebook_path",
        _ => return None,
    };
    payload
        .get("tool_input")?
        .get(field)?
        .as_str()
        .filter(|path| !path.is_empty())
}

/// The subagent identity in a `SubagentStart`/`SubagentStop` payload.
/// Verified shape (claude 2.1.20x): `agent_id` + `agent_type`; parsed
/// liberally (camelCase accepted, label optional) — `None` means an unknown
/// shape the caller logs and drops.
pub(crate) fn subagent_identity(payload: &serde_json::Value) -> Option<(&str, &str)> {
    let id = payload
        .get("agent_id")
        .or_else(|| payload.get("agentId"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())?;
    let label = payload
        .get("agent_type")
        .or_else(|| payload.get("agentType"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("subagent");
    Some((id, label))
}

/// The `now_line` update a hook event implies: `Some(Some(line))` replaces
/// it, `Some(None)` clears it (a turn boundary — the old line is stale),
/// `None` keeps the current one. Tool events yield the task's one-line
/// answer to "what is it doing": "edited foo.rs" beats "ran Edit".
pub(crate) fn now_line_update(event: &str, payload: &serde_json::Value) -> Option<Option<String>> {
    let tool = || {
        payload
            .get("tool_name")
            .and_then(|t| t.as_str())
            .filter(|t| !t.is_empty())
    };
    let line = |s: String| Some(Some(s.chars().take(SMALL_STRING_MAX).collect()));
    match event {
        "PreToolUse" => match touched_file(payload).and_then(file_basename) {
            Some(name) => line(format!("editing {name}")),
            None => tool().and_then(|t| line(format!("running {t}"))),
        },
        "PostToolUse" => match touched_file(payload).and_then(file_basename) {
            Some(name) => line(format!("edited {name}")),
            None => tool().and_then(|t| line(format!("ran {t}"))),
        },
        "SubagentStart" => {
            let (_, label) = subagent_identity(payload)?;
            line(format!("delegating to {label}"))
        }
        // A new prompt or a turn/session end: whatever the line said is over.
        "UserPromptSubmit" | "Stop" | "StopFailure" | "Interrupt" | "SessionEnd" => Some(None),
        _ => None,
    }
}

/// The path's final component, for the compact now-line.
fn file_basename(path: &str) -> Option<String> {
    std::path::Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
}

/// Parse a statusline-heartbeat payload into quantized usage. Liberal on
/// purpose — every field optional, unknown shapes yield an empty usage the
/// caller drops. Field names per the claude statusline stdin JSON
/// (`model.display_name`, `context_window.used_percentage`,
/// `cost.total_cost_usd`), with a tokens-ratio fallback for the percentage.
pub(crate) fn statusline_usage(payload: &serde_json::Value) -> AgentUsage {
    let model = payload
        .get("model")
        .and_then(|m| {
            m.get("display_name")
                .or_else(|| m.get("id"))
                .and_then(|v| v.as_str())
        })
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(SMALL_STRING_MAX).collect());
    let window = payload.get("context_window");
    let context_pct = window
        .and_then(|w| {
            w.get("used_percentage")
                .or_else(|| w.get("used_pct"))
                .and_then(|v| v.as_f64())
        })
        .or_else(|| {
            // Some builds report tokens, not a percentage.
            let used = window?.get("used_tokens")?.as_f64()?;
            let max = window?.get("max_tokens")?.as_f64()?;
            (max > 0.0).then(|| used / max * 100.0)
        })
        .filter(|p| p.is_finite())
        .map(|p| p.round().clamp(0.0, 100.0) as u8);
    let cost_cents = payload
        .get("cost")
        .and_then(|c| c.get("total_cost_usd"))
        .and_then(|v| v.as_f64())
        .filter(|c| c.is_finite() && (0.0..1e9).contains(c))
        .map(|c| (c * 100.0).round() as u64);
    AgentUsage {
        model,
        context_pct,
        cost_cents,
    }
}

/// Map a hook event to the agent state it implies, if any. `SessionEnd`
/// intentionally maps to `None`: the last state is kept, and the PTY exit
/// still reaps the whole session (a closed claude TUI vanishes). Nor does
/// `SessionStart`: its command hook runs for an idle session at startup and
/// resume, and after a `/compact` that may end no turn (Pass 69). Nor does
/// `SubagentStop`: Claude's own compaction fork fires one (typeless, with no
/// `SubagentStart`) and no `Stop` follows, and a background subagent's may
/// come after the session's `Stop` (Pass 70), so either would leave an idle
/// session reading "running". A subagent's stop that hands the session
/// work back is followed by the session's own tool hooks. Nor do
/// `PreCompact` / `PostCompact`: a `/compact` on an idle session fires both
/// and no `Stop` (neither is wired in `agents::HOOK_EVENTS` today; this keeps
/// wiring them from bringing the stuck "running" back). `Interrupt` is the
/// turn end of a stopped turn, which fires no `Stop` or `StopFailure`
/// (claude 2.1.341, Pass 85): a person's Stop is not a failure, so it reads
/// `Finished`, as a chat's interrupted `TurnAborted` does.
pub(crate) fn map_event(event: &str, payload: &serde_json::Value) -> Option<AgentState> {
    match event {
        "UserPromptSubmit" | "PreToolUse" | "PostToolUse" | "PostToolUseFailure"
        | "PostToolBatch" | "SubagentStart" => Some(AgentState::Running),
        "Notification" => {
            let kind = payload
                .get("notification_type")
                .and_then(|t| t.as_str())
                .unwrap_or("");
            let message = payload
                .get("message")
                .and_then(|m| m.as_str())
                .unwrap_or("");
            if kind == "permission_prompt" || message.contains("permission") {
                Some(AgentState::NeedsPermission)
            } else if kind == "idle_prompt" || message.contains("waiting for your input") {
                Some(AgentState::IdlePrompt)
            } else {
                None
            }
        }
        "Stop" | "Interrupt" => Some(AgentState::Finished),
        "StopFailure" => {
            let error_type = payload
                .get("error_type")
                .and_then(|t| t.as_str())
                .unwrap_or("");
            if matches!(error_type, "rate_limit" | "overloaded") {
                Some(AgentState::RateLimited)
            } else {
                Some(AgentState::Errored)
            }
        }
        _ => None,
    }
}

/// A stale "needs you" state that fresh transcript output invalidates. New
/// conversation content means the agent is actively producing — it is running,
/// not blocked on the user — so a `needs you` that no hook flipped back is
/// stale and gets cleared. This closes the gap where a long tool-free stretch
/// (streaming prose, or an auto-continuing agent that fires no
/// `UserPromptSubmit`) leaves the session pinned at `idle_prompt`/`errored`.
///
/// `NeedsPermission` and `Finished` are deliberately excluded: a pending
/// permission appends nothing to the transcript while it blocks, and a
/// finished run is meant to sit silently until its own next-turn hook.
pub(crate) fn cleared_by_output(state: AgentState) -> Option<AgentState> {
    matches!(state, AgentState::IdlePrompt | AgentState::Errored).then_some(AgentState::Running)
}

/// The record shapes [`apply_title_line`] acts on, as a cheap prefilter
/// shared by the live transcript tail and the launcher's resume scan — one
/// predicate, so the two can never drift. A superset by design: the real
/// parse in `apply_title_line` decides.
pub(crate) fn is_title_line(line: &str) -> bool {
    line.contains("\"customTitle\"") || line.contains("\"ai-title\"")
}

/// Apply one transcript line to the record's title fields. Returns whether
/// the effective title changed. Recognizes `{"type":"ai-title","aiTitle":..}`
/// records and any record carrying a top-level `customTitle` (string sets it,
/// null clears it). Shared with the launcher's resumable-session scan so the
/// live tail and the resume list resolve titles identically.
pub(crate) fn apply_title_line(line: &str, record: &mut AgentRecord) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
        return false;
    };
    let before = record.title().map(str::to_string);
    match value.get("customTitle") {
        Some(serde_json::Value::String(title)) => record.custom_title = Some(title.clone()),
        Some(serde_json::Value::Null) => record.custom_title = None,
        _ => {}
    }
    if value.get("type").and_then(|t| t.as_str()) == Some("ai-title") {
        if let Some(title) = value.get("aiTitle").and_then(|t| t.as_str()) {
            record.ai_title = Some(title.to_string());
        }
    }
    record.title() != before.as_deref()
}

#[cfg(test)]
mod tests {
    #[test]
    fn notice_line_drops_markup_but_keeps_issue_refs() {
        assert_eq!(
            notice_line("## Done\n\nFixed **#412** and `foo()`"),
            "Done Fixed #412 and foo()"
        );
        let long = "word ".repeat(100);
        let line = notice_line(&long);
        assert!(line.ends_with('…'));
        assert!(line.chars().count() <= NOTICE_TEXT_MAX + 1);
    }

    use super::*;

    /// One level: a thread's own thread names the thread's parent, and a
    /// reopened conversation is known by the id it first ran under.
    #[test]
    fn lineage_under_keeps_threads_one_level_deep() {
        let top = Lineage::default();
        let thread = Lineage::under("s-top", &top, false);
        assert_eq!(thread.parent.as_deref(), Some("s-top"));
        assert_eq!(thread.origin_of("s-thread"), "s-thread");
        let sibling = Lineage::under("s-thread", &thread, true);
        assert_eq!(sibling.parent.as_deref(), Some("s-top"));
        // Its parent has ended: the thread is a row of its own, and what is
        // started from it goes under it.
        let under_orphan = Lineage::under("s-thread", &thread, false);
        assert_eq!(under_orphan.parent.as_deref(), Some("s-thread"));

        let reopened = Lineage {
            origin: Some("s-first".into()),
            ..Lineage::default()
        };
        assert_eq!(reopened.origin_of("s-second"), "s-first");
        assert_eq!(
            Lineage::under("s-second", &reopened, false)
                .parent
                .as_deref(),
            Some("s-first")
        );
        assert_eq!(Lineage::from_json(Some(&thread.to_json())), thread);
        assert_eq!(Lineage::from_json(None), Lineage::default());
    }
    use serde_json::json;

    #[test]
    fn map_event_covers_contract() {
        let empty = json!({});
        assert_eq!(map_event("SessionStart", &empty), None);
        assert_eq!(
            map_event("UserPromptSubmit", &empty),
            Some(AgentState::Running)
        );
        assert_eq!(map_event("PreToolUse", &empty), Some(AgentState::Running));
        assert_eq!(map_event("Stop", &empty), Some(AgentState::Finished));
        // The payloads live 2.1.341 posts for a terminal's Esc and a deny
        // that stops the turn: every reason is a turn over (Pass 85).
        for reason in ["stop", "permission_denied", "rewind"] {
            let interrupt = json!({"hook_event_name": "Interrupt", "source": "user",
                "reason": reason, "via": "terminal", "prompt_id": "p-1"});
            assert_eq!(
                map_event("Interrupt", &interrupt),
                Some(AgentState::Finished),
                "{reason}"
            );
        }
        assert_eq!(map_event("Interrupt", &empty), Some(AgentState::Finished));
        assert_eq!(
            map_event("StopFailure", &json!({"error_type": "rate_limit"})),
            Some(AgentState::RateLimited)
        );
        assert_eq!(
            map_event("StopFailure", &json!({"error_type": "overloaded"})),
            Some(AgentState::RateLimited)
        );
        assert_eq!(
            map_event("StopFailure", &json!({"error_type": "server_error"})),
            Some(AgentState::Errored)
        );
        assert_eq!(map_event("StopFailure", &empty), Some(AgentState::Errored));
        assert_eq!(
            map_event(
                "Notification",
                &json!({"notification_type": "permission_prompt"})
            ),
            Some(AgentState::NeedsPermission)
        );
        assert_eq!(
            map_event("Notification", &json!({"notification_type": "idle_prompt"})),
            Some(AgentState::IdlePrompt)
        );
        assert_eq!(
            map_event(
                "Notification",
                &json!({"message": "Claude needs your permission to use Bash"})
            ),
            Some(AgentState::NeedsPermission)
        );
        assert_eq!(
            map_event(
                "Notification",
                &json!({"notification_type": "auth_success"})
            ),
            None
        );
        assert_eq!(map_event("SessionEnd", &empty), None);
        assert_eq!(map_event("SomethingNew", &empty), None);
    }

    #[test]
    fn a_subagent_stop_sets_no_state() {
        // A background subagent's stop, after the session's own Stop.
        assert_eq!(
            map_event(
                "SubagentStop",
                &json!({"agent_id": "a7a0", "agent_type": "general-purpose"})
            ),
            None
        );
        // Claude's compaction fork (captured, claude 2.1.332 `/compact`): an
        // id, an empty type, the summary as its last message. An idle
        // session stays idle.
        let compaction = json!({
            "hook_event_name": "SubagentStop",
            "agent_id": "aeed33fa446d963dd",
            "agent_type": "",
            "stop_hook_active": false,
            "last_assistant_message": "<analysis>\nThe conversation is very short.",
            "background_tasks": [],
            "session_crons": []
        });
        assert_eq!(map_event("SubagentStop", &compaction), None);
        assert_eq!(map_event("SubagentStop", &json!({})), None);
        // `/compact` on an idle session fires both, and no Stop.
        assert_eq!(map_event("PreCompact", &json!({"trigger": "manual"})), None);
        assert_eq!(
            map_event("PostCompact", &json!({"trigger": "manual"})),
            None
        );
    }

    #[test]
    fn fresh_output_clears_only_stale_waiting_states() {
        // A "needs you" that no hook cleared is stale once the agent resumes
        // writing to the transcript — it is running again.
        assert_eq!(
            cleared_by_output(AgentState::IdlePrompt),
            Some(AgentState::Running)
        );
        assert_eq!(
            cleared_by_output(AgentState::Errored),
            Some(AgentState::Running)
        );
        // A pending permission writes no transcript while it blocks, and a
        // finished run stays silent: neither is cleared by output alone.
        assert_eq!(cleared_by_output(AgentState::NeedsPermission), None);
        assert_eq!(cleared_by_output(AgentState::Finished), None);
        // States that are not "needs you" are left untouched.
        assert_eq!(cleared_by_output(AgentState::Running), None);
        assert_eq!(cleared_by_output(AgentState::RateLimited), None);
        assert_eq!(cleared_by_output(AgentState::Unknown), None);
    }

    #[test]
    fn touched_file_reads_the_right_field_per_tool() {
        // Shaped like real claude 2.1.196 PostToolUse payloads.
        let payload = json!({
            "hook_event_name": "PostToolUse",
            "tool_name": "Write",
            "tool_input": {"file_path": "/w/a.rs", "content": "hi"},
        });
        assert_eq!(touched_file(&payload), Some("/w/a.rs"));
        let payload = json!({
            "tool_name": "Edit",
            "tool_input": {"file_path": "/w/b.rs", "old_string": "x", "new_string": "y"},
        });
        assert_eq!(touched_file(&payload), Some("/w/b.rs"));
        let payload = json!({
            "tool_name": "MultiEdit",
            "tool_input": {"file_path": "/w/c.rs", "edits": []},
        });
        assert_eq!(touched_file(&payload), Some("/w/c.rs"));
        let payload = json!({
            "tool_name": "NotebookEdit",
            "tool_input": {"notebook_path": "/w/d.ipynb", "new_source": ""},
        });
        assert_eq!(touched_file(&payload), Some("/w/d.ipynb"));
        // Non-writing tools, wrong field, empty path, missing input: no touch.
        assert_eq!(
            touched_file(&json!({"tool_name": "Bash", "tool_input": {"command": "ls"}})),
            None
        );
        assert_eq!(
            touched_file(&json!({"tool_name": "Write", "tool_input": {"notebook_path": "/x"}})),
            None
        );
        assert_eq!(
            touched_file(&json!({"tool_name": "Write", "tool_input": {"file_path": ""}})),
            None
        );
        assert_eq!(touched_file(&json!({"tool_name": "Write"})), None);
        assert_eq!(touched_file(&json!({})), None);
    }

    #[test]
    fn touch_file_dedupes_orders_and_caps() {
        let mut record = AgentRecord::new("k".into(), AgentKind::Claude);
        assert!(record.touch_file("/w/a"));
        assert!(record.touch_file("/w/b"));
        // Re-touching the newest entry changes nothing.
        assert!(!record.touch_file("/w/b"));
        assert_eq!(record.files_touched, ["/w/a", "/w/b"]);
        // Re-touching an older entry moves it to the end (newest last).
        assert!(record.touch_file("/w/a"));
        assert_eq!(record.files_touched, ["/w/b", "/w/a"]);
        // The cap drops the oldest entries, keeping the newest 100.
        for i in 0..150 {
            record.touch_file(&format!("/w/f{i}"));
        }
        assert_eq!(record.files_touched.len(), FILES_TOUCHED_CAP);
        assert_eq!(record.files_touched.first().unwrap(), "/w/f50");
        assert_eq!(record.files_touched.last().unwrap(), "/w/f149");
    }

    #[test]
    fn subagent_set_dedupes_caps_and_stops() {
        let mut record = AgentRecord::new("k".into(), AgentKind::Claude);
        assert!(record.subagent_started("a1", "Explore", 10));
        assert!(record.subagent_started("a2", "Plan", 20));
        // Same id, same label: no change. Same id, new label: refreshed.
        assert!(!record.subagent_started("a1", "Explore", 30));
        assert!(record.subagent_started("a1", "Explore v2", 30));
        assert_eq!(record.subagents.len(), 2);
        assert_eq!(record.subagents[0].started_at, 10); // start time kept
                                                        // Stop removes by id; a second stop is a no-op.
        assert!(record.subagent_stopped("a1"));
        assert!(!record.subagent_stopped("a1"));
        assert_eq!(record.subagents.len(), 1);
        // The cap drops the OLDEST entry, never blocks the live one.
        for i in 0..40 {
            record.subagent_started(&format!("s{i}"), "w", i);
        }
        assert_eq!(record.subagents.len(), SUBAGENTS_CAP);
        assert_eq!(record.subagents.last().unwrap().id, "s39");
    }

    #[test]
    fn subagent_identity_is_liberal_but_requires_an_id() {
        assert_eq!(
            subagent_identity(&json!({"agent_id": "a1", "agent_type": "Explore"})),
            Some(("a1", "Explore"))
        );
        // camelCase accepted; a missing label falls back generically.
        assert_eq!(
            subagent_identity(&json!({"agentId": "a2"})),
            Some(("a2", "subagent"))
        );
        // No id (or an empty one): unknown shape, caller logs and drops.
        assert_eq!(subagent_identity(&json!({"agent_type": "Explore"})), None);
        assert_eq!(subagent_identity(&json!({"agent_id": ""})), None);
    }

    #[test]
    fn now_line_tracks_tools_and_clears_on_boundaries() {
        let edit = json!({"tool_name": "Edit", "tool_input": {"file_path": "/w/src/foo.rs"}});
        assert_eq!(
            now_line_update("PreToolUse", &edit),
            Some(Some("editing foo.rs".into()))
        );
        assert_eq!(
            now_line_update("PostToolUse", &edit),
            Some(Some("edited foo.rs".into()))
        );
        let bash = json!({"tool_name": "Bash", "tool_input": {"command": "ls"}});
        assert_eq!(
            now_line_update("PreToolUse", &bash),
            Some(Some("running Bash".into()))
        );
        assert_eq!(
            now_line_update("PostToolUse", &bash),
            Some(Some("ran Bash".into()))
        );
        assert_eq!(
            now_line_update(
                "SubagentStart",
                &json!({"agent_id": "a", "agent_type": "Explore"})
            ),
            Some(Some("delegating to Explore".into()))
        );
        // Turn boundaries clear; everything else keeps the current line.
        for boundary in [
            "UserPromptSubmit",
            "Stop",
            "StopFailure",
            "Interrupt",
            "SessionEnd",
        ] {
            assert_eq!(now_line_update(boundary, &json!({})), Some(None));
        }
        assert_eq!(now_line_update("Notification", &json!({})), None);
        assert_eq!(now_line_update("PreToolUse", &json!({})), None);
        // Long values are capped — these strings ride every snapshot.
        let long = json!({"tool_name": "x".repeat(500)});
        let line = now_line_update("PreToolUse", &long).unwrap().unwrap();
        assert!(line.chars().count() <= SMALL_STRING_MAX);
    }

    #[test]
    fn statusline_usage_quantizes_and_tolerates_unknown_shapes() {
        // The documented statusline stdin shape.
        let usage = statusline_usage(&json!({
            "hook_event_name": "Status",
            "model": {"id": "claude-opus-4", "display_name": "Opus"},
            "context_window": {"used_percentage": 41.7},
            "cost": {"total_cost_usd": 0.1249},
        }));
        assert_eq!(usage.model.as_deref(), Some("Opus"));
        assert_eq!(usage.context_pct, Some(42)); // whole percent
        assert_eq!(usage.cost_cents, Some(12)); // whole cents
        assert_eq!(
            usage.to_json(),
            json!({"model": "Opus", "context_pct": 42, "cost_usd": 0.12})
        );
        // Tokens-ratio fallback; model id when no display name.
        let usage = statusline_usage(&json!({
            "model": {"id": "claude-sonnet-4"},
            "context_window": {"used_tokens": 50_000, "max_tokens": 200_000},
        }));
        assert_eq!(usage.model.as_deref(), Some("claude-sonnet-4"));
        assert_eq!(usage.context_pct, Some(25));
        assert_eq!(usage.cost_cents, None);
        // Hostile/odd values are clamped or dropped, never trusted.
        let usage = statusline_usage(&json!({
            "context_window": {"used_percentage": 1e12},
            "cost": {"total_cost_usd": -3.0},
        }));
        assert_eq!(usage.context_pct, Some(100));
        assert_eq!(usage.cost_cents, None);
        // Unknown shape: empty, and the caller drops it.
        assert!(statusline_usage(&json!({"whatever": true})).is_empty());
        assert!(statusline_usage(&json!("not an object")).is_empty());
    }

    #[test]
    fn titles_latest_custom_wins_over_latest_ai() {
        let mut record = AgentRecord::new("k".into(), AgentKind::Claude);
        assert!(apply_title_line(
            r#"{"type":"ai-title","aiTitle":"First ai","sessionId":"x"}"#,
            &mut record
        ));
        assert_eq!(record.title(), Some("First ai"));
        assert!(apply_title_line(
            r#"{"type":"custom-title","customTitle":"Mine"}"#,
            &mut record
        ));
        assert_eq!(record.title(), Some("Mine"));
        // A later ai-title is recorded but does not displace the custom title.
        assert!(!apply_title_line(
            r#"{"type":"ai-title","aiTitle":"Second ai"}"#,
            &mut record
        ));
        assert_eq!(record.title(), Some("Mine"));
        // Clearing the custom title falls back to the latest ai title.
        assert!(apply_title_line(r#"{"customTitle":null}"#, &mut record));
        assert_eq!(record.title(), Some("Second ai"));
        // Garbage lines are ignored.
        assert!(!apply_title_line("not json", &mut record));
    }

    #[test]
    fn display_name_resolution_chain() {
        let mut record = AgentRecord::new("k".into(), AgentKind::Claude);
        assert_eq!(record.display_name(None), "claude");
        record.first_prompt = Some("fix the flaky tests".into());
        assert_eq!(record.display_name(None), "fix the flaky tests");
        record.ai_title = Some("Fixing tests".into());
        assert_eq!(record.display_name(None), "Fixing tests");
        // Claude's live terminal title (e.g. after /rename) outranks aiTitle
        // and the first prompt; spark prefixes are stripped and default
        // titles carry no information.
        assert_eq!(record.display_name(Some("✳ git")), "git");
        assert_eq!(record.display_name(Some("✳ Claude Code")), "Fixing tests");
        assert_eq!(record.display_name(Some("  ")), "Fixing tests");
        record.custom_title = Some("My run".into());
        assert_eq!(record.display_name(Some("✳ git")), "My run");
    }

    #[test]
    fn a_limit_stalls_a_chat_until_the_agent_or_its_reset_time_says_otherwise() {
        let mut record = AgentRecord::new("key".into(), AgentKind::Claude);
        assert!(!record.stalled_at_limit(100));
        // Reached, with the reset the streamed events name (epoch seconds).
        record.note_limit(true, Some("200"));
        assert!(record.stalled_at_limit(100));
        assert!(!record.stalled_at_limit(200), "its reset has passed");
        // A time in another form is unknown, never "already reset".
        record.note_limit(true, Some("2026-11-26T18:00:00Z"));
        assert_eq!(record.limit_resets_at, None);
        assert!(record.stalled_at_limit(u64::MAX));
        record.note_limit(true, None);
        assert!(record.stalled_at_limit(u64::MAX));
        // The next request that went through: latest wins.
        record.note_limit(false, Some("900"));
        assert!(!record.stalled_at_limit(100));
        assert_eq!(record.limit_resets_at, None);
    }

    #[test]
    fn truncate_prompt_cuts_at_word_boundaries() {
        // Short prompts pass through (whitespace collapsed).
        assert_eq!(truncate_prompt("short prompt"), "short prompt");
        assert_eq!(
            truncate_prompt("  collapse \n\t whitespace  "),
            "collapse whitespace"
        );
        // Long prompts are cut at a word boundary near 60 chars, with an
        // ellipsis marking the cut.
        let out = truncate_prompt(&"word ".repeat(30));
        assert!(out.chars().count() <= PROMPT_TITLE_MAX + 1, "{out}");
        assert!(out.ends_with(" word…"), "{out}");
        // A single giant token is hard-cut rather than dropped.
        let out = truncate_prompt(&"x".repeat(200));
        assert_eq!(out.chars().count(), PROMPT_TITLE_MAX + 1);
        assert!(out.ends_with('…'));
    }
}
