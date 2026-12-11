//! Driver harness: what every structured-agent driver plugs into.
//!
//! A driver is a tokio task that owns one child process's stdio, translates
//! its native protocol into [`AgentEvent`]s, and consumes [`AgentCommand`]s.
//! The harness fixes the contract around it: spawn inputs, the handshake
//! watchdog, cancellation during startup, and exit classification. The
//! server decides how to present a failed startup without changing surfaces.

use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::JoinHandle;

use crate::model::{cap_output, AgentCommand, AgentEvent, COALESCE_INTERVAL_MS};
use crate::native_ui::{NativeUiCommand, NativeUiEvent};
use crate::ndjson::{JsonlChild, JsonlSink, JsonlStream};
use crate::subagent::DriverQuery;

/// Login setup, workspace hooks and MCP discovery can precede initialization
/// (a real SessionStart hook alone took 15s). Shared by every provider; this
/// is a startup deadline, never an idle-chat expiry.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(60);
/// Polite-shutdown grace before SIGKILL.
pub const KILL_GRACE: Duration = Duration::from_secs(3);

/// Interrupt-watchdog deadline, counted in harness `tick`s (~1.5s at
/// `COALESCE_INTERVAL_MS`). Both mappers arm it on `AgentCommand::Interrupt`
/// and abort a still-open turn when it expires.
///
/// Why a deadline and not the interrupt ack: interrupt-when-idle is a CLI
/// no-op on BOTH drivers (claude's `interrupt` control acks nothing about the
/// turn; codex answers "no active turn to interrupt"), so without this a
/// session wedged as "running" could never be escaped by pressing stop. The
/// grace is only a floor for the genuine case — a real is_error `result`
/// (claude) or `turn/completed{interrupted}` (codex) lands first and disarms
/// the grace through the per-turn reset, so a live turn is never
/// double-aborted.
pub const INTERRUPT_GRACE_TICKS: u32 = (1500 / COALESCE_INTERVAL_MS) as u32;

/// Idle-flush deadline, counted in harness `tick`s (~1.5s at
/// `COALESCE_INTERVAL_MS`), armed while the driver is idle with messages still
/// queued. Codex uses it as a defensive rescue when a turn ends underneath an
/// unidentified `turn/start`, leaving the next-run FIFO idle with no ordinary
/// completion edge left to promote it. Claude's held queue flushes directly on
/// every result and no longer needs this timer (see PROTOCOL.md Pass 13).
pub const IDLE_FLUSH_GRACE_TICKS: u32 = (1500 / COALESCE_INTERVAL_MS) as u32;

