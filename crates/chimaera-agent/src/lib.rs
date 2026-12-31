//! Structured agent-session engine (Tier B).
//!
//! Drives coding agents through their structured protocols instead of a PTY:
//! Claude Code over bidirectional `stream-json` (the surface the official
//! VS Code extension speaks) and Codex over `codex app-server` JSON-RPC.
//! Both are newline-delimited JSON over the child's stdio.
//!
//! Neither wire format carries a stability guarantee, so every client here is
//! written against a pinned, live-verified CLI version (`TESTED_*_VERSION` in
//! each module) and the repo's `just chat-smoke` runs the `tests/live.rs`
//! suite against the real installed binaries. Run it whenever these modules
//! change — hermetic tests cannot catch upstream protocol drift.
//!
//! [`ChatManager`] is this crate's `SessionManager` equivalent: an id-keyed
//! registry of live structured sessions, each one a driver task (child
//! process + protocol translation) feeding a pump that assigns sequence
//! numbers, journals every event, and fans out to attached clients.
#![cfg_attr(
    test,
    allow(
        clippy::disallowed_methods,
        reason = "unit tests spawn under the test runner's console and may use std's canonicalize and home; production code is linted in the non-test build"
    )
)]

pub mod acp;
pub mod autonomy;
pub mod capabilities;
pub mod claude;
pub mod codex;
pub mod cron;
pub mod cursor_launcher;
pub mod driver;
pub mod elicitation;
pub mod journal;
pub mod model;
pub mod native_ui;
pub mod ndjson;
pub mod subagent;
pub mod transcript;

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use tokio::sync::{broadcast, mpsc, watch};

use driver::{AgentAdapter, DriverExit, DriverIo, SpawnSpec};
use journal::{Journal, JournalIndex, SeqEvent};
use model::{AgentCommand, AgentEvent, ModelInfo};
use native_ui::{NativeUiCommand, NativeUiEvent, UI_EVENT_QUEUE, UI_QUEUE};

/// Called after every journaled event (server: derive AgentState, poke the
/// event bus). Runs on the pump task — keep it cheap.
pub type EventHook = Box<dyn Fn(&str, &Arc<SeqEvent>) + Send + Sync>;
/// Called once when a driver ends (server: settle failed startup or retire).
pub type ExitHook = Box<dyn Fn(&str, &DriverExit) + Send + Sync>;
/// Called when a command arrives for a session that is asleep (server:
/// start its process again). May fire more than once per wake; never blocks.
pub type WakeHook = Box<dyn Fn(&str) + Send + Sync>;

/// Bounded channels: an unresponsive driver stalls its callers instead of
/// growing queues (login-node discipline).
/// How long a subagent-transcript read waits on the live driver. The
/// answer is one local RPC; past this the view shows the failure and retries.
const SUBAGENT_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
const CMD_QUEUE: usize = 32;
const EVENT_QUEUE: usize = 256;
// A fresh driver's queue takes the process-start resets (`ChatManager::spawn`)
// with `try_send`: three level-sets plus every stranded waiting message.
const _: () = assert!(3 + journal::WAITING_CAP <= EVENT_QUEUE);
const BROADCAST_QUEUE: usize = 256;
/// Bulk Send payload retained across the manager channel and either driver's
/// pending FIFO. This is deliberately far below the daemon's ~150 MiB RSS
/// target; one maximum browser send is ~8.25 MiB.
pub const RETAINED_SEND_BYTES_MAX: usize = 32 * 1024 * 1024;
/// A second dimension for empty/tiny sends, which otherwise consume little of
/// the byte budget but still grow driver metadata and journal work forever.
pub const RETAINED_SENDS_MAX: usize = 64;

/// A valid command was refused because this session already holds the maximum
/// amount of undelivered user input. Transports should report this as a
/// recoverable one-command failure, not as a dead driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommandQueueFull;

impl fmt::Display for CommandQueueFull {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "queued input limit reached ({} MiB or {} messages); wait for delivery or cancel a queued message",
            RETAINED_SEND_BYTES_MAX / (1024 * 1024),
            RETAINED_SENDS_MAX
        )
    }
}

impl std::error::Error for CommandQueueFull {}

#[derive(Clone, Debug)]
struct SendReservation {
    token: u64,
    bytes: usize,
    /// Who sent it when the daemon did so itself (`UserMessage.origin`),
    /// stamped onto the driver's echo — the one event this reservation pairs
    /// with, so neither driver has to carry the tag.
    origin: Option<&'static str>,
    /// The caller-minted delivery key (`SendIfRunning`). Such a send may be
    /// settled with no echo at all (`Dropped`: no turn to join), so it pairs
    /// by key, never by FIFO position — a later send's echo must not take
    /// its reservation, nor its origin.
    send_id: Option<String>,
}

#[derive(Default)]
struct CommandBudget {
    bytes: usize,
    sends: usize,
    next_token: u64,
    /// Commands accepted by the manager but not echoed by the driver yet.
    unassigned: VecDeque<SendReservation>,
    /// Driver-held sends, keyed by the delivery id resolved in the journal.
    queued: HashMap<String, SendReservation>,
}

impl CommandBudget {
    fn reserve(
        &mut self,
        bytes: usize,
        origin: Option<&'static str>,
        send_id: Option<String>,
    ) -> Result<u64, CommandQueueFull> {
        if self.sends >= RETAINED_SENDS_MAX
            || bytes > RETAINED_SEND_BYTES_MAX.saturating_sub(self.bytes)
        {
            return Err(CommandQueueFull);
        }
        let token = self.next_token;
        self.next_token = self.next_token.wrapping_add(1);
        self.bytes = self.bytes.saturating_add(bytes);
        self.sends = self.sends.saturating_add(1);
        self.unassigned.push_back(SendReservation {
            token,
            bytes,
            origin,
            send_id,
        });
        Ok(token)
    }

    /// The reservation an echo with delivery key `id` pairs with: the keyed
    /// one when the caller minted that key, else the oldest unkeyed one.
    fn take_for_echo(&mut self, id: &str) -> Option<SendReservation> {
        let pos = self
            .unassigned
            .iter()
            .position(|r| r.send_id.as_deref() == Some(id))
            .or_else(|| self.unassigned.iter().position(|r| r.send_id.is_none()))?;
        self.unassigned.remove(pos)
    }

    fn release(&mut self, reservation: SendReservation) {
        self.bytes = self.bytes.saturating_sub(reservation.bytes);
        self.sends = self.sends.saturating_sub(1);
    }

    fn release_unassigned(&mut self, token: u64) {
        if let Some(pos) = self.unassigned.iter().position(|r| r.token == token) {
            if let Some(reservation) = self.unassigned.remove(pos) {
                self.release(reservation);
            }
        }
    }

    /// Pair a Send echo with its reservation. Mutable so the echo can take
    /// the reservation's origin before it is journaled.
    fn observe(&mut self, event: &mut AgentEvent) {
        match event {
            // Command-originated Send echoes always carry their driver-minted
            // delivery id. Id-less UserMessages come from transcript import
            // or permission-denial feedback and must not consume the next
            // reservation waiting for a real Send echo.
            AgentEvent::UserMessage {
                id: Some(id),
                queued,
                origin,
                ..
            } => {
                let Some(reservation) = self.take_for_echo(id) else {
                    return;
                };
                if origin.is_none() {
                    *origin = reservation.origin.map(str::to_string);
                }
                if *queued {
                    if let Some(previous) = self.queued.remove(id) {
                        self.release(previous);
                    }
                    self.queued.insert(id.clone(), reservation);
                    return;
                }
                // An immediately delivered send cannot leave bulk input in a
                // driver FIFO.
                self.release(reservation);
            }
            AgentEvent::UserMessageUpdate { id, .. } => {
                if let Some(reservation) = self.queued.remove(id) {
                    self.release(reservation);
                } else if let Some(pos) = self
                    .unassigned
                    .iter()
                    .position(|r| r.send_id.as_deref() == Some(id.as_str()))
                {
                    // A keyed send settled without ever being echoed.
                    if let Some(reservation) = self.unassigned.remove(pos) {
                        self.release(reservation);
                    }
                }
            }
            AgentEvent::Exited { .. } => self.clear(),
            _ => {}
        }
    }

    fn clear(&mut self) {
        self.bytes = 0;
        self.sends = 0;
        self.unassigned.clear();
        self.queued.clear();
    }
}

/// Cancellation-safe ownership of a reservation that has not reached the
/// driver channel yet. Dropping an async `command` future while `send().await`
/// is backpressured must release its quota just like an explicit send error.
struct EnqueueReservation<'a> {
    budget: &'a Mutex<CommandBudget>,
    token: Option<u64>,
}

impl EnqueueReservation<'_> {
    fn disarm(&mut self) {
        self.token = None;
    }
}

impl Drop for EnqueueReservation<'_> {
    fn drop(&mut self) {
        if let Some(token) = self.token {
            self.budget
                .lock()
                .expect("command budget lock")
                .release_unassigned(token);
        }
    }
}

/// The wire form of a path (`chimaera_core::paths::wire_path`): forward
/// slashes and no `\\?\` prefix on Windows; Unix serializes as before.
#[cfg(windows)]
fn serialize_wire_path<S: serde::Serializer>(
    path: &std::path::Path,
    s: S,
) -> Result<S::Ok, S::Error> {
    s.serialize_str(&chimaera_core::paths::wire_path(path))
}