/// Everything needed to start a driver. `argv` is COMPLETE (binary plus all
/// flags, already login-shell wrapped by the server) — argv assembly stays
/// in chimaera-server's launcher where it is unit-tested; drivers only speak
/// protocol.
#[derive(Clone, Debug)]
pub struct SpawnSpec {
    pub session_id: String,
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    /// Env vars to strip from the inherited environment before spawning — the
    /// daemon's own launcher context (e.g. `CLAUDE_CODE_CHILD_SESSION`), which
    /// must never leak into the agent and make it think it's a nested child.
    pub env_remove: Vec<String>,
    /// The agent's native session handle when known at spawn (claude
    /// `--session-id`/`--resume` value, codex thread id to resume).
    pub pinned_native_id: Option<String>,
    /// Model selected when the session was created. Codex consumes this on
    /// `thread/start` / `thread/resume`; Claude already receives its initial
    /// model through launcher argv and ignores this protocol-side copy.
    pub initial_model: Option<String>,
    /// Reasoning effort to apply while opening a Codex thread. For resumes,
    /// this is that thread's last user-selected value. When absent (including
    /// every fresh thread), the driver reads Codex's own
    /// `model_reasoning_effort` config before falling back to the model
    /// default. Claude ignores this protocol-side copy.
    /// (Claude too, since the prefs feature: applied right after the
    /// handshake via `apply_flag_settings`, session-scoped, skipped when the
    /// catalog says `initial_model` has no effort knob.)
    pub initial_effort: Option<String>,
    /// Permission/approval mode to start in (a `ModeInfo.id` of that
    /// driver's catalog): applied right after the handshake like a header
    /// pick when it differs from the agent's opening mode. The daemon's
    /// per-agent prefs feed it; `None` = the agent's own default.
    pub initial_mode: Option<String>,
    /// What the user allowed "for this session" so far. The manager sets
    /// it to the session's own list, so a process started for a sleeping
    /// session answers as the stopped one would have.
    pub session_grants: SessionGrants,
    /// Turn claude's session-scoped ultracode on after the handshake, like a
    /// header pick but not recorded as one (a resurrected session had it on
    /// when the daemon restarted). Codex has no ultracode and ignores it.
    pub initial_ultracode: bool,
    /// The auto-compact pick of the conversation this spawn reopens (a
    /// resume, rewind or fork of it). The server already wrote it into the
    /// generated `--settings` file, so no driver applies it; the manager
    /// records it under the native id the spawn reports, which is how a
    /// fork or rewind branch inherits its parent's pick. `None` = no pick.
    pub conversation_auto_compact: Option<bool>,
    /// The daemon's auto-compact threshold (`agents.autoCompactAt`), a
    /// percentage of the agent's usable window. Codex opens the thread with
    /// it as `model_post_turn_compact_threshold_percent` (start, resume and
    /// fork alike; the thread keeps it for its process). Claude ignores this
    /// copy: the server writes it into the generated `--settings` `env`.
    pub auto_compact_at: Option<u8>,
    /// The binary's `--version` line as the server probed it (`None` when
    /// the probe failed). Neither wire protocol offers a reliable version
    /// handshake (see PROTOCOL.md), so the server-side probe is the source:
    /// journaled on `Init`, compared against the driver's tested pin for
    /// the non-fatal drift notice.
    pub agent_version: Option<String>,
    /// Conversation-rewind respawn (codex): drop this many trailing turns via
    /// `thread/rollback` right after `thread/resume`. Claude ignores it — its
    /// fork rides argv (`--fork-session --resume-session-at`).
    pub rollback_turns: Option<u32>,
    /// Native conversation fork point. Claude consumes this through launcher
    /// argv (`--fork-session --resume-session-at`); Codex opens with
    /// `thread/fork {threadId,lastTurnId}` instead of `thread/resume`.
    pub fork_at: Option<String>,
    /// Quiet portable-fork context. Codex passes it as thread-open developer
    /// instructions; Claude receives the same text through the launcher's
    /// `--append-system-prompt-file`. ACP holds it until the first real send.
    /// Opening a fork never creates a synthetic turn or agent response.
    pub portable_context: Option<String>,
    /// Developer-role context added to the thread's history right after it
    /// opens — a cluster job's facts. Codex-only (`thread/inject_items`, over
    /// stdin, never argv), injected again after every compaction, which drops
    /// it (Pass 69); Claude gets the same text through its SessionStart
    /// command hook. It reaches resumed threads too, whose opening
    /// instructions Codex never replaces (PROTOCOL.md Pass 41).
    pub developer_note: Option<String>,
    /// ACP MCP servers, supplied by the embedder over stdin (never argv).
    pub mcp_servers: Vec<Value>,
    /// MCP tool calls the embedder has already consented to: the driver
    /// answers their approval prompts accept itself instead of surfacing a
    /// PermissionRequest. Codex — its app-server elicits EVERY MCP tool call
    /// regardless of approval-mode config (live-probed, PROTOCOL.md Pass
    /// 19) — and the ACP agents, which have no pre-allow config at all
    /// (Pass 45): a pre-allow must answer at the prompt, in each agent's
    /// own pinned frame shape. Claude ignores it (its pre-allows ride the
    /// settings file).
    pub mcp_auto_approve: Option<McpAutoApprove>,
    /// Turn the agent's Remote Control bridge on right after the handshake,
    /// registered under this display name. The embedder's standing choice (a
    /// chimaera setting), honored only where the CLI offers the bridge
    /// (`Init.remote_control_available`) — otherwise a Notice says why not.
    /// `None` = leave it to the user's in-session toggle.
    pub remote_control: Option<String>,
    /// Conversation rewind (codex): the native id of the FIRST dropped turn —
    /// `thread/revert {beforeTurnId}` excludes it and every later turn. The
    /// modern path (0.153+: paginated threads refuse the deprecated
    /// `thread/rollback`); `rollback_turns` stays the fallback count for an
    /// older app-server without the method.
    pub revert_before_turn: Option<String>,
    /// Original creation time to stamp on the `ChatInfo` (epoch ms), for a
    /// session being RESURRECTED — so its age survives a daemon restart
    /// instead of resetting to "now". `None` on a fresh spawn (stamped at
    /// creation).
    pub created_at_ms: Option<u64>,
    /// The agent resumes an existing conversation (claude `--resume`), so
    /// what that conversation scheduled and its goal come back with it. A
    /// fresh conversation starts with neither, whatever the journal says.
    pub resumes: bool,
    /// Session jobs the previous process held (claude `CronCreate`): its
    /// `--resume` restores them, so the driver starts out knowing them and
    /// the manager journals them at spawn. Empty on a fresh spawn.
    pub carried_jobs: Vec<crate::model::ScheduledJob>,
    /// The goal the previous process held, when the agent's own resume
    /// keeps it (claude). The manager journals it at spawn (`None` resets a
    /// stale one: Codex re-reads its thread's goal itself).
    pub carried_goal: Option<crate::model::GoalState>,
    pub handshake_timeout: Duration,
    /// Holds the child's spawn until the embedder says its working folder
    /// is ready: a new chat opens at once while its worktree is still being
    /// checked out. `None` = spawn now.
    pub start_gate: Option<StartGate>,
    /// True when this ACP process was launched with its no-prompt flag
    /// (`agy acp --dangerously-skip-permissions`, `cursor-agent --force acp`).
    /// The server itself still reports its native mode (`default`/`agent`), so
    /// the driver reflects [`crate::model::ACP_BYPASS_MODE`] while this is set.
    pub launch_bypass: bool,
}

/// What a held spawn waits on. The embedder sends `Some(Ok(()))` once
/// `SpawnSpec::cwd` exists, or `Some(Err(why))`, which ends the startup
/// with `why` as its visible error; a dropped sender ends it too. The
/// startup budget (`handshake_timeout`) starts only after the gate opens.
#[derive(Clone, Debug)]
pub struct StartGate {
    /// The startup line shown while it holds ("Setting up worktree…").
    pub waiting: String,
    pub ready: watch::Receiver<Option<Result<(), String>>>,
}

/// A standing consent for MCP tool calls, scoped to one configured server.
/// The embedder (chimaera-server) records WHO consented and why — the
/// Mastermind's user-picked ask/auto mode; drivers only apply it.
#[derive(Clone, Debug)]
pub struct McpAutoApprove {
    /// The configured MCP server name (e.g. "chimaera").
    pub server: String,
    /// Pre-approved tool names; `None` pre-approves the whole server.
    pub tools: Option<Vec<String>>,
}

impl SpawnSpec {
    pub fn new(session_id: impl Into<String>, argv: Vec<String>, cwd: PathBuf) -> Self {
        Self {
            session_id: session_id.into(),
            argv,
            cwd,
            env: Vec::new(),
            env_remove: Vec::new(),
            pinned_native_id: None,
            initial_model: None,
            initial_effort: None,
            initial_mode: None,
            session_grants: SessionGrants::default(),
            initial_ultracode: false,
            conversation_auto_compact: None,
            auto_compact_at: None,
            agent_version: None,
            rollback_turns: None,
            fork_at: None,
            portable_context: None,
            developer_note: None,
            mcp_servers: Vec::new(),
            mcp_auto_approve: None,
            remote_control: None,
            revert_before_turn: None,
            created_at_ms: None,
            resumes: false,
            carried_jobs: Vec::new(),
            carried_goal: None,
            handshake_timeout: HANDSHAKE_TIMEOUT,
            start_gate: None,
            launch_bypass: false,
        }
    }
}

/// Channels a driver runs on. Command-channel closure or a `kill` signal
/// both mean "shut the child down politely, then hard".
pub struct DriverIo {
    pub commands: mpsc::Receiver<AgentCommand>,
    pub events: mpsc::Sender<AgentEvent>,
    pub kill: watch::Receiver<bool>,
    pub native_ui_commands: mpsc::Receiver<NativeUiCommand>,
    pub native_ui_events: broadcast::Sender<Arc<NativeUiEvent>>,
    /// Ephemeral reads of driver-held state (a subagent's conversation).
    pub queries: mpsc::Receiver<DriverQuery>,
    /// The child's pid once it is spawned (0 before): the root of the tree
    /// a stop ends, so the host can see what a stop would end.
    pub pid: Arc<std::sync::atomic::AtomicU32>,
    /// Windows: the child's Job Object once it is spawned, for the host to
    /// ask which processes a stop would end (`ChatManager::tree_view`).
    #[cfg(windows)]
    pub tree: Arc<std::sync::OnceLock<chimaera_core::proc::TreeView>>,
}

/// Most grants a session keeps ([`SessionGrants`]); later ones are asked
/// again after a sleep.
pub const SESSION_GRANTS_MAX: usize = 128;

/// What the user allowed "for this session" in one chat. An agent keeps
/// such a grant in its process, so a chat whose idle process was stopped
/// ([`crate::ChatManager::sleep`]) would ask again for what the user
/// already allowed. The session keeps this list across its processes, each
/// driver records its grants here in a shape of its own, and gives them
/// back to a new process: Claude as flag-settings permission rules, Codex
/// and ACP by answering a repeat of a granted request.
#[derive(Clone, Debug, Default)]
pub struct SessionGrants(Arc<std::sync::Mutex<Vec<Value>>>);

impl SessionGrants {
    /// Record a grant once; past [`SESSION_GRANTS_MAX`] it is dropped.
    pub fn add(&self, grant: Value) {
        let mut grants = self.0.lock().expect("grants lock");
        if grants.len() < SESSION_GRANTS_MAX && !grants.contains(&grant) {
            grants.push(grant);
        }
    }

    pub fn all(&self) -> Vec<Value> {
        self.0.lock().expect("grants lock").clone()
    }

    pub fn any(&self, matches: impl Fn(&Value) -> bool) -> bool {
        self.0.lock().expect("grants lock").iter().any(matches)
    }
}