impl ChatInfo {
    /// Whether an agent process is running for the session: a sleeping
    /// session is `alive` without one.
    pub fn has_process(&self) -> bool {
        self.alive && !self.asleep
    }
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct ChatInfo {
    pub id: String,
    pub agent: String,
    #[cfg_attr(windows, serde(serialize_with = "serialize_wire_path"))]
    pub cwd: PathBuf,
    pub created_at_ms: u64,
    pub alive: bool,
    /// The chat is open but has no agent process: it was idle, so its
    /// process was stopped, and the next command starts one that resumes the
    /// native conversation. `alive` stays true — nothing about the chat
    /// ended. Additive.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub asleep: bool,
    pub exit_status: Option<i32>,
    /// The agent's own session/thread id — the toggle's resume handle.
    pub native_session_id: Option<String>,
    pub model: Option<String>,
    pub current_mode: Option<String>,
    pub pending_permission: bool,
    /// Latest `SessionStatus` fold (latest-wins): the agent's own post-turn
    /// status line, `None` until one arrives. Additive wire fields — old
    /// clients ignore them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_category: Option<String>,
    /// The latest status flagged "waiting on the user"; cleared when a new
    /// turn starts (the user acted) so it never badges a running session.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub status_needs_action: bool,
    /// The session's Remote Control page (claude `session_url`) while the
    /// bridge is connecting/connected — the rail's "take it with you" badge.
    /// `None` when off, refused, or the process is gone. Additive.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_control_url: Option<String>,
    /// How many process-owned jobs are still running outside the parent turn:
    /// backgrounded Bash/workflows plus cross-turn delegated agents.
    ///
    /// A count, not the set: this rides the session-list snapshot to every
    /// window on every change, and the surfaces that read it (the rail glyph,
    /// a dashboard card with no warm store) only need "is work still going".
    /// Anything wanting the rows themselves is attached to the chat socket,
    /// where the full level-set already lives. Cross-turn by nature — it
    /// survives turn ends and dies with the process.
    pub background_running: usize,
    /// When the agent next resumes itself (claude: a wakeup or a session
    /// job), and what it said it will do — the rail's "not finished" cue and
    /// the hold on the turn-end notice. A glance, not the set: the rows live
    /// on the chat socket's `Schedule` level-set. `None` when nothing is
    /// scheduled or the process is gone. Additive.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_wake: Option<NextWake>,
    /// The goal as it stands (objective + the agent's own status word), for
    /// rows and cards with no warm store. `None` without one. Additive.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal: Option<GoalBrief>,
    /// The task list at a glance (done of total, the step in progress), for
    /// rows and cards with no warm store; the entries live on the chat
    /// socket's `Plan` level-set. `None` without a plan or once the process
    /// is gone. Additive.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlanBrief>,
    /// The agent's open items as they stand (the latest `OpenItems`), whole:
    /// at most [`model::OPEN_ITEMS_CAP`], each capped. Empty without any or
    /// once the process is gone. Additive.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub open_items: Vec<model::OpenItem>,
    /// The conversation's own auto-compact pick: the reopened parent's at
    /// spawn (`SpawnSpec::conversation_auto_compact`), then the user's
    /// latest. Recorded under each native id the session reports, so a
    /// fork or rewind branch inherits it. Daemon-internal, never on the
    /// wire.
    #[serde(skip)]
    pub conversation_auto_compact: Option<bool>,
    /// The driver takes `SendIfRunning` into a running turn (its
    /// capabilities list `send_if_running`): agent communication steers a
    /// message to it mid-turn instead of holding it for the turn's end.
    /// Folded from the latest `Capabilities`. Daemon-internal, never on the
    /// wire.
    #[serde(skip)]
    pub steers_running: bool,
}

/// [`ChatInfo::next_wake`].
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct NextWake {
    /// Epoch ms of the earliest known run; `None` when the only items are
    /// jobs whose next run is unknown.
    pub at_ms: Option<u64>,
    /// When the wait for `at_ms` began (a wakeup's scheduling time) — a
    /// countdown's full span; `None` for a job.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_ms: Option<u64>,
    /// The agent's words for it: a wakeup's reason, a job's prompt.
    pub label: String,
    /// Scheduled items in all (one wakeup plus the jobs).
    pub count: usize,
}

/// [`ChatInfo::goal`].
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct GoalBrief {
    pub objective: String,
    pub status: String,
}

/// [`ChatInfo::plan`].
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct PlanBrief {
    pub done: usize,
    pub total: usize,
    /// The in-progress entry's text, capped at [`PLAN_BRIEF_CURRENT_MAX`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    /// The step that comes after it, as the Tasks card's `advance` picks
    /// it: the first to-do after the in-progress entry, else the first to-do
    /// anywhere; with nothing in progress, the first to-do. Same cap.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
    /// The whole list in order, each step's text at most
    /// [`PLAN_BRIEF_STEP_MAX`], the first [`PLAN_BRIEF_STEPS_MAX`] steps
    /// (`total` counts them all): what the dashboard unfolds under a chat's
    /// row without opening its transcript. Additive.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<PlanStep>,
}

/// One entry of [`PlanBrief::steps`].
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct PlanStep {
    pub text: String,
    pub status: model::PlanStatus,
}

/// Cap on [`PlanBrief::current`].
pub const PLAN_BRIEF_CURRENT_MAX: usize = 200;
/// Caps on [`PlanBrief::steps`]: it rides every roster row, as
/// `open_items` does, so a long plan costs at most about 2 KB a chat.
pub const PLAN_BRIEF_STEPS_MAX: usize = 16;
pub const PLAN_BRIEF_STEP_MAX: usize = 120;

impl PlanBrief {
    /// `None` for an empty plan: a cleared list is no plan.
    pub fn of(entries: &[model::PlanEntry]) -> Option<Self> {
        if entries.is_empty() {
            return None;
        }
        let todo = |e: &&model::PlanEntry| e.status == model::PlanStatus::Todo;
        let current = entries
            .iter()
            .position(|e| e.status == model::PlanStatus::InProgress);
        let next = current
            .and_then(|i| entries[i + 1..].iter().find(todo))
            .or_else(|| entries.iter().find(todo))
            .map(|e| model::truncate_label(&e.content, PLAN_BRIEF_CURRENT_MAX));
        Some(PlanBrief {
            done: entries
                .iter()
                .filter(|e| e.status == model::PlanStatus::Done)
                .count(),
            total: entries.len(),
            current: current
                .map(|i| model::truncate_label(&entries[i].content, PLAN_BRIEF_CURRENT_MAX)),
            next,
            steps: entries
                .iter()
                .take(PLAN_BRIEF_STEPS_MAX)
                .map(|e| PlanStep {
                    text: model::truncate_label(&e.content, PLAN_BRIEF_STEP_MAX),
                    status: e.status,
                })
                .collect(),
        })
    }
}

impl NextWake {
    fn of(wakeup: Option<&model::ScheduledWakeup>, jobs: &[model::ScheduledJob]) -> Option<Self> {
        let count = usize::from(wakeup.is_some()) + jobs.len();
        if count == 0 {
            return None;
        }
        let mut next: Option<(u64, Option<u64>, String)> =
            wakeup.map(|w| (w.at_ms, Some(w.scheduled_at_ms), w.reason.clone()));
        for job in jobs {
            if let Some(at) = job.next_at_ms {
                if next.as_ref().is_none_or(|(n, _, _)| at < *n) {
                    next = Some((at, None, job.prompt.clone()));
                }
            }
        }
        let (at_ms, from_ms, label) = match next {
            Some((at, from, label)) => (Some(at), from, label),
            None => (
                None,
                None,
                jobs.first().map(|j| j.prompt.clone()).unwrap_or_default(),
            ),
        };
        Some(NextWake {
            at_ms,
            from_ms,
            label: model::truncate_label(&label, 200),
            count,
        })
    }
}

/// Private detail behind [`ChatInfo::background_running`]. The session-list
/// wire only needs a count, but the pump must keep the two independent sources
/// separate so a Claude background-task level-set cannot overwrite Codex
/// delegated agents (or vice versa), and keyed agent upserts never double
/// count.
#[derive(Default)]
struct BackgroundWork {
    tasks: usize,
    agents: HashSet<String>,
}

impl BackgroundWork {
    fn observe(&mut self, ev: &AgentEvent) -> usize {
        use model::{ToolKind, ToolStatus, BG_TASKS_CAP};

        match ev {
            AgentEvent::BackgroundTasks { tasks, .. } => {
                self.tasks = tasks.iter().filter(|task| task.status == "running").count();
            }
            AgentEvent::ToolCall {
                id,
                kind: ToolKind::Agent,
                status: ToolStatus::Pending | ToolStatus::InProgress,
                cross_turn: true,
                ..
            } => {
                // Codex already caps its live registry, but keep this generic
                // fold independently bounded if another driver adopts the
                // additive flag later.
                if self.agents.contains(id) || self.agents.len() < BG_TASKS_CAP {
                    self.agents.insert(id.clone());
                }
            }
            AgentEvent::ToolCallUpdate {
                id,
                status: ToolStatus::Completed | ToolStatus::Failed,
                ..
            } => {
                self.agents.remove(id);
            }
            AgentEvent::Exited { .. } | AgentEvent::Asleep => {
                self.tasks = 0;
                self.agents.clear();
            }
            _ => {}
        }
        self.tasks.saturating_add(self.agents.len())
    }
}

/// What a running turn's main thread is blocked on — the step a message
/// carried "at its next step" waits for (agent communication reports it, and
/// frees a Claude turn stuck on a foreground subagent; PROTOCOL.md Pass 44).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitKind {
    /// A foreground subagent call (claude `Agent`/`Task`, codex collab `wait`).
    Subagent,
    /// A shell command (claude Bash, codex command execution).
    Command,
    /// Any other tool call.
    Tool,
}

/// One blocking call of the running turn's main thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockingCall {
    /// The tool row id (claude: the tool_use id `background_tasks` takes).
    pub id: String,
    pub kind: WaitKind,
    pub title: String,
    pub since_ms: u64,
}

/// [`ChatManager::main_wait`]: the running turn and what it waits on now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MainWait {
    /// When the running turn started (epoch ms).
    pub turn_since_ms: u64,
    /// Open main-thread calls, oldest first (empty: the model is thinking or
    /// writing, so the next step is close).
    pub calls: Vec<BlockingCall>,
}

impl MainWait {
    /// The call that decides when the next step comes: a subagent first
    /// (the longest wait), else the oldest call.
    pub fn longest(&self) -> Option<&BlockingCall> {
        self.calls
            .iter()
            .find(|c| c.kind == WaitKind::Subagent)
            .or_else(|| self.calls.first())
    }
}

/// Bound on a turn's tracked open main-thread calls (a turn rarely runs
/// more than a few at once) — here and in the server's hook-fed copy for
/// claude terminals.
pub const MAIN_CALLS_CAP: usize = 32;

/// Folds a turn's open main-thread tool calls. Only `cross_turn: false`
/// rows count (codex delegated agents run beside the thread, not in it);
/// subagent-internal calls never reach the journal as rows. Claude's
/// synthesized `task:` rows name a subagent without a foreground Agent call,
/// so they are not a blocking call either.
#[derive(Default)]
struct MainThread {
    turn_since_ms: Option<u64>,
    calls: Vec<BlockingCall>,
}

impl MainThread {
    fn observe(&mut self, ev: &AgentEvent) {
        use model::{ToolKind, ToolStatus};

        match ev {
            AgentEvent::TurnStarted { .. } => {
                self.turn_since_ms = Some(now_ms());
                self.calls.clear();
            }
            // An answered turn that only waits is not at a step.
            AgentEvent::TurnWaiting { waiting, .. } => {
                self.turn_since_ms = (!waiting).then(now_ms);
                self.calls.clear();
            }
            AgentEvent::ToolCall {
                id,
                kind,
                title,
                status: ToolStatus::Pending | ToolStatus::InProgress,
                cross_turn: false,
                ..
            } => {
                if self.turn_since_ms.is_none() {
                    return;
                }
                let kind = match kind {
                    ToolKind::Agent if id.starts_with("task:") => return,
                    ToolKind::Agent => WaitKind::Subagent,
                    ToolKind::Other if title == codex::COLLAB_WAIT_TITLE => WaitKind::Subagent,
                    ToolKind::Execute => WaitKind::Command,
                    _ => WaitKind::Tool,
                };
                // A re-emit renames the call (an ACP update naming its MCP
                // tool); the wait keeps its start.
                if let Some(call) = self.calls.iter_mut().find(|c| &c.id == id) {
                    call.kind = kind;
                    call.title = title.chars().take(160).collect();
                    return;
                }
                if self.calls.len() < MAIN_CALLS_CAP {
                    self.calls.push(BlockingCall {
                        id: id.clone(),
                        kind,
                        title: title.chars().take(160).collect(),
                        since_ms: now_ms(),
                    });
                }
            }
            AgentEvent::ToolCall {
                id,
                status: ToolStatus::Completed | ToolStatus::Failed,
                ..
            }
            | AgentEvent::ToolCallUpdate {
                id,
                status: ToolStatus::Completed | ToolStatus::Failed,
                ..
            } => self.calls.retain(|c| &c.id != id),
            AgentEvent::TurnCompleted { .. }
            | AgentEvent::TurnAborted { .. }
            | AgentEvent::Exited { .. }
            | AgentEvent::Asleep => {
                self.turn_since_ms = None;
                self.calls.clear();
            }
            _ => {}
        }
    }

    fn snapshot(&self) -> Option<MainWait> {
        self.turn_since_ms.map(|turn_since_ms| MainWait {
            turn_since_ms,
            calls: self.calls.clone(),
        })
    }
}

/// What a session's driver PROCESS holds that dies with it — the part of the
/// session a daemon restart cannot resume from the conversation alone. The
/// server's ledger snapshots it, and resurrection re-establishes what it can
/// (the bridge, ultracode) and tells the agent about what it cannot (its
/// background work, a cut-off turn). Folded from the same events as
/// [`ChatInfo`] but kept off the session-list wire: only the ledger reads it.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Carryover {
    /// The Remote Control bridge was on (connecting or connected).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub remote_control: bool,
    /// Ultracode was on (claude's session-scoped flag).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ultracode: bool,
    /// A turn was running, including one parked on a permission or question.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub turn_in_flight: bool,
    /// Background work still running: the level-set minus settled and
    /// ambient tasks. Bounded by the drivers' `BG_TASKS_CAP`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub background: Vec<CarriedTask>,
    /// When this process was handed the daemon's restart pick-up message
    /// (epoch ms; 0 = never) — how the next resurrection tells a restart
    /// LOOP from a series of updates, since each pick-up starts a billed turn.
    #[serde(default, skip_serializing_if = "is_zero_ms")]
    pub pickup_at_ms: u64,
    /// A pending self-paced wakeup (claude `/loop`). It dies with the
    /// process — `--resume` does not re-arm it (live 2.1.300) — so the
    /// pick-up message tells the agent to schedule it again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wakeup: Option<model::ScheduledWakeup>,
    /// Session jobs (claude `CronCreate`). `--resume` restores them, so the
    /// successor driver is seeded with them rather than told about them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub jobs: Vec<model::ScheduledJob>,
    /// The goal, without its running counters (the ledger rewrites on any
    /// change, and Codex reports tokens after every tool call). Claude's
    /// `--resume` keeps its goal (live 2.1.300) and Codex keeps it on the
    /// thread, so the successor is seeded with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<CarriedGoal>,
}

/// The part of a goal a successor process needs (see `Carryover.goal`).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CarriedGoal {
    pub objective: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "is_zero_ms")]
    pub set_at_ms: u64,
}

fn is_zero_ms(ms: &u64) -> bool {
    *ms == 0
}

/// One running background task, as much of it as a successor needs to name
/// it: the ids the agent's own tool results used, and its label. Workflow
/// progress is deliberately dropped — it changes on every tick, and the
/// ledger that stores this rewrites on change.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CarriedTask {
    pub id: String,
    pub task_type: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_name: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub monitor: bool,
}

impl Carryover {
    fn observe(&mut self, ev: &AgentEvent) {
        use model::RemoteControlState as Rc;

        match ev {
            // Claude re-emits Init mid-process; the snapshot it carries is
            // the bridge as it stands, so this never wipes a live one.
            AgentEvent::Init { remote_control, .. } => {
                self.remote_control = remote_control
                    .as_ref()
                    .is_some_and(|rc| matches!(rc.state, Rc::Connecting | Rc::Connected));
            }
            AgentEvent::RemoteControl { state, .. } => {
                self.remote_control = matches!(state, Rc::Connecting | Rc::Connected);
            }
            AgentEvent::EffortState { ultracode, .. } => self.ultracode = *ultracode,
            AgentEvent::UserMessage {
                origin: Some(origin),
                ..
            } if origin == model::ORIGIN_RESTART => self.pickup_at_ms = now_ms(),
            AgentEvent::TurnStarted { .. } => self.turn_in_flight = true,
            // Answered and waiting: a stop now cuts no work off.
            AgentEvent::TurnWaiting { waiting, .. } => self.turn_in_flight = !waiting,
            AgentEvent::TurnCompleted { .. } | AgentEvent::TurnAborted { .. } => {
                self.turn_in_flight = false;
            }
            AgentEvent::BackgroundTasks { tasks, .. } => {
                self.background = tasks
                    .iter()
                    .filter(|t| t.status == "running" && !t.ambient)
                    .map(|t| CarriedTask {
                        id: t.id.clone(),
                        task_type: t.task_type.clone(),
                        description: t.description.clone(),
                        workflow_name: t.workflow_name.clone(),
                        monitor: t.monitor,
                    })
                    .collect();
            }
            AgentEvent::Schedule { wakeup, jobs } => {
                self.wakeup = wakeup.clone();
                self.jobs = jobs.clone();
            }
            AgentEvent::Goal { goal, .. } => {
                // A finished Codex goal stays on its thread as `complete`;
                // nothing is left to carry.
                self.goal = goal
                    .as_ref()
                    .filter(|g| g.status != "complete")
                    .map(|g| CarriedGoal {
                        objective: g.objective.clone(),
                        status: g.status.clone(),
                        set_at_ms: g.set_at_ms,
                    });
            }
            AgentEvent::Exited { .. } | AgentEvent::Asleep => *self = Carryover::default(),
            _ => {}
        }
    }

    /// Work the restart cut off: something the agent itself has to pick up.
    pub fn interrupted_work(&self) -> bool {
        self.turn_in_flight || !self.background.is_empty() || self.wakeup.is_some()
    }
}