/// How a driver task ended — the server's degrade logic keys on this. Clone
/// so the server can fan the outcome to both its exit-handler and its
/// broadcast without re-materializing the parts by hand.
#[derive(Debug, Clone)]
pub enum DriverExit {
    /// Child exited on its own (agent finished or crashed mid-session).
    Clean(Option<i32>),
    /// The protocol handshake never completed: wrong binary version, wrong
    /// flags, slow startup, or a CLI that changed its wire format.
    HandshakeFailed { reason: String, stderr_tail: String },
    /// Handshake succeeded but the stream later became unintelligible.
    ProtocolError(String),
    /// We killed it (session close or toggle).
    Killed,
    /// We stopped it because the chat was idle ([`crate::ChatManager::sleep`]).
    /// The session stays registered, asleep, and is woken by its next
    /// command. Reported by the manager's pump, never by a driver.
    Slept,
}

pub trait AgentAdapter: Send + Sync {
    fn kind(&self) -> &'static str;
    fn spawn(&self, spec: SpawnSpec, io: DriverIo) -> anyhow::Result<JoinHandle<DriverExit>>;
}

/// A driver's protocol translator: the pure, I/O-free state machine each
/// agent implements. The harness ([`run_driver`]) owns the process, the
/// select pump, bounded stdin writes, and exit classification; the mapper
/// only turns inbound frames and client commands into outbound frames +
/// [`AgentEvent`]s. Both drivers implement this over the same [`DriverStep`].
pub trait Mapper: Send {
    /// Negotiated controls, when the adapter has a capability handshake.
    fn capabilities(&self) -> Option<crate::capabilities::ChatCapabilities> {
        None
    }
    /// The `Init` event emitted immediately after a successful handshake.
    fn init_event(&self) -> AgentEvent;
    /// Translate one inbound protocol frame.
    fn on_frame(&mut self, frame: &Value) -> DriverStep;
    /// Translate one client command.
    fn on_command(&mut self, cmd: AgentCommand) -> DriverStep;
    /// Answer an ephemeral read. The default refuses: an agent whose
    /// subagents the daemon reads from disk, or that has none.
    fn on_query(&mut self, query: DriverQuery) -> DriverStep {
        query.refuse("this agent's subagents cannot be read this way");
        DriverStep::default()
    }
    fn on_native_ui(&mut self, command: NativeUiCommand) -> DriverStep {
        DriverStep {
            native_ui: vec![command.failed("This agent does not provide native UI")],
            ..DriverStep::default()
        }
    }
    /// Emit any buffered coalesced text (the harness's timer tick + teardown).
    fn flush(&mut self) -> Option<AgentEvent>;
    /// Resolution events for asks whose reply route dies with this mapper.
    /// The pending question/permission maps are the ONLY route back to the
    /// child, so when the driver ends they must resolve into the journal —
    /// otherwise every future replay re-delivers an ask that can never be
    /// answered (the "stuck permission card" bug). The harness calls this
    /// once, right before `Exited`.
    fn drain_pending(&mut self) -> Vec<AgentEvent> {
        Vec::new()
    }
    /// Time-driven work on the harness's ~100ms tick (codex auto-resolves
    /// expired questions here; claude's question timeouts are CLI-side —
    /// askUserQuestionTimeout — so it keeps the empty default).
    fn tick(&mut self) -> DriverStep {
        DriverStep::default()
    }
}

/// A mapper's output for one input: outbound frames to write to the child,
/// then events to broadcast. Order is load-bearing — the write happens before
/// its optimistic events, so a failed write drops those events (see
/// [`deliver`]): a dropped permission answer must never read as resolved.
#[derive(Default)]
pub struct DriverStep {
    pub events: Vec<AgentEvent>,
    pub outbound: Vec<Value>,
    pub native_ui: Vec<NativeUiEvent>,
}

/// What a concrete driver hands back from its handshake: the built mapper and
/// any steps to deliver right after the `Init` event (claude seeds effort
/// settings and replays parked permission prompts; codex seeds its effective
/// thread effort).
pub struct Handshake<M> {
    pub mapper: M,
    pub initial: Vec<DriverStep>,
}

/// Everything a concrete agent driver supplies; the harness wraps the process
/// lifecycle, the select pump, and exit classification around it so the
/// spawn/supervision/teardown logic lives exactly once.
pub trait Driver: Send {
    type Mapper: Mapper;

    /// The agent kind ("claude"/"codex") — names the agent in the
    /// harness-emitted startup-failure and version-drift events. No default:
    /// the compiler enforces both drivers carry it.
    fn kind(&self) -> &'static str;

    /// The CLI version this driver's wire facts were live-verified against
    /// (`TESTED_*_VERSION`) — the drift notice's comparison pin. No default,
    /// so a new driver cannot ship unpinned.
    fn tested_version(&self) -> &'static str;