/// Fold the driver's authoritative model/mode state into the lightweight
/// session-list snapshot. The attached chat store consumes the same events;
/// keeping this fold beside `ChatInfo` prevents dashboard rows and fresh WS
/// ready metadata from lagging behind a live model reroute.
fn fold_session_metadata(info: &mut ChatInfo, ev: &AgentEvent) {
    match ev {
        AgentEvent::Init {
            model,
            current_mode,
            remote_control,
            ..
        } => {
            use crate::model::RemoteControlState as Rc;
            // Init is a complete process snapshot. Clear values that a fresh
            // driver no longer advertises instead of retaining stale state
            // from a resumed/restarted process. The Remote Control bridge is
            // process-owned, so a new process starts with none.
            info.model = model.clone().filter(|m| crate::model::is_real_model(m));
            info.current_mode = current_mode.clone();
            // Init is re-emitted mid-process (claude's per-turn system/init),
            // so the bridge rides the snapshot rather than being cleared.
            info.remote_control_url = remote_control.as_ref().and_then(|rc| match rc.state {
                Rc::Connecting | Rc::Connected => rc.session_url.clone(),
                Rc::Off | Rc::Error => None,
            });
        }
        AgentEvent::RemoteControl {
            state, session_url, ..
        } => {
            use crate::model::RemoteControlState as Rc;
            info.remote_control_url = match state {
                Rc::Connecting | Rc::Connected => session_url.clone(),
                Rc::Off | Rc::Error => None,
            };
        }
        AgentEvent::ModelSwitched { to, .. } if model::is_real_model(to) => {
            info.model = Some(to.clone());
        }
        // A user's pick (`chosen`, the driver's ack of SetMode) is in effect
        // as much as a mode the agent switched to itself; `chosen` matters
        // only to the per-agent prefs.
        AgentEvent::ModeChanged { mode_id, .. } => {
            info.current_mode = Some(mode_id.clone());
        }
        AgentEvent::Capabilities { capabilities } => {
            info.steers_running = capabilities.commands.iter().any(|c| c == "send_if_running");
        }
        AgentEvent::Schedule { wakeup, jobs } => {
            info.next_wake = NextWake::of(wakeup.as_ref(), jobs);
        }
        AgentEvent::Goal { goal, .. } => {
            info.goal = goal.as_ref().map(|g| GoalBrief {
                objective: model::truncate_label(&g.objective, 200),
                status: g.status.clone(),
            });
        }
        AgentEvent::Plan { entries } => info.plan = PlanBrief::of(entries),
        AgentEvent::OpenItems { items, .. } => info.open_items = items.clone(),
        // The bridge is process-owned: a dead process has no live link, even
        // if the driver never got to journal its Off (a hard kill). Nothing
        // resumes a dead process on its own either.
        // The task list and the open items end with their chat; a resumed
        // process is seeded with them again at spawn (`Journal::reopened`).
        AgentEvent::Exited { .. } => {
            info.remote_control_url = None;
            info.next_wake = None;
            info.plan = None;
            info.open_items.clear();
        }
        // A sleeping chat is still open: its task list and open items stay
        // on the row. Only what a process owns goes.
        AgentEvent::Asleep => {
            info.remote_control_url = None;
            info.next_wake = None;
        }
        _ => {}
    }
}

/// The channels into one driver process. They fail once it has exited.
struct DriverLink {
    /// The pump's own event queue, weakly: the daemon's `annotate` rides it
    /// so its events take a seq in order with the driver's, while the
    /// channel still closes (ending the pump) when the driver drops its
    /// sender.
    annotate_tx: mpsc::WeakSender<AgentEvent>,
    cmd_tx: mpsc::Sender<AgentCommand>,
    native_ui_tx: mpsc::Sender<NativeUiCommand>,
    query_tx: mpsc::Sender<subagent::DriverQuery>,
    kill_tx: watch::Sender<bool>,
    /// The child's pid once spawned (0 before); see [`DriverIo::pid`].
    pid: Arc<AtomicU32>,
}

/// Where a session stands with its agent process. A session outlives its
/// processes: the journal, the broadcast and the folded info are the
/// session's, so an attached client stays attached across a sleep and a wake.
enum Process {
    Live(DriverLink),
    /// Asked to stop for a sleep. The link is kept until the exit so the
    /// stop signal stays readable; commands no longer go to it.
    Stopping(DriverLink),
    Asleep,
}

struct ProcessState {
    process: Process,
    /// Commands that arrived while no process could take them, in order.
    /// The next process is handed them first. At most [`CMD_QUEUE`]. Each
    /// keeps the origin it was sent with, for a successor session.
    held: VecDeque<(AgentCommand, Option<&'static str>)>,
    /// The stopped process's [`Carryover`], for the wake to re-establish
    /// what a resume does not (ultracode).
    slept: Carryover,
    /// Settings a process keeps only in memory and no resume restores
    /// (thinking, an MCP server switched off): the last of each, given to
    /// every later process of the session. At most [`CMD_QUEUE`].
    sticky: Vec<AgentCommand>,
    /// Whether the running sleep's `Asleep` event is in the journal yet:
    /// the stopped process's `Exited` becomes it, and a driver that ended
    /// without one (a panic) has it written by the pump.
    sleep_journaled: bool,
}

impl ProcessState {
    /// Remember a process-only setting for the session's later processes.
    fn remember(&mut self, cmd: &AgentCommand) {
        if !matches!(
            cmd,
            AgentCommand::SetThinking { .. } | AgentCommand::SetMcpEnabled { .. }
        ) {
            return;
        }
        self.sticky.retain(|held| !held.same_setting(cmd));
        if self.sticky.len() < CMD_QUEUE {
            self.sticky.push(cmd.clone());
        }
    }
}

/// Why [`ChatManager::sleep`] left a session running. The words are shown to
/// a user who asked for the sleep.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Busy(pub &'static str);

impl fmt::Display for Busy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Busy {}

struct ChatSession {
    /// Cleared by initialization or a submitted prompt; prior history also
    /// makes a startup non-disposable. Kept off the public session wire.
    unused_startup: AtomicBool,
    /// The running process reported `Init`: before that a stop would cut a
    /// handshake, not an idle agent.
    initialized: AtomicBool,
    /// When the session was last busy or took a command (epoch ms): what
    /// an idle timeout counts from. Events an idle agent keeps reporting
    /// (usage, limits) do not move it.
    last_activity_ms: AtomicU64,
    /// The running process's commands that have started and not settled,
    /// by tool-call id, with when each started (epoch ms). An agent that
    /// reports no background work (Codex, the ACP agents) still leaves a
    /// command it did not wait for as such a row: the one sign that
    /// stopping the process would end something. At most
    /// `OPEN_COMMANDS_MAX`; past it the oldest stay, which is the careful
    /// side.
    open_commands: Mutex<HashMap<String, u64>>,
    /// Daemon-authored events for a session with no pump, in the order
    /// they were handed over (`annotate`).
    annotations: Mutex<VecDeque<AgentEvent>>,
    annotation_order: tokio::sync::Mutex<()>,
    process: Mutex<ProcessState>,
    /// What the user allowed "for this session", across its processes.
    grants: driver::SessionGrants,
    /// One `absorb` at a time: an event journaled for a sleeping session
    /// must not reach clients out of seq order with a waking driver's.
    absorb_order: tokio::sync::Mutex<()>,
    info: Mutex<ChatInfo>,
    background_work: Mutex<BackgroundWork>,
    main_thread: Mutex<MainThread>,
    pending_asks: Mutex<HashSet<(u8, String)>>,
    carryover: Mutex<Carryover>,
    journal: Arc<Journal>,
    events_tx: broadcast::Sender<Arc<SeqEvent>>,
    native_ui_events: broadcast::Sender<Arc<NativeUiEvent>>,
    /// Serializes reservations with channel enqueue so driver echoes consume
    /// the manager's FIFO in exactly the command order.
    command_order: tokio::sync::Mutex<()>,
    command_budget: Mutex<CommandBudget>,
}

/// Bound on `ChatSession::open_commands`.
const OPEN_COMMANDS_MAX: usize = 64;

/// Fold one tool row's status into a session's open commands. Only a
/// command's own row (`opens`) adds one; an update settles a row that is
/// there and never adds, since updates carry no tool kind.
fn fold_command(
    open: &mut HashMap<String, u64>,
    id: &str,
    status: model::ToolStatus,
    opens: bool,
    now_ms: u64,
) {
    use model::ToolStatus::{Completed, Failed, InProgress, Pending};
    match status {
        Completed | Failed => {
            open.remove(id);
        }
        Pending | InProgress => {
            if opens && (open.contains_key(id) || open.len() < OPEN_COMMANDS_MAX) {
                open.entry(id.to_string()).or_insert(now_ms);
            }
        }
    }
}

impl ChatSession {
    fn track_command(&self, id: &str, status: model::ToolStatus, opens: bool) {
        let mut open = self.open_commands.lock().expect("open commands lock");
        fold_command(&mut open, id, status, opens, now_ms());
    }

    fn is_asleep(&self) -> bool {
        self.info.lock().expect("info lock").asleep
    }

    fn stopping(&self) -> bool {
        matches!(
            self.process.lock().expect("process lock").process,
            Process::Stopping(_)
        )
    }

    /// Read the live process's channels; `None` while there is none to
    /// talk to (stopping for a sleep, or asleep).
    fn link<T>(&self, read: impl FnOnce(&DriverLink) -> T) -> Option<T> {
        match &self.process.lock().expect("process lock").process {
            Process::Live(link) => Some(read(link)),
            Process::Stopping(_) | Process::Asleep => None,
        }
    }

    /// Ask the process to stop: the driver's polite stop, then after the
    /// grace the end of its whole tree (the process group on Unix, the Job
    /// Object on Windows). False when there is none or it is already gone.
    fn stop_process(&self) -> bool {
        match &self.process.lock().expect("process lock").process {
            Process::Live(link) | Process::Stopping(link) => link.kill_tx.send(true).is_ok(),
            Process::Asleep => false,
        }
    }

    /// The one answer to "would stopping this process cut anything off or
    /// lose anything a resume does not bring back?". Everything here is
    /// folded from the driver's own events.
    fn busy(&self) -> Option<Busy> {
        let (alive, asleep, background_running) = {
            let info = self.info.lock().expect("info lock");
            (info.alive, info.asleep, info.background_running)
        };
        if !alive || asleep || self.link(|_| ()).is_none() {
            return Some(Busy("it is not running"));
        }
        if !self.initialized.load(Ordering::Relaxed) {
            return Some(Busy("it is still starting"));
        }
        let carry = self.carryover.lock().expect("carryover lock").clone();
        let in_turn = self
            .main_thread
            .lock()
            .expect("main thread lock")
            .snapshot()
            .is_some();
        if carry.turn_in_flight || in_turn {
            return Some(Busy("it is working"));
        }
        if self
            .command_budget
            .lock()
            .expect("command budget lock")
            .sends
            != 0
        {
            return Some(Busy("a message is waiting to be delivered"));
        }
        if !self
            .pending_asks
            .lock()
            .expect("pending asks lock")
            .is_empty()
        {
            return Some(Busy("it is waiting for an answer"));
        }
        if background_running > 0 || !carry.background.is_empty() {
            return Some(Busy("it has work running in the background"));
        }
        // A wakeup dies with the process, and jobs fire only while one runs.
        if carry.wakeup.is_some() || !carry.jobs.is_empty() {
            return Some(Busy("it has scheduled work"));
        }
        // A goal starts the agent's next turn by itself.
        if carry.goal.is_some_and(|goal| goal.status != "paused") {
            return Some(Busy("it is working toward a goal"));
        }
        if carry.remote_control {
            return Some(Busy("Remote Control is on"));
        }
        None
    }
}

/// What [`ChatManager::adopt_asleep`] needs to stand a session up without a
/// process.
pub struct AsleepSeed {
    pub id: String,
    /// The adapter kind (`"claude"`, `"codex"`, an ACP agent's).
    pub agent: String,
    pub cwd: PathBuf,
    pub created_at_ms: Option<u64>,
    pub native_session_id: String,
    pub model: Option<String>,
    pub mode: Option<String>,
    pub conversation_auto_compact: Option<bool>,
    /// What the last process held (the restart ledger's), for the wake.
    pub carryover: Carryover,
}

/// What a WS bridge gets on attach. `replay` covers everything after the
/// client's `last_seq`; `live` may overlap its tail — consumers drop live
/// events whose seq is ≤ the last replayed one. `head_seq` is the journal's
/// highest seq at attach time: a client whose own `last_seq` exceeds it is
/// stale (its journal was recreated) and must hard-reset.
pub struct ChatAttachment {
    pub info: ChatInfo,
    pub replay: Vec<Arc<SeqEvent>>,
    pub live: broadcast::Receiver<Arc<SeqEvent>>,
    pub native_ui: broadcast::Receiver<Arc<NativeUiEvent>>,
    /// Effective replay cursor. Usually the caller's `last_seq`; reset to 0
    /// when that cursor is ahead of a recreated journal's head. The WS bridge
    /// must dedupe live events against THIS value, not the stale client value
    /// (an empty replay otherwise leaves the stale cursor in force forever).
    pub replay_from: u64,
    pub head_seq: u64,
}

/// One conversation-settings write (keyed by the native id) queued by
/// `absorb` for the blocking lane. `effort: Some(None)` records "no effort".
#[derive(Default)]
struct IndexUpdate {
    native: String,
    model: Option<String>,
    effort: Option<Option<String>>,
    mode: Option<String>,
    auto_compact: Option<bool>,
}

/// One per-agent preference write queued by `absorb` for the blocking lane.
#[derive(Default)]
struct PrefsUpdate {
    agent: String,
    model: Option<String>,
    effort: Option<String>,
    mode: Option<String>,
}

pub struct ChatManager {
    sessions: Mutex<HashMap<String, Arc<ChatSession>>>,
    journal_dir: PathBuf,
    index: Arc<JournalIndex>,
    on_event: EventHook,
    on_exit: ExitHook,
    on_wake: OnceLock<WakeHook>,
    /// The newest model catalog each agent kind advertised on an `Init`
    /// (claude `initialize.models`, codex `model/list`) — the launcher's
    /// live source for a launch-time model list, replacing the curated
    /// fallback once one chat has handshaked. Bounded by construction (the
    /// drivers cap the catalog); process-lifetime only (the next chat's Init
    /// refreshes it after a restart).
    latest_models: Mutex<HashMap<String, Vec<ModelInfo>>>,
    /// Last user-chosen model / effort per agent kind (see
    /// [`journal::AgentPrefsStore`]) — what a new chat of that kind starts
    /// with. Fed from user-initiated `ModelSwitched` and `EffortState`.
    prefs: Arc<journal::AgentPrefsStore>,
    /// Every journal this manager opened, by session id, held weakly: a
    /// respawn of the same id continues the journal of the process that just
    /// exited while that journal is still alive (see [`ChatManager::spawn`]).
    /// Dead entries are pruned on each lookup, so it is bounded by the live
    /// journals plus the spawns since the last one.
    journals: Mutex<HashMap<String, Weak<Journal>>>,
}

impl ChatManager {
    pub fn new(journal_dir: PathBuf, on_event: EventHook, on_exit: ExitHook) -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
            index: Arc::new(JournalIndex::load(&journal_dir)),
            prefs: Arc::new(journal::AgentPrefsStore::load(&journal_dir)),
            journal_dir,
            on_event,
            on_exit,
            on_wake: OnceLock::new(),
            latest_models: Mutex::new(HashMap::new()),
            journals: Mutex::new(HashMap::new()),
        }
    }

    /// The journal a spawn of `id` writes: the still-live one of a session
    /// with this id when there is one (its pump may be draining the writer
    /// after the driver's exit, or its last `Arc` may simply not have dropped
    /// yet), else a fresh open of the file. Lookup and registration happen
    /// under one lock, so two spawns of the same id can never each open a
    /// writer on the file (the registry refuses the second spawn, but only
    /// after this point).
    fn journal_for(&self, id: &str) -> Result<Arc<Journal>> {
        let mut journals = self.journals.lock().expect("journals lock");
        journals.retain(|_, j| j.strong_count() > 0);
        if let Some(journal) = journals.get(id).and_then(Weak::upgrade) {
            return Ok(journal);
        }
        let journal = Arc::new(Journal::open(&self.journal_dir, id)?);
        journals.insert(id.to_string(), Arc::downgrade(&journal));
        Ok(journal)
    }

    /// The last model / effort the user chose on this agent kind (`"claude"`
    /// / `"codex"`); defaults when none was ever chosen.
    pub fn prefs(&self, agent: &str) -> journal::AgentPrefs {
        self.prefs.get(agent)
    }

    /// The newest model catalog an agent kind (`"claude"` / `"codex"`)
    /// advertised on any Init this process saw; empty = none yet.
    pub fn latest_models(&self, agent: &str) -> Vec<ModelInfo> {
        self.latest_models
            .lock()
            .expect("latest_models lock")
            .get(agent)
            .cloned()
            .unwrap_or_default()
    }

    /// Spawn a structured session. The driver owns the child; the pump owns
    /// seq assignment, the journal, fan-out, and info upkeep.
    pub fn spawn(
        self: &Arc<Self>,
        adapter: &dyn AgentAdapter,
        mut spec: SpawnSpec,
    ) -> Result<ChatInfo> {
        let id = spec.session_id.clone();
        // A sleeping session is woken by a spawn under its id: the same
        // session takes the new process. Any other session under this id
        // refuses the spawn.
        let sleeper = {
            let sessions = self.sessions.lock().expect("sessions lock");
            match sessions.get(&id) {
                Some(session) if session.is_asleep() => Some(Arc::clone(session)),
                Some(_) => anyhow::bail!("chat session {id} already exists"),
                None => None,
            }
        };

        // A respawn of the same id while the previous process's journal is
        // still alive continues THAT journal: same writer thread, same ring,
        // continuous seq. The exit is observable on the wire (`Exited` is
        // broadcast the moment it is queued) before the pump has drained the
        // writer, so opening a second Journal on the file here would read
        // whatever the lagging writer had flushed — the respawn could lose
        // its carried jobs and goal, number its first events over lines
        // still in flight, and leave two writers on one file. Nothing
        // interleaves: `Exited` is the harness's last event, so the previous
        // pump appends nothing after it.
        let journal = match &sleeper {
            Some(session) => Arc::clone(&session.journal),
            None => self.journal_for(&id)?,
        };
        // The session's own list, whatever the caller built: a woken
        // process is handed what the user allowed its predecessors.
        spec.session_grants = match &sleeper {
            Some(session) => session.grants.clone(),
            None => driver::SessionGrants::default(),
        };
        let grants = spec.session_grants.clone();
        // A resumed conversation's row starts with the task list and open
        // items its journal last held, so a restart does not blank them
        // until the agent next restates them. Nothing is journaled for it:
        // the replay already carries both events.
        let reopened = journal.reopened();
        // A spawn that does NOT resume starts a new conversation in an old
        // journal (its agent transcript was gone): what the journal still
        // says about the old one's task list and notes must end here, or the
        // next real resume would bring them back. Queued below with the
        // other lifecycle resets.
        let end_old_notes = !spec.resumes && !reopened.open_items.is_empty();
        let end_old_plan = !spec.resumes && reopened.plan.is_some();
        let (seed_plan, seed_open_items) = if spec.resumes {
            (reopened.plan.clone(), reopened.open_items.clone())
        } else {
            (None, Vec::new())
        };
        // Claude's `--resume` keeps the conversation's jobs and goal, so a
        // respawn the restart ledger did not seed (a view switch, a relaunch,
        // a reopen) starts from what this journal last said about them —
        // never from a wakeup, which dies with its process.
        if !spec.resumes {
            spec.carried_jobs.clear();
            spec.carried_goal = None;
        } else if adapter.kind() == "claude" {
            let reopened = journal.reopened();
            if spec.carried_goal.is_none() {
                spec.carried_goal = reopened.goal.filter(|g| g.status == "active");
            }
            if spec.carried_jobs.is_empty() {
                spec.carried_jobs = reopened.jobs;
            }
        }
        let (cmd_tx, cmd_rx) = mpsc::channel(CMD_QUEUE);
        let (ev_tx, mut ev_rx) = mpsc::channel::<AgentEvent>(EVENT_QUEUE);
        let (native_ui_tx, native_ui_rx) = mpsc::channel(UI_QUEUE);
        let (events_tx, native_ui_events) = match &sleeper {
            Some(session) => (session.events_tx.clone(), session.native_ui_events.clone()),
            None => (
                broadcast::channel(BROADCAST_QUEUE).0,
                broadcast::channel(UI_EVENT_QUEUE).0,
            ),
        };
        let (query_tx, query_rx) = mpsc::channel(subagent::QUERY_QUEUE);
        let (kill_tx, kill_rx) = watch::channel(false);

        // Background work survives TURNS, not driver processes. A hard daemon
        // stop cannot run the old mapper's teardown, so the reused journal may
        // end with a non-empty level-set even though those child tasks died
        // with the old process. Put the empty set ahead of every event the new
        // driver can emit: replay then converges on the new process's truth,
        // and a resurrected pane cannot offer a stop button for a dead task.
        // Queueing it before adapter.spawn also means a synchronous spawn
        // failure drops the reset along with this unregistered session.
        ev_tx
            .try_send(AgentEvent::BackgroundTasks {
                tasks: Vec::new(),
                closed: Vec::new(),
            })
            .expect("fresh driver event queue has room for lifecycle reset");
        // The same boundary for what resumes the agent on its own: a pending
        // wakeup died with the old process; the jobs and the goal its resume
        // restores are what the new process starts with.
        ev_tx
            .try_send(AgentEvent::Schedule {
                wakeup: None,
                jobs: spec.carried_jobs.clone(),
            })
            .expect("fresh driver event queue has room for lifecycle reset");
        ev_tx
            .try_send(AgentEvent::Goal {
                goal: spec.carried_goal.clone(),
                ended: None,
            })
            .expect("fresh driver event queue has room for lifecycle reset");
        if end_old_notes {
            ev_tx
                .try_send(AgentEvent::OpenItems {
                    items: Vec::new(),
                    // A reset is not a decision: nothing is recorded closed.
                    closed: Vec::new(),
                })
                .expect("fresh driver event queue has room for lifecycle reset");
        }
        if end_old_plan {
            ev_tx
                .try_send(AgentEvent::Plan {
                    entries: Vec::new(),
                })
                .expect("fresh driver event queue has room for lifecycle reset");
        }
        // And for messages still waiting: each lived in the old process's
        // queue (or its driver's hold), which died with it, and the new
        // driver ignores an id it never minted — its bubble would wait
        // forever, Send now doing nothing. A driver's own teardown drops
        // them, so only a process that could not run it (a hard stop)
        // leaves any here.
        for id in journal.reopened().waiting {
            ev_tx
                .try_send(AgentEvent::UserMessageUpdate {
                    id,
                    state: model::UserMessageState::Dropped,
                })
                .expect("fresh driver event queue has room for lifecycle reset");
        }

        let fresh_info = ChatInfo {
            id: id.clone(),
            agent: adapter.kind().to_string(),
            cwd: spec.cwd.clone(),
            // A resurrected session carries its ORIGINAL creation time so its
            // age survives the restart; a fresh spawn stamps now.
            created_at_ms: spec.created_at_ms.unwrap_or_else(now_ms),
            alive: true,
            asleep: false,
            exit_status: None,
            native_session_id: spec.pinned_native_id.clone(),
            model: spec.initial_model.clone(),
            current_mode: spec.initial_mode.clone(),
            pending_permission: false,
            status_detail: None,
            status_category: None,
            status_needs_action: false,
            remote_control_url: None,
            background_running: 0,
            next_wake: None,
            goal: None,
            plan: seed_plan,
            open_items: seed_open_items,
            conversation_auto_compact: spec.conversation_auto_compact,
            steers_running: false,
        };
        let link = DriverLink {
            annotate_tx: ev_tx.downgrade(),
            cmd_tx,
            native_ui_tx,
            query_tx,
            kill_tx,
            pid: Arc::new(AtomicU32::new(0)),
        };

        let handle = adapter
            .spawn(
                spec,
                DriverIo {
                    commands: cmd_rx,
                    events: ev_tx,
                    kill: kill_rx,
                    native_ui_commands: native_ui_rx,
                    native_ui_events: native_ui_events.clone(),
                    queries: query_rx,
                    pid: Arc::clone(&link.pid),
                },
            )
            .context("spawn agent driver")?;

        let (session, info) = match sleeper {
            Some(session) => {
                {
                    let mut state = session.process.lock().expect("process lock");
                    // Two wakes can both have seen the session asleep; the
                    // first to get here owns it. The loser's driver is told
                    // to stop, and its events die with its unread queue.
                    if !matches!(state.process, Process::Asleep) {
                        let _ = link.kill_tx.send(true);
                        anyhow::bail!("chat session {id} already exists");
                    }
                    // What arrived while it slept goes first, in order. The
                    // queue is new and holds at most CMD_QUEUE commands.
                    // Settings the stopped process held in memory, then what
                    // arrived since. Both lists are capped at CMD_QUEUE; a
                    // held setting that repeats a remembered one wins.
                    let held: Vec<AgentCommand> =
                        state.held.drain(..).map(|(cmd, _)| cmd).collect();
                    let sticky = state
                        .sticky
                        .iter()
                        .filter(|kept| !held.iter().any(|cmd| cmd.same_setting(kept)))
                        .cloned();
                    // Held commands always fit (`command_as` caps them at the
                    // queue); a remembered setting gives way before one does.
                    let room = CMD_QUEUE.saturating_sub(held.len());
                    for cmd in sticky.take(room).chain(held.iter().cloned()) {
                        let _ = link.cmd_tx.try_send(cmd);
                    }
                    state.process = Process::Live(link);
                }
                session.initialized.store(false, Ordering::Relaxed);
                session
                    .open_commands
                    .lock()
                    .expect("open commands lock")
                    .clear();
                session.last_activity_ms.store(now_ms(), Ordering::Relaxed);
                let info = {
                    let mut info = session.info.lock().expect("info lock");
                    info.asleep = false;
                    info.clone()
                };
                (session, info)
            }
            None => {
                let session = Arc::new(ChatSession {
                    unused_startup: AtomicBool::new(journal.last_seq() == 0),
                    initialized: AtomicBool::new(false),
                    last_activity_ms: AtomicU64::new(now_ms()),
                    open_commands: Mutex::new(HashMap::new()),
                    annotations: Mutex::new(VecDeque::new()),
                    annotation_order: tokio::sync::Mutex::new(()),
                    process: Mutex::new(ProcessState {
                        process: Process::Live(link),
                        held: VecDeque::new(),
                        slept: Carryover::default(),
                        sticky: Vec::new(),
                        sleep_journaled: false,
                    }),
                    grants,
                    absorb_order: tokio::sync::Mutex::new(()),
                    info: Mutex::new(fresh_info.clone()),
                    background_work: Mutex::new(BackgroundWork::default()),
                    main_thread: Mutex::new(MainThread::default()),
                    pending_asks: Mutex::new(HashSet::new()),
                    carryover: Mutex::new(Carryover::default()),
                    journal: Arc::clone(&journal),
                    events_tx,
                    native_ui_events,
                    command_order: tokio::sync::Mutex::new(()),
                    command_budget: Mutex::new(CommandBudget::default()),
                });
                // Authoritative uniqueness check: the early lookup is only a
                // fast-path guard, so re-validate at insert time. A
                // concurrent spawn of the same id that slipped past it would
                // otherwise orphan this just-spawned driver (its Arc dropped
                // from the registry while the child keeps running). On a
                // lost race, signal the driver to shut down and bail — no
                // unkillable orphan.
                use std::collections::hash_map::Entry;
                let mut sessions = self.sessions.lock().expect("sessions lock");
                match sessions.entry(id.clone()) {
                    Entry::Occupied(_) => {
                        session.stop_process();
                        anyhow::bail!("chat session {id} already exists");
                    }
                    Entry::Vacant(slot) => {
                        slot.insert(Arc::clone(&session));
                    }
                }
                (session, fresh_info)
            }
        };

        let manager = Arc::clone(self);
        tokio::spawn(async move {
            while let Some(ev) = ev_rx.recv().await {
                manager.absorb(&id, &session, ev).await;
            }
            // Driver dropped its event sender. Drain the journal writer before
            // announcing the exit, so the registry slot only frees once the
            // file is settled — otherwise a view toggle's append_marker could
            // reopen it while the writer is still flushing and collide seqs.
            session.journal.sync_async().await;
            // Classify the exit.
            let exit = match handle.await {
                Ok(exit) => exit,
                Err(err) => DriverExit::ProtocolError(format!("driver task panicked: {err}")),
            };
            let (slept, journaled) = {
                let mut state = session.process.lock().expect("process lock");
                let stopping = matches!(state.process, Process::Stopping(_));
                if stopping {
                    state.process = Process::Asleep;
                }
                (stopping, state.sleep_journaled)
            };
            if slept {
                // A driver that ended without its `Exited` (a panic) left
                // nothing for `absorb` to turn into the sleep's own event.
                if !journaled {
                    manager.absorb(&id, &session, AgentEvent::Asleep).await;
                    session.journal.sync_async().await;
                }
                (manager.on_exit)(&id, &DriverExit::Slept);
                return;
            }
            session
                .command_budget
                .lock()
                .expect("command budget lock")
                .clear();
            {
                let mut info = session.info.lock().expect("info lock");
                info.alive = false;
                if let DriverExit::Clean(status) = &exit {
                    info.exit_status = *status;
                }
            }
            (manager.on_exit)(&id, &exit);
        });

        Ok(info)
    }

    /// Journal + broadcast one event and fold it into the session info.
    async fn absorb(&self, id: &str, session: &ChatSession, mut ev: AgentEvent) {
        let _order = session.absorb_order.lock().await;
        // A process stopped for a sleep did not end the chat: its exit is
        // journaled as the sleep it was.
        if matches!(ev, AgentEvent::Exited { .. }) && session.stopping() {
            ev = AgentEvent::Asleep;
        }
        if matches!(ev, AgentEvent::Asleep) {
            session
                .process
                .lock()
                .expect("process lock")
                .sleep_journaled = true;
        }
        match &ev {
            AgentEvent::ToolCall {
                id,
                kind: model::ToolKind::Execute,
                status,
                ..
            } => session.track_command(id, *status, true),
            AgentEvent::ToolCallUpdate { id, status, .. } => {
                session.track_command(id, *status, false)
            }
            _ => {}
        }
        if matches!(ev, AgentEvent::Init { .. }) {
            session.initialized.store(true, Ordering::Relaxed);
        }
        if matches!(ev, AgentEvent::Init { .. } | AgentEvent::UserMessage { .. }) {
            session.unused_startup.store(false, Ordering::Relaxed);
        }
        // Classified once, here, for every driver: a startup failure or a
        // turn error whose words are a missing login carries the cue the
        // host and the UI act on.
        if let AgentEvent::Error {
            message, sign_in, ..
        } = &mut ev
        {
            *sign_in = model::sign_in_failure(message);
        }
        model::wire_paths(&mut ev);
        session
            .command_budget
            .lock()
            .expect("command budget lock")
            .observe(&mut ev);
        session
            .carryover
            .lock()
            .expect("carryover lock")
            .observe(&ev);
        session
            .main_thread
            .lock()
            .expect("main thread lock")
            .observe(&ev);
        let background_running = session
            .background_work
            .lock()
            .expect("background work lock")
            .observe(&ev);
        // MCP requests may be standalone and outlive a model turn. Keep
        // attention until the final native ask settles, including across tabs.
        let pending_permission = {
            let mut asks = session.pending_asks.lock().expect("pending asks lock");
            match &ev {
                AgentEvent::PermissionRequest { request_id, .. } => {
                    if asks.len() < 256 {
                        asks.insert((0, request_id.clone()));
                    }
                }
                AgentEvent::QuestionRequest { request_id, .. } => {
                    if asks.len() < 256 {
                        asks.insert((1, request_id.clone()));
                    }
                }
                AgentEvent::ElicitationRequest { request_id, .. } => {
                    if asks.len() < 256 {
                        asks.insert((2, request_id.clone()));
                    }
                }
                AgentEvent::PermissionResolved { request_id, .. } => {
                    asks.remove(&(0, request_id.clone()));
                }
                AgentEvent::QuestionResolved { request_id, .. } => {
                    asks.remove(&(1, request_id.clone()));
                }
                AgentEvent::ElicitationResolved { request_id, .. } => {
                    asks.remove(&(2, request_id.clone()));
                }
                AgentEvent::TurnCompleted { .. } | AgentEvent::TurnAborted { .. } => {
                    asks.retain(|(kind, _)| *kind == 2)
                }
                AgentEvent::Init { .. } | AgentEvent::Exited { .. } | AgentEvent::Asleep => {
                    asks.clear()
                }
                _ => {}
            }
            !asks.is_empty()
        };
        // Native id to record in the resume index, captured under the info
        // lock but recorded AFTER it drops: index.record does a blocking
        // atomic write on possibly-NFS `~/.chimaera`, and holding the info
        // lock across it would let a slow write freeze the whole manager
        // (list() takes info locks under the sessions lock).
        let mut native_to_index: Option<String> = None;
        let mut index_to_record: Option<IndexUpdate> = None;
        let mut catalog_to_record: Option<String> = None;
        let mut prefs_to_record: Option<PrefsUpdate> = None;
        {
            let mut info = session.info.lock().expect("info lock");
            fold_session_metadata(&mut info, &ev);
            info.pending_permission = pending_permission;
            info.background_running = background_running;
            match &ev {
                AgentEvent::Init {
                    native_session_id,
                    models,
                    ..
                } => {
                    if !native_session_id.is_empty() {
                        info.native_session_id = Some(native_session_id.clone());
                        native_to_index = Some(native_session_id.clone());
                        // The process's opening model/mode are what a reopen
                        // of THIS native conversation must come back with
                        // (fold_session_metadata already copied them in).
                        // So does its auto-compact pick: a fork or rewind
                        // branch reports a new id and keeps the parent's.
                        index_to_record = Some(IndexUpdate {
                            native: native_session_id.clone(),
                            model: info.model.clone(),
                            mode: info.current_mode.clone(),
                            auto_compact: info.conversation_auto_compact,
                            ..Default::default()
                        });
                    }
                    if !models.is_empty() {
                        // Recorded AFTER the info lock drops (below): the
                        // catalog clone and the second mutex stay out of the
                        // registry's critical section.
                        catalog_to_record = Some(info.agent.clone());
                    }
                }
                AgentEvent::EffortState { effort, chosen, .. } => {
                    // The effort in effect is conversation-local (keyed by the
                    // native id): a reopen of this conversation — codex's
                    // thread/start effort, claude's post-handshake apply —
                    // starts from it. `None` records "no effort in effect".
                    if let Some(native) = &info.native_session_id {
                        index_to_record = Some(IndexUpdate {
                            native: native.clone(),
                            effort: Some(effort.clone()),
                            ..Default::default()
                        });
                    }
                    // The user's own effort pick is what the next chat of this
                    // kind starts with (both agents' in-session efforts are
                    // session-scoped, so chimaera remembers them). A bootstrap
                    // read or a model-switch reset (`chosen: false`) is not.
                    if let (true, Some(effort)) = (*chosen, effort) {
                        prefs_to_record = Some(PrefsUpdate {
                            agent: info.agent.clone(),
                            effort: Some(effort.clone()),
                            ..Default::default()
                        });
                    }
                }
                // A per-chat auto-compact pick belongs to the conversation
                // alone: a reopen writes it into the spawn's settings file,
                // over the daemon's setting. What the user picked is kept,
                // not what the CLI reports (an environment can hold it off).
                AgentEvent::AutoCompact {
                    picked: Some(picked),
                    ..
                } => {
                    info.conversation_auto_compact = Some(*picked);
                    if let Some(native) = &info.native_session_id {
                        index_to_record = Some(IndexUpdate {
                            native: native.clone(),
                            auto_compact: Some(*picked),
                            ..Default::default()
                        });
                    }
                }
                // The model in effect is the conversation's own (any reason);
                // only a user's pick (no reason) is a preference — a safety
                // reroute or a credits fallback (reason present) is not.
                AgentEvent::ModelSwitched { to, reason, .. } if model::is_real_model(to) => {
                    if let Some(native) = &info.native_session_id {
                        index_to_record = Some(IndexUpdate {
                            native: native.clone(),
                            model: Some(to.clone()),
                            ..Default::default()
                        });
                    }
                    if reason.is_none() {
                        prefs_to_record = Some(PrefsUpdate {
                            agent: info.agent.clone(),
                            model: Some(to.clone()),
                            ..Default::default()
                        });
                    }
                }
                // Likewise the permission/approval mode: the conversation's
                // own either way; a preference only when the user picked it
                // (not one the agent switched on its own, e.g. a plan exit).
                AgentEvent::ModeChanged { mode_id, chosen } => {
                    if let Some(native) = &info.native_session_id {
                        index_to_record = Some(IndexUpdate {
                            native: native.clone(),
                            mode: Some(mode_id.clone()),
                            ..Default::default()
                        });
                    }
                    if *chosen && !model::is_no_prompt_mode(mode_id) {
                        prefs_to_record = Some(PrefsUpdate {
                            agent: info.agent.clone(),
                            mode: Some(mode_id.clone()),
                            ..Default::default()
                        });
                    }
                }
                // A new turn also clears the "needs action" flag — the user
                // acted — while the status LINE stays as context until the
                // next summary supersedes it (latest-wins).
                AgentEvent::TurnStarted { .. } => {
                    info.status_needs_action = false;
                }
                AgentEvent::SessionStatus {
                    category,
                    detail,
                    needs_action,
                } => {
                    info.status_detail = Some(detail.clone());
                    info.status_category = category.clone();
                    info.status_needs_action = *needs_action;
                }
                AgentEvent::Exited { status } => {
                    info.alive = false;
                    info.asleep = false;
                    info.exit_status = *status;
                }
                AgentEvent::Asleep => info.asleep = true,
                _ => {}
            }
        }
        if let Some(agent) = catalog_to_record {
            if let AgentEvent::Init { models, .. } | AgentEvent::Catalog { models, .. } = &ev {
                self.latest_models
                    .lock()
                    .expect("latest_models lock")
                    .insert(agent, models.clone());
            }
        }
        if native_to_index.is_some() || index_to_record.is_some() {
            let index = Arc::clone(&self.index);
            let session_id = id.to_string();
            // Detached on purpose: the index write can block on NFS, and the
            // event fan-out below must not wait on it. `record` is idempotent,
            // so a detached late write is harmless. Awaiting the JoinHandle here
            // (the old code) re-coupled the pump to that write. The mapping and
            // the settings an Init carries ride one hop so they cannot land
            // out of order.
            tokio::task::spawn_blocking(move || {
                if let Some(native) = native_to_index {
                    index.record(&native, &session_id);
                }
                if let Some(update) = index_to_record {
                    index.record_settings(&update.native, &session_id, |s| {
                        if let Some(model) = update.model {
                            s.model = Some(model);
                        }
                        if let Some(effort) = update.effort {
                            s.effort = effort;
                        }
                        if let Some(mode) = update.mode {
                            s.mode = Some(mode);
                        }
                        if let Some(picked) = update.auto_compact {
                            s.auto_compact = Some(picked);
                        }
                    });
                }
            });
        }
        if let Some(update) = prefs_to_record {
            let prefs = Arc::clone(&self.prefs);
            // Same NFS rule: never park the pump on the atomic rewrite.
            tokio::task::spawn_blocking(move || {
                if let Some(model) = update.model {
                    prefs.record_model(&update.agent, &model);
                }
                if let Some(effort) = update.effort {
                    prefs.record_effort(&update.agent, &effort);
                }
                if let Some(mode) = update.mode {
                    prefs.record_mode(&update.agent, &mode);
                }
            });
        }
        let entry = session.journal.append(ev).await;
        let _ = session.events_tx.send(Arc::clone(&entry));
        // Working counts as activity. Asked at most once a second: a
        // streaming turn is hundreds of events, and the answer reads the
        // whole carryover.
        let now = now_ms();
        if now.saturating_sub(session.last_activity_ms.load(Ordering::Relaxed)) >= 1000
            && session.busy().is_some()
        {
            session.last_activity_ms.store(now, Ordering::Relaxed);
        }
        (self.on_event)(id, &entry);
    }

    /// Subscribe-then-replay so nothing is lost between the two; the
    /// returned `live` receiver may overlap the replay tail (dedupe by seq).
    /// Replay may read the journal file — call from a blocking-ok context.
    pub fn attach(&self, id: &str, last_seq: u64) -> Result<ChatAttachment> {
        let session = self.get_session(id)?;
        let live = session.events_tx.subscribe();
        let head_seq = session.journal.last_seq();
        // A client claiming a seq beyond the journal's head is stale: its
        // journal was pruned/recreated and numbering restarted lower. Replay
        // from 0 (it hard-resets on head_seq < its last_seq) rather than
        // silently dropping every "already seen" event and freezing the pane.
        let from = if last_seq > head_seq { 0 } else { last_seq };
        let replay = session.journal.replay_from(from)?;
        let info = session.info.lock().expect("info lock").clone();
        Ok(ChatAttachment {
            info,
            replay,
            live,
            native_ui: session.native_ui_events.subscribe(),
            replay_from: from,
            head_seq,
        })
    }

    pub async fn command(&self, id: &str, cmd: AgentCommand) -> Result<()> {
        self.command_as(id, cmd, None).await
    }

    /// Ephemeral UI requests never reserve a turn or enter the journal.
    pub fn native_ui(&self, id: &str, command: NativeUiCommand) -> Result<()> {
        self.get_session(id)?
            .link(|link| link.native_ui_tx.clone())
            .context("Native UI is busy or disconnected")?
            .try_send(command)
            .map_err(|_| anyhow::anyhow!("Native UI is busy or disconnected"))
    }

    /// Only the originating window receives the SDP answer. Dropping its
    /// receiver ends the call even when the driver's query queue is full.
    pub fn start_voice(&self, id: &str, offer: codex::VoiceOffer) -> Result<()> {
        self.get_session(id)?
            .link(|link| link.query_tx.clone())
            .context("kai is disconnected")?
            .try_send(subagent::DriverQuery::Voice(offer))
            .map_err(|_| anyhow::anyhow!("kai is busy or disconnected"))
    }

    /// Ask the session's LIVE driver for one subagent's conversation (codex:
    /// the child thread, readable only on its app-server connection). Never
    /// journaled. Errors when the session is gone, the driver is busy with
    /// other reads, it does not answer in time, or the agent has no such read.
    pub async fn subagent_transcript(
        &self,
        id: &str,
        agent_id: &str,
        live: bool,
    ) -> Result<subagent::SubagentTranscript> {
        let (reply, answer) = tokio::sync::oneshot::channel();
        let session = self.get_session(id)?;
        let Some(query_tx) = session.link(|link| link.query_tx.clone()) else {
            // The read needs the live driver: start it, and let the view's
            // own retry find it.
            if session.is_asleep() {
                self.wake(id);
                anyhow::bail!("the agent is starting; try again in a moment");
            }
            anyhow::bail!("the agent is no longer running");
        };
        query_tx
            .try_send(subagent::DriverQuery::SubagentTranscript {
                agent_id: agent_id.to_string(),
                live,
                reply,
            })
            .map_err(|err| match err {
                mpsc::error::TrySendError::Full(_) => {
                    anyhow::anyhow!("the agent is busy with other reads")
                }
                // The driver task dropped its receiver: a dead session kept
                // in the registry so the UI can show why.
                mpsc::error::TrySendError::Closed(_) => {
                    anyhow::anyhow!("the agent is no longer running")
                }
            })?;
        match tokio::time::timeout(SUBAGENT_READ_TIMEOUT, answer).await {
            Ok(Ok(Ok(mut transcript))) => {
                // Never through the pump: normalized here instead.
                transcript.events.iter_mut().for_each(model::wire_paths);
                Ok(transcript)
            }
            Ok(Ok(Err(reason))) => Err(anyhow::anyhow!(reason)),
            Ok(Err(_)) => Err(anyhow::anyhow!("the agent stopped before it answered")),
            Err(_) => Err(anyhow::anyhow!("the agent did not answer in time")),
        }
    }

    pub async fn detach_native_ui(&self, id: &str, client_id: &str) {
        let Ok(session) = self.get_session(id) else {
            return;
        };
        let Ok(command) = NativeUiCommand::new(
            client_id,
            "detach",
            serde_json::json!({"subtype":"ui_detach"}),
        ) else {
            return;
        };
        // Socket teardown must release Claude's attached window even when a
        // burst of renders has temporarily filled the command queue.
        let Some(native_ui_tx) = session.link(|link| link.native_ui_tx.clone()) else {
            return;
        };
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            native_ui_tx.send(command),
        )
        .await;
    }

    /// [`Self::command`] for a send the DAEMON makes on its own (not a
    /// client's): its echo journals with `UserMessage.origin = origin`, so the
    /// transcript says who spoke. Ignored for commands that are not sends.
    pub async fn command_as(
        &self,
        id: &str,
        mut cmd: AgentCommand,
        origin: Option<&'static str>,
    ) -> Result<()> {
        cmd.strip_empty_blocks();
        cmd.validate_ingress().context("invalid agent command")?;
        let session = self.get_session(id)?;
        let _order = session.command_order.lock().await;
        let mut reservation = if let Some(bytes) = cmd.retained_send_bytes() {
            let token = session
                .command_budget
                .lock()
                .expect("command budget lock")
                .reserve(bytes, origin, cmd.send_id().map(str::to_owned))?;
            Some(EnqueueReservation {
                budget: &session.command_budget,
                token: Some(token),
            })
        } else {
            None
        };
        session.last_activity_ms.store(now_ms(), Ordering::Relaxed);
        let cmd_tx = {
            let mut state = session.process.lock().expect("process lock");
            state.remember(&cmd);
            match &state.process {
                Process::Live(link) => link.cmd_tx.clone(),
                // No process can take it now: hold it for the next one and
                // ask for that process. A session whose wake failed is dead
                // (`fail_wake`), not asleep.
                Process::Stopping(_) | Process::Asleep => {
                    anyhow::ensure!(
                        matches!(state.process, Process::Stopping(_)) || session.is_asleep(),
                        "driver gone"
                    );
                    let class = cmd.while_asleep();
                    if class == model::WhileAsleep::Drop {
                        return Ok(());
                    }
                    if class == model::WhileAsleep::Hold {
                        // The latest of a setting is the one that counts.
                        state.held.retain(|(held, _)| !held.same_setting(&cmd));
                    }
                    anyhow::ensure!(
                        state.held.len() < CMD_QUEUE,
                        "the agent is still starting; try again in a moment"
                    );
                    state.held.push_back((cmd, origin));
                    // A setting waits for the process something else starts;
                    // during a stop one is coming anyway only if asked for.
                    let wake = class == model::WhileAsleep::Wake;
                    drop(state);
                    if let Some(reservation) = &mut reservation {
                        reservation.disarm();
                    }
                    if wake {
                        session.unused_startup.store(false, Ordering::Relaxed);
                        self.wake(id);
                    }
                    return Ok(());
                }
            }
        };
        let permit = cmd_tx.reserve().await.context("driver gone")?;
        if reservation.is_some() {
            // Mark before enqueue: an exit can race the first prompt while
            // the driver is still negotiating and has not echoed it yet.
            session.unused_startup.store(false, Ordering::Relaxed);
        }
        permit.send(cmd);
        if let Some(reservation) = &mut reservation {
            // The driver channel now owns the command. Keep its quota until
            // the pump observes delivery/update/exit.
            reservation.disarm();
        }
        Ok(())
    }

    /// Journal + broadcast an event the DAEMON authored (never a driver's:
    /// an [`AgentEvent::AgentMessage`] a hook delivered). It rides the
    /// pump's own queue, so it takes its seq in order with the driver's
    /// events. Never waits: a dead session or a full queue is an error the
    /// caller reports.
    pub fn annotate(self: &Arc<Self>, id: &str, ev: AgentEvent) -> Result<()> {
        let session = self.get_session(id)?;
        // Events queued while the session slept go first: a woken session
        // keeps queuing until they are journaled.
        let queued = !session
            .annotations
            .lock()
            .expect("annotations lock")
            .is_empty();
        match session.link(|link| link.annotate_tx.clone()) {
            Some(tx) if !queued => tx
                .upgrade()
                .context("driver gone")?
                .try_send(ev)
                .map_err(|err| anyhow::anyhow!("event queue unavailable: {err}")),
            // A sleeping session has no pump: journal it directly. `absorb`
            // serializes per session, so it still takes its seq in order.
            link if link.is_some() || session.is_asleep() || session.stopping() => {
                {
                    let mut waiting = session.annotations.lock().expect("annotations lock");
                    anyhow::ensure!(waiting.len() < EVENT_QUEUE, "event queue unavailable");
                    waiting.push_back(ev);
                }
                // Each task journals the oldest waiting event, not its own,
                // so they keep the order they were handed over in whichever
                // task runs first.
                let manager = Arc::clone(self);
                let id = id.to_string();
                tokio::spawn(async move {
                    let _turn = session.annotation_order.lock().await;
                    // The event leaves the queue only once it is journaled:
                    // an empty queue means settled (`annotations_settled`).
                    let next = session
                        .annotations
                        .lock()
                        .expect("annotations lock")
                        .front()
                        .cloned();
                    if let Some(ev) = next {
                        manager.absorb(&id, &session, ev).await;
                        session
                            .annotations
                            .lock()
                            .expect("annotations lock")
                            .pop_front();
                    }
                });
                Ok(())
            }
            _ => anyhow::bail!("driver gone"),
        }
    }

    /// Ask the driver to shut the child down (polite, then the end of its
    /// tree after the grace period). The pump reports the exit through the
    /// usual hooks.
    pub fn kill(&self, id: &str) -> bool {
        match self.get_session(id) {
            Ok(session) => session.stop_process(),
            Err(_) => false,
        }
    }

    /// The server's way to start a sleeping session's process again
    /// ([`ChatManager::spawn`] with a resuming spec). Set once at startup.
    pub fn on_wake(&self, hook: WakeHook) {
        let _ = self.on_wake.set(hook);
    }

    /// Ask for a sleeping session's process: what a command does, and what
    /// a client does when its user is about to type. Nothing for a session
    /// that is running.
    pub fn wake(&self, id: &str) {
        let asleep = self
            .get_session(id)
            .is_ok_and(|session| session.is_asleep() || session.stopping());
        if asleep {
            if let Some(hook) = self.on_wake.get() {
                hook(id);
            }
        }
    }

    /// Stop an idle session's process and keep the session: its row, its
    /// journal and its attached clients stay, and the next command starts a
    /// process that resumes the native conversation. Refused with the reason
    /// while anything would be cut off or lost: a turn, a held or queued
    /// message, a pending answer, background or scheduled work, an active
    /// goal, the Remote Control bridge. The exit is reported to the exit
    /// hook as [`DriverExit::Slept`] once the process is gone.
    pub async fn sleep(&self, id: &str) -> std::result::Result<(), Busy> {
        let Ok(session) = self.get_session(id) else {
            return Err(Busy("it is not running"));
        };
        // Commands are ordered behind this lock, so none can slip into the
        // process between the check and the stop. One being delivered right
        // now is work, and a delivery stuck on a wedged driver must not
        // hold up whoever asks (the idle sweep goes chat by chat).
        let Ok(_order) = session.command_order.try_lock() else {
            return Err(Busy("a message is being delivered"));
        };
        if let Some(busy) = session.busy() {
            return Err(busy);
        }
        let carry = session.carryover.lock().expect("carryover lock").clone();
        let mut state = session.process.lock().expect("process lock");
        let Process::Live(link) = std::mem::replace(&mut state.process, Process::Asleep) else {
            return Err(Busy("it is not running"));
        };
        if link.kill_tx.send(true).is_err() {
            // The driver is already gone; its own exit is on the way.
            state.process = Process::Live(link);
            return Err(Busy("it is not running"));
        }
        state.slept = carry;
        state.sleep_journaled = false;
        state.process = Process::Stopping(link);
        // Asleep from here on, for every reader: a wake asked for during
        // the stop waits for it, and a close or a respawn does not take the
        // stopping process for one to kill and wait on.
        session.info.lock().expect("info lock").asleep = true;
        Ok(())
    }

    /// Why [`Self::sleep`] would refuse right now; `None` when it would not.
    pub fn busy(&self, id: &str) -> Option<Busy> {
        match self.get_session(id) {
            Ok(session) => session.busy(),
            Err(_) => Some(Busy("it is not running")),
        }
    }

    /// The live process's pid: the root of the tree a stop ends (on Unix
    /// also its process group's id; on Windows the first process of its Job
    /// Object). `None` without a spawned process.
    pub fn process_group(&self, id: &str) -> Option<u32> {
        let session = self.get_session(id).ok()?;
        let pid = session.link(|link| link.pid.load(Ordering::Relaxed))?;
        (pid != 0).then_some(pid)
    }

    /// When the oldest command the running process started and has not
    /// settled began (epoch ms); `None` when every command settled, and for
    /// a session without a process.
    pub fn open_command_since(&self, id: &str) -> Option<u64> {
        let session = self.get_session(id).ok()?;
        session.link(|_| ())?;
        let open = session.open_commands.lock().expect("open commands lock");
        open.values().copied().min()
    }

    /// Whether the session is asleep with its process gone: what a wake
    /// waits for (the `asleep` flag is set as soon as the stop is seen).
    pub fn is_asleep(&self, id: &str) -> bool {
        self.get_session(id).is_ok_and(|session| {
            let state = session.process.lock().expect("process lock");
            matches!(state.process, Process::Asleep)
        })
    }

    /// Whether a sleep's stop is still running: the old process is going
    /// and the session cannot take a new one yet.
    pub fn is_stopping(&self, id: &str) -> bool {
        self.get_session(id).is_ok_and(|session| session.stopping())
    }

    /// Count the user's attention as activity: an idle timeout starts over.
    pub fn touch(&self, id: &str) {
        if let Ok(session) = self.get_session(id) {
            session.last_activity_ms.store(now_ms(), Ordering::Relaxed);
        }
    }

    /// How long the session has been idle: since it was last busy, took a
    /// command or was touched.
    pub fn idle_ms(&self, id: &str) -> Option<u64> {
        let session = self.get_session(id).ok()?;
        Some(now_ms().saturating_sub(session.last_activity_ms.load(Ordering::Relaxed)))
    }

    /// What the process stopped by the last [`Self::sleep`] held, for the
    /// wake to re-establish.
    pub fn slept_carryover(&self, id: &str) -> Option<Carryover> {
        let session = self.get_session(id).ok()?;
        let state = session.process.lock().expect("process lock");
        Some(state.slept.clone())
    }

    /// Register a session with no process: a chat a daemon restart leaves
    /// asleep instead of starting. Its journal is reopened, so an attaching
    /// client replays the conversation, and the first command wakes it.
    pub async fn adopt_asleep(self: &Arc<Self>, seed: AsleepSeed) -> Result<ChatInfo> {
        let id = seed.id.clone();
        anyhow::ensure!(!self.contains(&id), "chat session {id} already exists");
        let journal = self.journal_for(&id)?;
        let reopened = journal.reopened();
        let info = ChatInfo {
            id: id.clone(),
            agent: seed.agent,
            cwd: seed.cwd,
            created_at_ms: seed.created_at_ms.unwrap_or_else(now_ms),
            alive: true,
            asleep: true,
            exit_status: None,
            native_session_id: Some(seed.native_session_id),
            model: seed.model,
            current_mode: seed.mode,
            pending_permission: false,
            status_detail: None,
            status_category: None,
            status_needs_action: false,
            remote_control_url: None,
            background_running: 0,
            next_wake: None,
            goal: None,
            plan: reopened.plan.clone(),
            open_items: reopened.open_items.clone(),
            conversation_auto_compact: seed.conversation_auto_compact,
            steers_running: false,
        };
        let session = Arc::new(ChatSession {
            unused_startup: AtomicBool::new(false),
            initialized: AtomicBool::new(false),
            last_activity_ms: AtomicU64::new(now_ms()),
            open_commands: Mutex::new(HashMap::new()),
            annotations: Mutex::new(VecDeque::new()),
            annotation_order: tokio::sync::Mutex::new(()),
            process: Mutex::new(ProcessState {
                process: Process::Asleep,
                held: VecDeque::new(),
                slept: seed.carryover,
                sticky: Vec::new(),
                sleep_journaled: false,
            }),
            grants: driver::SessionGrants::default(),
            absorb_order: tokio::sync::Mutex::new(()),
            info: Mutex::new(info.clone()),
            background_work: Mutex::new(BackgroundWork::default()),
            main_thread: Mutex::new(MainThread::default()),
            pending_asks: Mutex::new(HashSet::new()),
            carryover: Mutex::new(Carryover::default()),
            journal,
            events_tx: broadcast::channel(BROADCAST_QUEUE).0,
            native_ui_events: broadcast::channel(UI_EVENT_QUEUE).0,
            command_order: tokio::sync::Mutex::new(()),
            command_budget: Mutex::new(CommandBudget::default()),
        });
        {
            use std::collections::hash_map::Entry;
            let mut sessions = self.sessions.lock().expect("sessions lock");
            match sessions.entry(id.clone()) {
                Entry::Occupied(_) => anyhow::bail!("chat session {id} already exists"),
                Entry::Vacant(slot) => {
                    slot.insert(Arc::clone(&session));
                }
            }
        }
        // The journal ends with the old daemon's `Exited` (or mid-stream,
        // after a hard stop): say what the chat is now, so a replay does
        // not read as an ended one.
        self.absorb(&id, &session, AgentEvent::Asleep).await;
        Ok(info)
    }

    /// A sleeping session's process could not be started. The session ends
    /// here, visibly: the reason is journaled as a fatal error, what was
    /// held for the process is dropped, and the entry stays in the registry
    /// dead, like any session whose driver broke. `false` when there was
    /// no sleeping session to end (it is gone, awake, or still stopping).
    pub async fn fail_wake(&self, id: &str, message: String) -> bool {
        let Ok(session) = self.get_session(id) else {
            return false;
        };
        {
            let mut state = session.process.lock().expect("process lock");
            // Once only: a session a failed wake ended stays asleep-shaped
            // (no process) and dead.
            let alive = session.info.lock().expect("info lock").alive;
            if !alive || !matches!(state.process, Process::Asleep) {
                return false;
            }
            state.held.clear();
        }
        self.absorb(
            id,
            &session,
            AgentEvent::Error {
                message,
                fatal: true,
                sign_in: false,
            },
        )
        .await;
        // `Exited` clears the Send budget and marks the info dead.
        self.absorb(id, &session, AgentEvent::Exited { status: None })
            .await;
        true
    }

    /// Retire a session without a process that is about to be replaced
    /// under its id, and take what it held for its next process, each with
    /// the origin it was sent with: the successor is handed these. From
    /// here the session refuses commands ("driver gone"), so none is held
    /// by a session nobody will wake. Empty, and nothing retired, for a
    /// session with a process.
    pub fn take_held(&self, id: &str) -> Vec<(AgentCommand, Option<&'static str>)> {
        let Ok(session) = self.get_session(id) else {
            return Vec::new();
        };
        let mut state = session.process.lock().expect("process lock");
        if !matches!(state.process, Process::Asleep) {
            return Vec::new();
        }
        {
            let mut info = session.info.lock().expect("info lock");
            info.asleep = false;
            info.alive = false;
        }
        state.held.drain(..).collect()
    }

    /// Whether daemon events handed to a sleeping session are all in its
    /// journal ([`Self::annotate`]): a successor's journal waits for this.
    pub fn annotations_settled(&self, id: &str) -> bool {
        self.get_session(id).is_ok_and(|session| {
            session
                .annotations
                .lock()
                .expect("annotations lock")
                .is_empty()
        }) || !self.contains(id)
    }

    /// Drop a (dead) session from the registry. The journal file stays — it
    /// seeds history if the conversation is resumed.
    pub fn remove(&self, id: &str) -> Option<ChatInfo> {
        self.sessions
            .lock()
            .expect("sessions lock")
            .remove(id)
            .map(|s| s.info.lock().expect("info lock").clone())
    }

    pub fn get(&self, id: &str) -> Option<ChatInfo> {
        self.sessions
            .lock()
            .expect("sessions lock")
            .get(id)
            .map(|s| s.info.lock().expect("info lock").clone())
    }

    /// A new session with no initialization, prior history or submitted
    /// prompt. Only these may be automatically closed on startup failure.
    pub fn is_unused_startup(&self, id: &str) -> bool {
        self.get_session(id)
            .is_ok_and(|session| session.unused_startup.load(Ordering::Relaxed))
    }

    /// Coherent lifecycle evidence: the process's carryover and whether any
    /// input is still queued for it (accepted, not yet answered by a turn).
    pub fn input_activity(&self, id: &str) -> Option<(Carryover, bool)> {
        let session = self.get_session(id).ok()?;
        let budget = session.command_budget.lock().expect("command budget lock");
        let carry = session.carryover.lock().expect("carryover lock").clone();
        Some((carry, budget.sends != 0))
    }

    /// The running turn and the main-thread calls it waits on; `None` while
    /// no turn runs. Not on the session-list wire: agent communication reads
    /// it when a message arrives.
    pub fn main_wait(&self, id: &str) -> Option<MainWait> {
        self.sessions
            .lock()
            .expect("sessions lock")
            .get(id)
            .and_then(|s| s.main_thread.lock().expect("main thread lock").snapshot())
    }

    /// The session's [`Carryover`] — what a restart would cut off. A
    /// sleeping session's is the one taken at its sleep: the stopped
    /// process's own was cleared with it.
    pub fn carryover(&self, id: &str) -> Option<Carryover> {
        let session = self.get_session(id).ok()?;
        {
            let state = session.process.lock().expect("process lock");
            if !matches!(state.process, Process::Live(_)) {
                return Some(state.slept.clone());
            }
        }
        let carry = session.carryover.lock().expect("carryover lock").clone();
        Some(carry)
    }

    pub fn list(&self) -> Vec<ChatInfo> {
        let mut infos: Vec<ChatInfo> = self
            .sessions
            .lock()
            .expect("sessions lock")
            .values()
            .map(|s| s.info.lock().expect("info lock").clone())
            .collect();
        infos.sort_by_key(|i| i.created_at_ms);
        infos
    }

    pub fn contains(&self, id: &str) -> bool {
        self.sessions
            .lock()
            .expect("sessions lock")
            .contains_key(id)
    }

    /// The native-session-id → chimaera-session index (resume seeding).
    pub fn index(&self) -> &JournalIndex {
        &self.index
    }

    /// Enforce the chat journal directory's byte/file budget with
    /// [`journal::prune_dir`], evicting history (dead sessions' journals,
    /// kept on disk to seed resumes) oldest-first. Every session in this
    /// registry is protected; `keep` adds the ids only the caller knows are
    /// still in use — a session between processes (respawn, view switch,
    /// resurrection) owns a journal it is about to reopen. Blocking fs: run
    /// it off the reactor.
    pub fn prune_journal_dir(&self, mut keep: HashSet<String>) {
        keep.extend(self.sessions.lock().expect("sessions lock").keys().cloned());
        if let Err(err) = journal::prune_dir(
            &self.journal_dir,
            journal::DIR_MAX_BYTES,
            journal::DIR_MAX_FILES,
            &keep,
        ) {
            tracing::warn!(%err, "chat journal prune failed");
        }
    }

    pub fn journal_dir(&self) -> &PathBuf {
        &self.journal_dir
    }

    /// Seed a not-yet-spawned session's journal from a pre-built event history
    /// (transcript import) — see [`journal::seed_journal`]. Blocking fs; the
    /// caller must run it off the reactor and before spawning the session, so
    /// [`Journal::open`] picks up the seeded seq tail.
    pub fn seed_journal(&self, session_id: &str, events: &[AgentEvent]) -> Result<()> {
        journal::seed_journal(&self.journal_dir, session_id, events)
    }

    fn get_session(&self, id: &str) -> Result<Arc<ChatSession>> {
        self.sessions
            .lock()
            .expect("sessions lock")
            .get(id)
            .cloned()
            .with_context(|| format!("no chat session {id}"))
    }
}