    /// The command a user runs to check the agent by hand, named in the
    /// startup-failure advice. The kind unless the CLI is invoked by another
    /// name (Cursor's `cursor-agent`).
    fn executable(&self) -> &'static str {
        self.kind()
    }

    /// Env vars appended to the spawn (claude pins the auto-updater off and
    /// enables SDK file checkpointing; codex needs none).
    fn env_extra(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    /// Windows: whether the agent's own Ctrl+Break handler stops it the way
    /// SIGTERM does on Unix, so a stop chimaera initiates sends the break
    /// before closing stdin (`ChildGuard::terminate`). Only an agent probed
    /// to exit cleanly on it says yes: one with no handler is ended at once
    /// by Windows' default (`STATUS_CONTROL_C_EXIT`), where a closed stdin
    /// alone lets it exit on its own. Unix ignores it; SIGTERM always goes.
    fn stops_on_ctrl_break(&self) -> bool {
        false
    }

    /// Prove the wire works, build the mapper, and return any post-`Init`
    /// steps. An `Err` reports a startup failure. The harness applies the
    /// handshake timeout around this, so it may block on stream reads without
    /// its own deadline.
    fn handshake<'a>(
        &'a self,
        sink: &'a mut JsonlSink,
        stream: &'a mut JsonlStream,
        spec: &'a SpawnSpec,
        progress: &'a mpsc::Sender<AgentEvent>,
    ) -> impl Future<Output = std::result::Result<Handshake<Self::Mapper>, String>> + Send + 'a;
}

/// Why a startup ran out of time, in words that say how far it got: an agent
/// that never wrote a line was still starting its own process (agy's first
/// start was measured past a minute while the machine's CPUs were
/// saturated), one that had answered was still opening the conversation.
/// Starts with "no handshake within" (the daemon's tests match it).
pub(crate) fn handshake_timeout_reason(within: Duration, frames: u64) -> String {
    let progress = if frames == 0 {
        "the agent had not answered yet, so it was still starting"
    } else {
        "the agent had answered but was still opening the conversation"
    };
    format!(
        "no handshake within {within:?}: {progress}. A busy computer can slow an agent's \
         start this much; retry the chat."
    )
}

/// Phases are adapter-owned static labels, never raw hook output or paths.
pub(crate) async fn startup_progress(events: &mpsc::Sender<AgentEvent>, detail: &'static str) {
    let _ = events
        .send(AgentEvent::StartupProgress {
            detail: detail.into(),
        })
        .await;
}

/// Bounded outbound write. A child that stops draining stdin while the mapper
/// hands us a large frame would otherwise wedge the whole select loop (the
/// kill/command arms starve). Generous for a local pipe; expiry is fatal.
const SINK_WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// Outcome of shipping one [`DriverStep`].
enum Delivery {
    Ok,
    /// A stdin write failed or timed out. Fatal: the child can no longer be
    /// driven, so the harness breaks with `ProtocolError` and the step's
    /// optimistic events are intentionally NOT emitted — a dropped permission
    /// answer must never surface to the UI as resolved.
    WriteFailed(String),
    /// The event receiver is gone: the session was torn down.
    ReceiverGone,
}

/// Ship a mapper step: outbound frames first (bounded), then events. A write
/// failure returns before any event is emitted.
async fn deliver(sink: &mut JsonlSink, io: &DriverIo, step: DriverStep) -> Delivery {
    for frame in &step.outbound {
        match tokio::time::timeout(SINK_WRITE_TIMEOUT, sink.send(frame)).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => return Delivery::WriteFailed(format!("stdin write failed: {err:#}")),
            Err(_) => return Delivery::WriteFailed("stdin write timed out".to_string()),
        }
    }
    for ev in step.events {
        if io.events.send(ev).await.is_err() {
            return Delivery::ReceiverGone;
        }
    }
    for event in step.native_ui {
        let _ = io.native_ui_events.send(Arc::new(event));
    }
    Delivery::Ok
}

/// Whether a `--version` line names exactly the pinned version. The line is
/// the CLI's own phrasing ("2.1.204 (Claude Code)", "codex-cli 0.142.5"), so
/// compare whole tokens: a substring test passes 0.157.10 against a 0.157.1
/// pin.
fn version_matches_pin(detected: &str, tested: &str) -> bool {
    detected
        .split(|c: char| c.is_whitespace() || c == '(' || c == ')')
        .any(|token| token.strip_prefix('v').unwrap_or(token) == tested)
}

/// Journal + broadcast the client-visible face of a startup failure, then the
/// terminal `Exited`. The handshake-failure exit paths previously returned
/// before any event reached the pump: the reason and stderr tail went only to
/// the daemon log and the chat pane just showed a bare "agent exited" — the
/// reported post-update failure mode. `fatal:true` renders as the chat
/// surface's error banner (and errors the rail row); a later reattach replays
/// it from the journal.
async fn report_startup_failure(
    io: &DriverIo,
    kind: &str,
    executable: &str,
    reason: &str,
    stderr_tail: &str,
    status: Option<i32>,
) {
    // The stderr ring is already bounded (ndjson), but run it through the
    // shared cap so this event obeys caps-at-construction even if that
    // budget ever grows.
    let (tail, _) = cap_output(stderr_tail);
    let tail = tail.trim();
    let mut message = format!("{kind} failed to start: {reason}");
    if !tail.is_empty() {
        message.push_str("\n\n");
        message.push_str(tail);
    }
    message.push_str(&format!(
        "\n\nCheck that `{executable}` can start and sign in, and that its startup hooks \
         and MCP servers finish loading. You can retry this chat or open a terminal \
         to inspect the agent's startup."
    ));
    let _ = io
        .events
        .send(AgentEvent::Error {
            message,
            fatal: true,
            sign_in: false,
        })
        .await;
    let _ = io.events.send(AgentEvent::Exited { status }).await;
}

/// Hold the spawn until the gate opens. `Some` is how the driver ended
/// instead: closed while waiting, or the folder never came.
async fn wait_for_gate(mut gate: StartGate, io: &mut DriverIo) -> Option<DriverExit> {
    let _ = io
        .events
        .send(AgentEvent::StartupProgress {
            detail: gate.waiting.clone(),
        })
        .await;
    let opened = tokio::select! {
        biased;
        _ = io.kill.changed() => {
            let _ = io.events.send(AgentEvent::Exited { status: None }).await;
            return Some(DriverExit::Killed);
        }
        // Cloned inside the future: the watch guard must not live across
        // the select's await (it isn't Send).
        ready = async { gate.ready.wait_for(Option::is_some).await.map(|r| r.clone()) } => {
            match ready {
                Ok(ready) => ready.unwrap_or(Ok(())),
                Err(_) => Err("The chat's folder was never set up.".to_string()),
            }
        }
    };
    let reason = opened.err()?;
    let _ = io
        .events
        .send(AgentEvent::Error {
            message: reason.clone(),
            fatal: true,
            sign_in: false,
        })
        .await;
    let _ = io.events.send(AgentEvent::Exited { status: None }).await;
    Some(DriverExit::HandshakeFailed {
        reason,
        stderr_tail: String::new(),
    })
}

/// An agent that handshakes and then exits almost immediately never served a
/// conversation — that exit is a startup failure (the plausible post-update
/// crash mode), not an end-of-life, and its stderr is the only diagnostic.
/// Time-based because neither protocol has a "goodbye" frame: generous enough
/// for slow first traffic, far shorter than any real session.
pub const FAILURE_AT_BIRTH_WINDOW: Duration = Duration::from_secs(10);