/// Wall-clock epoch ms — shared by the pump's timestamps and the claude
/// driver's background-task start stamps (journal.rs keeps its own private
/// copy to stay self-contained).
pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_commands_hold_what_started_and_did_not_settle() {
        use model::ToolStatus::{Completed, Failed, InProgress};
        let mut open = HashMap::new();
        fold_command(&mut open, "a", InProgress, true, 10);
        fold_command(&mut open, "b", InProgress, true, 20);
        // A repeat keeps the first start; another tool's update adds nothing.
        fold_command(&mut open, "a", InProgress, true, 30);
        fold_command(&mut open, "read-1", InProgress, false, 40);
        assert_eq!(open.values().copied().min(), Some(10));
        assert_eq!(open.len(), 2);
        fold_command(&mut open, "a", Completed, false, 50);
        assert_eq!(open.values().copied().min(), Some(20));
        fold_command(&mut open, "b", Failed, false, 60);
        assert!(open.is_empty());
        for n in 0..OPEN_COMMANDS_MAX + 5 {
            fold_command(&mut open, &format!("c{n}"), InProgress, true, n as u64);
        }
        assert_eq!(open.len(), OPEN_COMMANDS_MAX);
    }

    fn chat_info_with_metadata(model: Option<&str>, mode: Option<&str>) -> ChatInfo {
        ChatInfo {
            id: "chat-1".into(),
            agent: "codex".into(),
            cwd: PathBuf::from("/workspace"),
            created_at_ms: 0,
            alive: true,
            asleep: false,
            exit_status: None,
            native_session_id: None,
            model: model.map(str::to_string),
            current_mode: mode.map(str::to_string),
            pending_permission: false,
            status_detail: None,
            status_category: None,
            status_needs_action: false,
            remote_control_url: None,
            background_running: 0,
            next_wake: None,
            goal: None,
            plan: None,
            open_items: Vec::new(),
            conversation_auto_compact: None,
            steers_running: false,
        }
    }

    /// The row carries the task list's brief and the open items as they
    /// stand, and loses both when the process exits.
    #[test]
    fn session_metadata_folds_the_plan_brief_and_open_items() {
        use model::{OpenItem, PlanEntry, PlanStatus};
        let mut info = chat_info_with_metadata(None, None);
        let entry = |content: &str, status| PlanEntry {
            content: content.into(),
            status,
            ..PlanEntry::default()
        };
        fold_session_metadata(
            &mut info,
            &AgentEvent::Plan {
                entries: vec![
                    entry("Read the data", PlanStatus::Done),
                    entry("Fit the model", PlanStatus::InProgress),
                    entry("Plot", PlanStatus::Todo),
                ],
            },
        );
        assert_eq!(
            info.plan,
            Some(PlanBrief {
                done: 1,
                total: 3,
                current: Some("Fit the model".into()),
                next: Some("Plot".into()),
                steps: vec![
                    PlanStep {
                        text: "Read the data".into(),
                        status: PlanStatus::Done,
                    },
                    PlanStep {
                        text: "Fit the model".into(),
                        status: PlanStatus::InProgress,
                    },
                    PlanStep {
                        text: "Plot".into(),
                        status: PlanStatus::Todo,
                    },
                ],
            })
        );
        // The next step is what `advance` would pick: after the one in
        // progress, else the first to-do from the top.
        let wrapped = PlanBrief::of(&[
            entry("Plot", PlanStatus::Todo),
            entry("Read", PlanStatus::Done),
            entry("Fit", PlanStatus::InProgress),
        ])
        .unwrap();
        assert_eq!(wrapped.next.as_deref(), Some("Plot"));
        let idle = PlanBrief::of(&[
            entry("Read", PlanStatus::Done),
            entry("Fit", PlanStatus::Todo),
            entry("Plot", PlanStatus::Todo),
        ])
        .unwrap();
        assert_eq!((idle.current, idle.next.as_deref()), (None, Some("Fit")));
        let last = PlanBrief::of(&[
            entry("Read", PlanStatus::Done),
            entry("Fit", PlanStatus::InProgress),
        ])
        .unwrap();
        assert_eq!(last.next, None);
        // The steps are capped in number and length; `total` counts all.
        let long: Vec<PlanEntry> = (0..PLAN_BRIEF_STEPS_MAX + 4)
            .map(|i| entry(&format!("{i} {}", "x".repeat(300)), PlanStatus::Todo))
            .collect();
        let capped = PlanBrief::of(&long).unwrap();
        assert_eq!(capped.total, PLAN_BRIEF_STEPS_MAX + 4);
        assert_eq!(capped.steps.len(), PLAN_BRIEF_STEPS_MAX);
        assert!(capped
            .steps
            .iter()
            .all(|s| s.text.len() <= PLAN_BRIEF_STEP_MAX + 3));
        fold_session_metadata(&mut info, &AgentEvent::Plan { entries: vec![] });
        assert_eq!(info.plan, None, "an empty plan is no plan");
        fold_session_metadata(
            &mut info,
            &AgentEvent::Plan {
                entries: vec![entry("Plot", PlanStatus::Todo)],
            },
        );
        let item = OpenItem {
            id: "a".into(),
            question: "Which?".into(),
            why: "w".into(),
            pick: "p".into(),
            because: "b".into(),
            options: Vec::new(),
            raised_ms: 1,
            updated_ms: 1,
        };
        fold_session_metadata(
            &mut info,
            &AgentEvent::OpenItems {
                items: vec![item.clone()],
                closed: Vec::new(),
            },
        );
        assert_eq!(info.open_items, vec![item]);
        let row = serde_json::to_value(&info).unwrap();
        assert_eq!(
            row["plan"],
            serde_json::json!({"done": 0, "total": 1, "next": "Plot",
                "steps": [{"text": "Plot", "status": "todo"}]})
        );
        assert_eq!(row["open_items"][0]["id"], "a");
        fold_session_metadata(&mut info, &AgentEvent::Exited { status: Some(0) });
        assert_eq!(info.plan, None);
        assert!(info.open_items.is_empty());
        let row = serde_json::to_value(&info).unwrap();
        assert!(row.get("plan").is_none() && row.get("open_items").is_none());
    }

    #[test]
    fn session_metadata_tracks_authoritative_init_and_model_switches() {
        let mut info = chat_info_with_metadata(Some("old-model"), Some("old-mode"));
        fold_session_metadata(
            &mut info,
            &AgentEvent::Init {
                native_session_id: "thread-1".into(),
                model: None,
                modes: Vec::new(),
                current_mode: None,
                slash_commands: Vec::new(),
                models: Vec::new(),
                agent_version: None,
                remote_control_available: false,
                remote_control_auto_enable: false,
                remote_control: None,
            },
        );
        assert_eq!(info.model, None, "a complete Init clears stale model state");
        assert_eq!(
            info.current_mode, None,
            "a complete Init clears stale mode state"
        );

        fold_session_metadata(
            &mut info,
            &AgentEvent::ModelSwitched {
                from: None,
                to: "rerouted-model".into(),
                reason: Some("server reroute".into()),
                retract_current_turn: false,
            },
        );
        assert_eq!(info.model.as_deref(), Some("rerouted-model"));

        fold_session_metadata(
            &mut info,
            &AgentEvent::ModeChanged {
                mode_id: "auto-review".into(),
                chosen: false,
            },
        );
        assert_eq!(info.current_mode.as_deref(), Some("auto-review"));

        // The user's pick, once the driver acked it, is the mode the next
        // turn runs in: the row shows it at once.
        fold_session_metadata(
            &mut info,
            &AgentEvent::ModeChanged {
                mode_id: "read-only".into(),
                chosen: true,
            },
        );
        assert_eq!(info.current_mode.as_deref(), Some("read-only"));
    }

    #[test]
    fn main_thread_names_what_the_running_turn_waits_on() {
        use model::{ToolKind, ToolStatus};
        let call = |id: &str, kind: ToolKind, title: &str, cross_turn: bool| AgentEvent::ToolCall {
            id: id.into(),
            kind,
            title: title.into(),
            locations: Vec::new(),
            status: ToolStatus::InProgress,
            cross_turn,
            command: None,
        };
        let done = |id: &str| AgentEvent::ToolCallUpdate {
            id: id.into(),
            status: ToolStatus::Completed,
            content: None,
        };
        let mut main = MainThread::default();
        assert_eq!(main.snapshot(), None, "no turn, nothing to wait on");
        main.observe(&AgentEvent::TurnStarted {
            turn_id: "t1".into(),
        });
        assert!(main.snapshot().is_some_and(|w| w.calls.is_empty()));
        main.observe(&call("cmd", ToolKind::Execute, "Run tests", false));
        main.observe(&call("tu-agent", ToolKind::Agent, "Agent: audit", false));
        // Beside the thread, not in it: a codex delegated agent and a
        // claude subagent row with no foreground Agent call.
        main.observe(&call("agent:th#1", ToolKind::Agent, "Agent: Dewey", true));
        main.observe(&call("task:a1", ToolKind::Agent, "Agent: bg", false));
        let wait = main.snapshot().unwrap();
        assert_eq!(wait.calls.len(), 2);
        let longest = wait.longest().unwrap();
        assert_eq!(
            (longest.id.as_str(), longest.kind),
            ("tu-agent", WaitKind::Subagent)
        );
        main.observe(&done("tu-agent"));
        let wait = main.snapshot().unwrap();
        assert_eq!(wait.longest().map(|c| c.kind), Some(WaitKind::Command));
        // Codex's collab wait is a subagent wait too.
        main.observe(&call(
            "call_w",
            ToolKind::Other,
            codex::COLLAB_WAIT_TITLE,
            false,
        ));
        assert_eq!(
            main.snapshot().unwrap().longest().map(|c| c.id.clone()),
            Some("call_w".into())
        );
        main.observe(&AgentEvent::TurnCompleted {
            turn_id: "t1".into(),
            usage: model::Usage::default(),
        });
        assert_eq!(main.snapshot(), None);
    }

    #[test]
    fn background_work_counts_cross_turn_agents_until_their_own_close() {
        let mut work = BackgroundWork::default();
        let opened = AgentEvent::ToolCall {
            id: "agent:sub-1".into(),
            kind: model::ToolKind::Agent,
            title: "Agent: analyst".into(),
            locations: Vec::new(),
            status: model::ToolStatus::InProgress,
            cross_turn: true,
            command: None,
        };
        assert_eq!(work.observe(&opened), 1);
        assert_eq!(work.observe(&opened), 1, "a row upsert never double-counts");

        assert_eq!(
            work.observe(&AgentEvent::TurnCompleted {
                turn_id: "parent".into(),
                usage: model::Usage::default(),
            }),
            1,
            "the parent turn boundary does not end its child thread"
        );
        assert_eq!(
            work.observe(&AgentEvent::ToolCallUpdate {
                id: "agent:sub-1".into(),
                status: model::ToolStatus::Completed,
                content: None,
            }),
            0,
            "the child's own terminal update clears the count"
        );
    }

    #[test]
    fn command_budget_bounds_bytes_and_releases_on_delivery() {
        let mut budget = CommandBudget::default();
        let first = budget
            .reserve(RETAINED_SEND_BYTES_MAX - 1, None, None)
            .unwrap();
        assert_eq!(budget.reserve(2, None, None), Err(CommandQueueFull));
        budget.observe(&mut AgentEvent::UserMessage {
            text: "queued".to_string(),
            attachments: 0,
            attachment_paths: Vec::new(),
            id: Some("q1".to_string()),
            queued: true,
            after_turn: false,
            origin: None,
        });
        assert_eq!(budget.bytes, RETAINED_SEND_BYTES_MAX - 1);
        budget.observe(&mut AgentEvent::UserMessageUpdate {
            id: "q1".to_string(),
            state: model::UserMessageState::Sent,
        });
        assert_eq!(budget.bytes, 0);
        assert_eq!(budget.sends, 0);
        // The reservation was assigned, so a late enqueue-failure cleanup is
        // harmless rather than releasing some unrelated future command.
        budget.release_unassigned(first);
        assert_eq!(budget.sends, 0);
    }

    #[test]
    fn command_budget_bounds_tiny_send_count_and_clears_on_exit() {
        let mut budget = CommandBudget::default();
        for _ in 0..RETAINED_SENDS_MAX {
            budget.reserve(0, None, None).unwrap();
        }
        assert_eq!(budget.reserve(0, None, None), Err(CommandQueueFull));
        budget.observe(&mut AgentEvent::Exited { status: None });
        assert_eq!(budget.bytes, 0);
        assert_eq!(budget.sends, 0);
        assert!(budget.unassigned.is_empty());
    }

    #[test]
    fn idless_feedback_does_not_consume_a_send_reservation() {
        let mut budget = CommandBudget::default();
        budget.reserve(1024, None, None).unwrap();
        budget.observe(&mut AgentEvent::UserMessage {
            text: "try a dry run first".to_string(),
            attachments: 0,
            attachment_paths: Vec::new(),
            id: None,
            queued: false,
            after_turn: false,
            origin: None,
        });
        assert_eq!(budget.bytes, 1024);
        assert_eq!(budget.unassigned.len(), 1);

        budget.observe(&mut AgentEvent::UserMessage {
            text: "the actual send".to_string(),
            attachments: 0,
            attachment_paths: Vec::new(),
            id: Some("q1".to_string()),
            queued: true,
            after_turn: false,
            origin: None,
        });
        assert!(budget.unassigned.is_empty());
        assert!(budget.queued.contains_key("q1"));
    }

    #[test]
    fn enqueue_reservation_drop_releases_quota_unless_disarmed() {
        let budget = Mutex::new(CommandBudget::default());
        let token = budget.lock().unwrap().reserve(1024, None, None).unwrap();
        {
            let _guard = EnqueueReservation {
                budget: &budget,
                token: Some(token),
            };
        }
        assert_eq!(budget.lock().unwrap().bytes, 0);

        let token = budget.lock().unwrap().reserve(2048, None, None).unwrap();
        {
            let mut guard = EnqueueReservation {
                budget: &budget,
                token: Some(token),
            };
            guard.disarm();
        }
        assert_eq!(budget.lock().unwrap().bytes, 2048);
    }

    /// A keyed send (`SendIfRunning`) pairs by its key: settled with no echo
    /// it gives its reservation back, and a later send's echo never takes
    /// its slot or its origin.
    #[test]
    fn keyed_sends_pair_by_key_never_by_position() {
        let mut budget = CommandBudget::default();
        budget
            .reserve(64, Some(model::ORIGIN_AGENT), Some("k1".into()))
            .unwrap();
        budget.reserve(32, None, None).unwrap();
        let mut plain = AgentEvent::UserMessage {
            text: "mine".to_string(),
            attachments: 0,
            attachment_paths: Vec::new(),
            id: Some("m1".to_string()),
            queued: false,
            after_turn: false,
            origin: None,
        };
        budget.observe(&mut plain);
        assert!(
            matches!(&plain, AgentEvent::UserMessage { origin: None, .. }),
            "{plain:?}"
        );
        assert_eq!(budget.sends, 1, "only the keyed send is still held");
        let mut dropped = AgentEvent::UserMessageUpdate {
            id: "k1".to_string(),
            state: model::UserMessageState::Dropped,
        };
        budget.observe(&mut dropped);
        assert_eq!((budget.sends, budget.bytes), (0, 0));
        assert!(budget.unassigned.is_empty());
    }

    #[test]
    fn daemon_origin_rides_the_echo_its_reservation_pairs_with() {
        let mut budget = CommandBudget::default();
        budget
            .reserve(64, Some(model::ORIGIN_RESTART), None)
            .unwrap();
        budget.reserve(64, None, None).unwrap();
        // Id-less feedback consumes nothing, so it cannot steal the tag.
        let mut feedback = AgentEvent::UserMessage {
            text: "feedback".to_string(),
            attachments: 0,
            attachment_paths: Vec::new(),
            id: None,
            queued: false,
            after_turn: false,
            origin: None,
        };
        budget.observe(&mut feedback);
        let origin_of = |ev: &AgentEvent| match ev {
            AgentEvent::UserMessage { origin, .. } => origin.clone(),
            _ => unreachable!(),
        };
        assert_eq!(origin_of(&feedback), None);
        let echo = |id: &str| AgentEvent::UserMessage {
            text: "sent".to_string(),
            attachments: 0,
            attachment_paths: Vec::new(),
            id: Some(id.to_string()),
            queued: false,
            after_turn: false,
            origin: None,
        };
        let mut first = echo("m1");
        budget.observe(&mut first);
        assert_eq!(origin_of(&first).as_deref(), Some(model::ORIGIN_RESTART));
        let mut second = echo("m2");
        budget.observe(&mut second);
        assert_eq!(origin_of(&second), None, "a client send stays untagged");
    }

    fn running_task(id: &str, task_type: &str) -> model::BackgroundTask {
        model::BackgroundTask {
            id: id.into(),
            task_type: task_type.into(),
            description: format!("{id} work"),
            status: "running".into(),
            started_at_ms: 1,
            workflow_name: None,
            agents: Vec::new(),
            agents_total: 0,
            agents_done: 0,
            monitor: false,
            ambient: false,
            model: None,
            tool_use_id: None,
        }
    }

    #[test]
    fn carryover_tracks_what_dies_with_the_process() {
        use model::RemoteControlState as Rc;

        let mut carry = Carryover::default();
        assert!(!carry.interrupted_work());

        carry.observe(&AgentEvent::RemoteControl {
            state: Rc::Connected,
            session_url: Some("https://claude.ai/code/session_x".into()),
            name: None,
            detail: None,
        });
        carry.observe(&AgentEvent::EffortState {
            effort: Some("xhigh".into()),
            ultracode: true,
            chosen: true,
        });
        let mut monitor = running_task("bg-2", "local_bash");
        monitor.monitor = true;
        let mut settled = running_task("bg-3", "local_bash");
        settled.status = "completed".into();
        let mut ambient = running_task("bg-4", "local_bash");
        ambient.ambient = true;
        carry.observe(&AgentEvent::BackgroundTasks {
            tasks: vec![
                running_task("bg-1", "local_bash"),
                monitor,
                settled,
                ambient,
            ],
            closed: Vec::new(),
        });
        assert!(carry.remote_control && carry.ultracode);
        assert_eq!(
            carry
                .background
                .iter()
                .map(|t| (t.id.as_str(), t.monitor))
                .collect::<Vec<_>>(),
            [("bg-1", false), ("bg-2", true)],
            "settled and ambient tasks are not work to pick up"
        );
        assert!(carry.interrupted_work(), "background work alone counts");

        carry.observe(&AgentEvent::TurnStarted {
            turn_id: "t1".into(),
        });
        assert!(carry.turn_in_flight);
        // Claude's mid-process Init repeats the live bridge; it never wipes it.
        carry.observe(&AgentEvent::Init {
            native_session_id: "native".into(),
            model: None,
            modes: Vec::new(),
            current_mode: None,
            slash_commands: Vec::new(),
            models: Vec::new(),
            agent_version: None,
            remote_control_available: true,
            remote_control_auto_enable: false,
            remote_control: Some(model::RemoteControlSnapshot {
                state: Rc::Connected,
                session_url: None,
                name: None,
            }),
        });
        assert!(carry.remote_control);
        carry.observe(&AgentEvent::TurnAborted {
            turn_id: "t1".into(),
            reason: "interrupted".into(),
            interrupted: true,
        });
        assert!(!carry.turn_in_flight);

        assert_eq!(carry.pickup_at_ms, 0);
        carry.observe(&AgentEvent::UserMessage {
            text: "pick up".into(),
            attachments: 0,
            attachment_paths: Vec::new(),
            id: Some("m1".into()),
            queued: false,
            after_turn: false,
            origin: Some(model::ORIGIN_RESTART.into()),
        });
        assert!(carry.pickup_at_ms > 0, "the pick-up is stamped");

        carry.observe(&AgentEvent::Exited { status: Some(0) });
        assert_eq!(carry, Carryover::default(), "nothing outlives the process");
    }
}