/// The shared driver harness: spawn the child, run the driver's handshake
/// under the watchdog, then pump frames/commands/kills through the mapper
/// until the child, the client, or a kill signal ends the session. Every exit
/// path closes stdin and reaps the child with a bounded wait.
pub async fn run_driver<D: Driver>(driver: D, spec: SpawnSpec, mut io: DriverIo) -> DriverExit {
    if let Some(gate) = spec.start_gate.clone() {
        if let Some(exit) = wait_for_gate(gate, &mut io).await {
            return exit;
        }
    }
    let mut env = spec.env.clone();
    env.extend(driver.env_extra());
    let child = match JsonlChild::spawn(
        &spec.argv[0],
        &spec.argv[1..],
        &spec.cwd,
        &env,
        &spec.env_remove,
    ) {
        Ok(child) => {
            io.pid.store(
                child.pid().unwrap_or(0),
                std::sync::atomic::Ordering::Relaxed,
            );
            #[cfg(windows)]
            if let Some(view) = child.tree_view() {
                let _ = io.tree.set(view);
            }
            child
        }
        Err(err) => {
            let reason = format!("spawn failed: {err:#}");
            report_startup_failure(&io, driver.kind(), driver.executable(), &reason, "", None)
                .await;
            return DriverExit::HandshakeFailed {
                reason,
                stderr_tail: String::new(),
            };
        }
    };
    let (mut sink, mut stream, mut guard) = child.split();
    guard.stop_with_ctrl_break(driver.stops_on_ctrl_break());

    startup_progress(&io.events, "Waiting for agent initialization…").await;

    // Closing a still-starting chat must not wait for the watchdog. Prefer a
    // deliberate kill when initialization and cancellation race.
    let handshake = tokio::select! {
        biased;
        _ = io.kill.changed() => {
            guard.terminate().await;
            drop(sink);
            let status = guard.shutdown(KILL_GRACE).await;
            let _ = io.events.send(AgentEvent::Exited { status }).await;
            return DriverExit::Killed;
        }
        result = tokio::time::timeout(
            spec.handshake_timeout,
            driver.handshake(&mut sink, &mut stream, &spec, &io.events),
        ) => result,
    };
    let Handshake {
        mut mapper,
        initial,
    } = match handshake {
        Ok(Ok(hs)) => hs,
        Ok(Err(reason)) => {
            let (status, tail) = guard.shutdown_with_stderr(Duration::ZERO).await;
            report_startup_failure(
                &io,
                driver.kind(),
                driver.executable(),
                &reason,
                &tail,
                status,
            )
            .await;
            return DriverExit::HandshakeFailed {
                reason,
                stderr_tail: tail,
            };
        }
        Err(_) => {
            let reason = handshake_timeout_reason(spec.handshake_timeout, stream.frames_read());
            let (status, tail) = guard.shutdown_with_stderr(Duration::ZERO).await;
            report_startup_failure(
                &io,
                driver.kind(),
                driver.executable(),
                &reason,
                &tail,
                status,
            )
            .await;
            return DriverExit::HandshakeFailed {
                reason,
                stderr_tail: tail,
            };
        }
    };

    if io.events.send(mapper.init_event()).await.is_err() {
        guard.shutdown(Duration::ZERO).await;
        return DriverExit::Killed;
    }
    let capabilities = mapper
        .capabilities()
        .unwrap_or_else(|| crate::capabilities::ChatCapabilities::legacy(driver.kind()));
    if io
        .events
        .send(AgentEvent::Capabilities { capabilities })
        .await
        .is_err()
    {
        guard.shutdown(Duration::ZERO).await;
        return DriverExit::Killed;
    }
    // Version drift is warn-not-block: the wire is only VERIFIED against the
    // pinned TESTED_*_VERSION, but most updates stay compatible — refusing to
    // spawn would break every routine update. A daemon log line (never a chat
    // notice — unparsed frames already degrade visibly on their own) is the
    // ready-made diagnosis when a drifted binary later misbehaves.
    if let Some(detected) = spec.agent_version.as_deref() {
        if !version_matches_pin(detected, driver.tested_version()) {
            tracing::warn!(
                agent = driver.kind(),
                detected,
                tested = driver.tested_version(),
                "agent CLI version drifts from the pin chat mode was verified against"
            );
        }
    }
    // Post-handshake seeding/replay. A write failing THIS early means the
    // child died right after answering the handshake (the post-update crash
    // mode) — surface it as the startup failure it is, not a silent teardown;
    // a gone receiver means the session itself was torn down.
    for step in initial {
        match deliver(&mut sink, &io, step).await {
            Delivery::Ok => {}
            Delivery::WriteFailed(err) => {
                let reason = format!("agent exited during startup ({err})");
                let (status, tail) = guard.shutdown_with_stderr(Duration::ZERO).await;
                report_startup_failure(
                    &io,
                    driver.kind(),
                    driver.executable(),
                    &reason,
                    &tail,
                    status,
                )
                .await;
                return DriverExit::HandshakeFailed {
                    reason,
                    stderr_tail: tail,
                };
            }
            Delivery::ReceiverGone => {
                guard.shutdown(Duration::ZERO).await;
                return DriverExit::Killed;
            }
        }
    }

    // Failure-at-birth clock: starts once the handshake has proven the wire,
    // so the epilogue can tell end-of-life from a binary that handshakes and
    // then crashes (see FAILURE_AT_BIRTH_WINDOW).
    let born = tokio::time::Instant::now();

    let mut tick = tokio::time::interval(Duration::from_millis(COALESCE_INTERVAL_MS));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let exit = loop {
        tokio::select! {
            frame = stream.next() => match frame {
                Ok(Some(frame)) => {
                    let out = mapper.on_frame(&frame);
                    match deliver(&mut sink, &io, out).await {
                        Delivery::Ok => {}
                        Delivery::WriteFailed(reason) => break DriverExit::ProtocolError(reason),
                        Delivery::ReceiverGone => break DriverExit::Killed,
                    }
                }
                // Stdout EOF: the child closed its output. The uniform epilogue
                // closes stdin and reaps with a bounded wait, so a child that
                // only closed stdout but lingers can't leak the driver.
                Ok(None) => break DriverExit::Clean(None),
                Err(err) => break DriverExit::ProtocolError(format!("{err:#}")),
            },
            cmd = io.commands.recv() => match cmd {
                Some(cmd) => {
                    let out = mapper.on_command(cmd);
                    match deliver(&mut sink, &io, out).await {
                        Delivery::Ok => {}
                        Delivery::WriteFailed(reason) => break DriverExit::ProtocolError(reason),
                        Delivery::ReceiverGone => break DriverExit::Killed,
                    }
                }
                None => break DriverExit::Killed,
            },
            _ = io.kill.changed() => break DriverExit::Killed,
            Some(command) = io.native_ui_commands.recv() => {
                match deliver(&mut sink, &io, mapper.on_native_ui(command)).await {
                    Delivery::Ok => {}
                    Delivery::WriteFailed(reason) => break DriverExit::ProtocolError(reason),
                    Delivery::ReceiverGone => break DriverExit::Killed,
                }
            },
            Some(query) = io.queries.recv() => {
                match deliver(&mut sink, &io, mapper.on_query(query)).await {
                    Delivery::Ok => {}
                    Delivery::WriteFailed(reason) => break DriverExit::ProtocolError(reason),
                    Delivery::ReceiverGone => break DriverExit::Killed,
                }
            },
            _ = tick.tick() => {
                if let Some(ev) = mapper.flush() {
                    if io.events.send(ev).await.is_err() {
                        break DriverExit::Killed;
                    }
                }
                match deliver(&mut sink, &io, mapper.tick()).await {
                    Delivery::Ok => {}
                    Delivery::WriteFailed(reason) => break DriverExit::ProtocolError(reason),
                    Delivery::ReceiverGone => break DriverExit::Killed,
                }
            }
        }
    };

    // Age measured at loop exit (before the reap's grace wait), so the
    // failure-at-birth window is about the child's behavior, not ours.
    let age_at_exit = born.elapsed();
    if let Some(ev) = mapper.flush() {
        let _ = io.events.send(ev).await;
    }
    // A dying driver takes its reply routes with it: journal a definitive
    // resolution for every pending ask so no attached client — nor any future
    // replay of this journal — is left holding a card that cannot be answered.
    // A respawn's handshake re-delivers still-parked prompts as fresh
    // requests (claude pending_permission_requests), so nothing answerable is
    // lost by resolving here.
    for ev in mapper.drain_pending() {
        if io.events.send(ev).await.is_err() {
            break;
        }
    }
    // A stop WE initiated (kill, dead receiver, protocol error) SIGTERMs the
    // child first: claude's handler ends its detached background work, where
    // a bare stdin close leaves it running (see `ChildGuard::terminate`). A
    // child that closed its own output is already on its way out and keeps
    // its own exit status for the at-birth classification below.
    let stopping = tokio::time::Instant::now();
    if !matches!(exit, DriverExit::Clean(_)) {
        guard.terminate().await;
    }
    // Close stdin (the polite shutdown both protocols honor) so a child blocked
    // on read wakes, then reap with a bounded wait. A normally-exiting child
    // returns its real status at once; a lingerer is SIGKILLed after the grace.
    drop(sink);
    let (status, stderr_tail) = guard.shutdown_with_stderr(KILL_GRACE).await;
    tracing::debug!(
        agent = driver.kind(),
        ms = stopping.elapsed().as_millis() as u64,
        ?status,
        "agent process reaped"
    );
    // Exit-at-birth reclassification: a bare "Clean" here would conflate
    // end-of-life with failure-at-birth and discard the stderr diagnostic
    // that HandshakeFailed preserves. A genuine 0 exit is respected.
    if matches!(exit, DriverExit::Clean(_))
        && age_at_exit < FAILURE_AT_BIRTH_WINDOW
        && status != Some(0)
    {
        let reason = format!(
            "exited {}s after startup (status {})",
            age_at_exit.as_secs(),
            status.map_or_else(|| "unknown".to_string(), |s| s.to_string()),
        );
        report_startup_failure(
            &io,
            driver.kind(),
            driver.executable(),
            &reason,
            &stderr_tail,
            status,
        )
        .await;
        return DriverExit::HandshakeFailed {
            reason,
            stderr_tail,
        };
    }
    let _ = io.events.send(AgentEvent::Exited { status }).await;
    match exit {
        DriverExit::Clean(_) => DriverExit::Clean(status),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::{handshake_timeout_reason, version_matches_pin};
    use std::time::Duration;

    #[test]
    fn a_startup_timeout_says_how_far_the_agent_got() {
        let silent = handshake_timeout_reason(Duration::from_secs(180), 0);
        assert!(silent.starts_with("no handshake within 180s: "), "{silent}");
        assert!(silent.contains("still starting"), "{silent}");
        let answered = handshake_timeout_reason(Duration::from_secs(60), 2);
        assert!(
            answered.contains("still opening the conversation"),
            "{answered}"
        );
    }

    #[test]
    fn version_pin_matches_whole_tokens_only() {
        assert!(version_matches_pin("2.1.283 (Claude Code)", "2.1.283"));
        assert!(version_matches_pin("codex-cli 0.157.1", "0.157.1"));
        assert!(version_matches_pin("codex-cli v0.157.1", "0.157.1"));
        assert!(!version_matches_pin("codex-cli 0.157.10", "0.157.1"));
        assert!(!version_matches_pin("codex-cli 0.157.1-alpha.2", "0.157.1"));
        assert!(!version_matches_pin("12.1.283 (Claude Code)", "2.1.283"));
        assert!(!version_matches_pin("", "2.1.283"));
    }
}
