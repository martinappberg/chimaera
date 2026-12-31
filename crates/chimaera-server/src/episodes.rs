//! Episodes: an agent's pieces of work, folded into the Timeline.
//!
//! One episode per TURN — the store stays append-only; readers group a
//! session's consecutive turns. Three fidelity tiers, worn honestly:
//! - **protocol** (chat sessions): the journal's own events, folded by
//!   [`ChatEpisodes`] on the chat signal task — prompt, final prose, files
//!   actually written, turn end.
//! - **hooks** (claude TUI): UserPromptSubmit → PostToolUse → Stop, folded by
//!   [`TuiEpisodes`] in `agents::ingest` (PTY sessions only — claude chat
//!   sessions fire the same `--settings` hooks, and counting them twice would
//!   double every chat turn).
//!
//! Hook-less TUIs (codex/gemini terminals) produce no episodes: the daemon
//! never sees their turns.
//!
//! Anatomy (plan §4): the headline is the user's own prompt; the result is
//! the first meaningful sentence of the agent's final message; the evidence
//! is files · duration · tools · end state. Nothing here calls a model.
//!
//! What a turn recorded in Knowledge is asked of the provider plugin (30 s
//! budget; a tree on NFS). That never runs on the task that saw the turn —
//! the chat signal task relays every chat's events, a hook handler has
//! claude waiting on its answer — but on [`EpisodeQueue`]: one FIFO per
//! workspace, so a turn's baseline is taken before its end is diffed and
//! entries land in the order their turns ended.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chimaera_agent::model::{AgentEvent, ToolContent, ToolKind, ToolStatus, UserMessageState};

use crate::timeline::{self, Entry, Evidence, Kind};
use crate::AppState;

/// Bytes of final prose kept per turn — the headline needs the start.
const TEXT_KEEP: usize = 8 * 1024;
/// Queued-but-unsent prompts remembered per session (a backstop).
const QUEUED_MAX: usize = 16;
/// Distinct calls remembered per turn for the tool count.
const COUNTED_MAX: usize = 512;

/// A finished turn, before workspace/session context is attached.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Draft {
    pub(crate) prompt: Option<String>,
    pub(crate) text: String,
    pub(crate) files: Vec<String>,
    /// Output candidates in the order the turn produced them, as written:
    /// (path, from an edit tool). See [`OutputCandidates`].
    pub(crate) outputs: Vec<(String, bool)>,
    pub(crate) tools: usize,
    pub(crate) start_ts: u64,
    pub(crate) end_ts: u64,
    /// finished | interrupted | errored | exited | unknown
    pub(crate) end: &'static str,
    pub(crate) duration_ms: Option<u64>,
}

#[derive(Default)]
struct TurnAcc {
    open: bool,
    prompts: Vec<String>,
    start_ts: u64,
    text: String,
    /// A tool ran since prose started: the next prose begins the final
    /// segment (narration before tool calls is not the answer).
    text_stale: bool,
    files: Vec<String>,
    outputs: OutputCandidates,
    announced: HashMap<String, Vec<String>>,
    tools: usize,
    /// Calls already counted: a driver re-emits a call to retitle it
    /// (codex's file changes, an ACP update naming its MCP tool), which is
    /// still one tool. Past `COUNTED_MAX` every call counts.
    counted: HashSet<String>,
}

#[derive(Default)]
struct SessionAcc {
    turn: TurnAcc,
    /// Prompts for the NEXT turn (codex announces TurnStarted after the
    /// message; a waiting message that opens a turn resolves `sent` between
    /// turns).
    next_prompts: Vec<String>,
    /// id → text of queued messages, promoted when `UserMessageUpdate{Sent}`.
    queued: HashMap<String, String>,
}

/// Folds chat protocol events into per-turn drafts. Owned by the chat signal
/// task (single consumer, no lock). The signal channel sheds events under
/// backpressure, so the fold is defensive: a TurnStarted over an open turn
/// closes the old one as `unknown` rather than merging two turns.
#[derive(Default)]
pub(crate) struct ChatEpisodes {
    sessions: HashMap<String, SessionAcc>,
}

impl ChatEpisodes {
    /// Fold one event; returns a draft when a turn closed.
    pub(crate) fn observe(&mut self, sid: &str, ts: u64, ev: &AgentEvent) -> Option<Draft> {
        let acc = self.sessions.entry(sid.to_string()).or_default();
        match ev {
            AgentEvent::UserMessage {
                text,
                id,
                queued,
                origin,
                ..
            } => {
                // A context-linked thread's first message: its headline is
                // the user's words, or that it began from context.
                let text = match origin.as_deref() {
                    Some(chimaera_agent::model::ORIGIN_THREAD) => {
                        match crate::thread_context::body(text) {
                            "" => "Started with context from its parent conversation".to_string(),
                            body => body.to_string(),
                        }
                    }
                    _ => text.clone(),
                };
                let text = &text;
                if *queued {
                    if let Some(id) = id {
                        if acc.queued.len() >= QUEUED_MAX {
                            acc.queued.clear();
                        }
                        acc.queued.insert(id.clone(), text.clone());
                    }
                } else if acc.turn.open {
                    // Anything said INSIDE a running turn is feedback (a
                    // permission-deny reason, a codex steer) — part of this
                    // ask, never a new headline.
                } else {
                    acc.next_prompts.push(text.clone());
                }
                None
            }
            AgentEvent::UserMessageUpdate { id, state } => {
                if let Some(text) = acc.queued.remove(id) {
                    // Read at a step INSIDE a running turn: part of this ask,
                    // like any mid-turn message — never the next headline.
                    if matches!(state, UserMessageState::Sent) && !acc.turn.open {
                        acc.next_prompts.push(text);
                    }
                }
                None
            }
            AgentEvent::TurnStarted { .. } => {
                let closed = acc
                    .turn
                    .open
                    .then(|| close_chat(&mut acc.turn, ts, "unknown", None));
                acc.turn = TurnAcc {
                    open: true,
                    prompts: std::mem::take(&mut acc.next_prompts),
                    start_ts: ts,
                    ..TurnAcc::default()
                };
                closed.flatten()
            }
            AgentEvent::MessageChunk { .. } | AgentEvent::ToolCall { .. } if !acc.turn.open => {
                // The signal channel sheds under backpressure: a lost
                // TurnStarted must not lose the turn. Open it implicitly and
                // fold this event into it.
                acc.turn = TurnAcc {
                    open: true,
                    prompts: std::mem::take(&mut acc.next_prompts),
                    start_ts: ts,
                    ..TurnAcc::default()
                };
                self.observe(sid, ts, ev)
            }
            AgentEvent::MessageChunk { text, .. } => {
                if acc.turn.text_stale {
                    acc.turn.text.clear();
                    acc.turn.text_stale = false;
                }
                if acc.turn.text.len() < TEXT_KEEP {
                    acc.turn.text.push_str(text);
                }
                None
            }
            AgentEvent::MessagesSuperseded
            | AgentEvent::ModelSwitched {
                retract_current_turn: true,
                ..
            } => {
                acc.turn.text.clear();
                None
            }
            AgentEvent::ToolCall {
                id,
                kind,
                locations,
                status,
                command,
                ..
            } => {
                if acc.turn.counted.len() >= COUNTED_MAX || acc.turn.counted.insert(id.clone()) {
                    acc.turn.tools += 1;
                }
                acc.turn.text_stale = true;
                if let Some(command) = command {
                    acc.turn.outputs.mentions(command);
                }
                if *kind == ToolKind::Edit {
                    match status {
                        ToolStatus::Completed => {
                            add_files(&mut acc.turn.files, locations);
                            acc.turn.outputs.edits(locations);
                        }
                        ToolStatus::Pending | ToolStatus::InProgress => {
                            acc.turn.announced.insert(id.clone(), locations.clone());
                        }
                        ToolStatus::Failed => {}
                    }
                }
                None
            }
            AgentEvent::ToolCallUpdate {
                id,
                status,
                content,
            } if acc.turn.open => {
                if let Some(ToolContent::Output { text, .. }) = content {
                    acc.turn.outputs.mentions(text);
                }
                match status {
                    ToolStatus::Completed => {
                        if let Some(paths) = acc.turn.announced.remove(id) {
                            add_files(&mut acc.turn.files, &paths);
                            acc.turn.outputs.edits(&paths);
                        }
                    }
                    ToolStatus::Failed => {
                        acc.turn.announced.remove(id);
                    }
                    _ => {}
                }
                None
            }
            // The turn answered and only waits for its next scheduled run,
            // hours away: this is when its work ended. Working after all, it
            // goes on as an entry of its own.
            AgentEvent::TurnWaiting { waiting: true, .. } if acc.turn.open => {
                close_chat(&mut acc.turn, ts, "finished", None)
            }
            AgentEvent::TurnWaiting { waiting: false, .. } if !acc.turn.open => {
                acc.turn = TurnAcc {
                    open: true,
                    start_ts: ts,
                    ..TurnAcc::default()
                };
                None
            }
            AgentEvent::TurnCompleted { usage, .. } if acc.turn.open => close_chat(
                &mut acc.turn,
                ts,
                "finished",
                (usage.duration_ms > 0).then_some(usage.duration_ms),
            ),
            AgentEvent::TurnAborted { interrupted, .. } if acc.turn.open => {
                let end = if *interrupted {
                    "interrupted"
                } else {
                    "errored"
                };
                close_chat(&mut acc.turn, ts, end, None)
            }
            _ => None,
        }
    }

    /// Drop a session's state without emitting (a deliberate view switch
    /// kills the process mid-turn; that is not history).
    pub(crate) fn forget(&mut self, sid: &str) {
        self.sessions.remove(sid);
    }

    /// The session ended: close an open turn as `exited` and forget it.
    pub(crate) fn flush(&mut self, sid: &str, ts: u64) -> Option<Draft> {
        let mut acc = self.sessions.remove(sid)?;
        if acc.turn.open {
            close_chat(&mut acc.turn, ts, "exited", None)
        } else {
            None
        }
    }
}

fn add_files(files: &mut Vec<String>, paths: &[String]) {
    for p in paths {
        if !files.contains(p) {
            files.push(p.clone());
        }
    }
}

/// Close a chat turn: its final prose's mentions are output candidates
/// too (a hooks turn gets its edit tools' files only).
fn close_chat(
    turn: &mut TurnAcc,
    ts: u64,
    end: &'static str,
    duration: Option<u64>,
) -> Option<Draft> {
    let text = std::mem::take(&mut turn.text);
    turn.outputs.mentions(&text);
    turn.text = text;
    close(turn, ts, end, duration)
}

/// Close the turn. A turn with no prompt, no prose, and no tools (a
/// no-op wake, a /compact) is not history.
fn close(turn: &mut TurnAcc, ts: u64, end: &'static str, duration: Option<u64>) -> Option<Draft> {
    let taken = std::mem::take(turn);
    let prompt = (!taken.prompts.is_empty()).then(|| taken.prompts.join("\n"));
    if prompt.is_none() && taken.text.trim().is_empty() && taken.tools == 0 {
        return None;
    }
    Some(Draft {
        prompt,
        text: taken.text,
        files: taken.files,
        outputs: taken.outputs.0,
        tools: taken.tools,
        start_ts: taken.start_ts,
        end_ts: ts,
        end,
        duration_ms: duration,
    })
}

/// Hook-driven turns for claude TUIs (PTY sessions only).
#[derive(Default)]
pub(crate) struct TuiEpisodes {
    open: HashMap<String, TurnAcc>,
}

impl TuiEpisodes {
    pub(crate) fn prompt(&mut self, sid: &str, ts: u64, prompt: &str) -> Option<Draft> {
        // A new prompt while one is open: the Stop was missed.
        let closed = self
            .open
            .remove(sid)
            .and_then(|mut t| close(&mut t, ts, "unknown", None));
        self.open.insert(
            sid.to_string(),
            TurnAcc {
                open: true,
                prompts: vec![prompt.to_string()],
                start_ts: ts,
                ..TurnAcc::default()
            },
        );
        closed
    }

    pub(crate) fn tool(&mut self, sid: &str, file: Option<&str>) {
        if let Some(turn) = self.open.get_mut(sid) {
            turn.tools += 1;
            if let Some(file) = file {
                add_files(&mut turn.files, &[file.to_string()]);
                turn.outputs.edits(&[file.to_string()]);
            }
        }
    }

    pub(crate) fn stop(
        &mut self,
        sid: &str,
        ts: u64,
        end: &'static str,
        final_text: Option<&str>,
    ) -> Option<Draft> {
        let mut turn = self.open.remove(sid)?;
        if let Some(text) = final_text {
            turn.text = text.chars().take(TEXT_KEEP).collect();
        }
        close(&mut turn, ts, end, None)
    }

    pub(crate) fn forget(&mut self, sid: &str) {
        self.open.remove(sid);
    }
}

/// Jobs waiting per workspace before new ones are dropped (and logged): a
/// provider stuck for that many turn ends is broken, and the Timeline
/// appends themselves never block.
const QUEUE_MAX: usize = 256;
/// With this many jobs waiting behind one, the queue catches up: turn ends
/// are appended unattributed without asking the provider, and its baseline
/// is dropped so nothing recorded meanwhile is credited to a later turn.
const BACKLOG_SKIP: usize = 16;

enum Job {
    /// A turn started: take the Knowledge baseline if none exists yet.
    Prime,
    /// A turn ended: what it recorded and the files it produced, then the
    /// entry.
    Episode {
        sid: String,
        entry: Entry,
        outputs: Option<OutputJob>,
    },
    /// An entry that only needs its place in line (a crash after the
    /// session's last turn).
    Append(Entry),
    /// Tests: a job whose code panics.
    #[cfg(test)]
    Panic,
}

/// The per-workspace FIFOs; a workspace's worker task runs while its queue
/// is in the map (it removes it, under the same lock, when it runs dry).
#[derive(Default)]
pub(crate) struct EpisodeQueue {
    queues: Mutex<HashMap<String, VecDeque<Job>>>,
}

impl EpisodeQueue {
    fn push(&self, state: &Arc<AppState>, ws: &str, job: Job) {
        let mut queues = crate::lock(&self.queues);
        if let Some(queue) = queues.get_mut(ws) {
            if queue.len() >= QUEUE_MAX {
                if !matches!(job, Job::Prime) {
                    tracing::warn!(
                        workspace = ws,
                        "episode queue full; a Timeline entry was dropped"
                    );
                }
                return;
            }
            queue.push_back(job);
            return;
        }
        queues.insert(ws.to_string(), VecDeque::from([job]));
        drop(queues);
        tokio::spawn(drain(state.clone(), ws.to_string()));
    }

    /// Tests: until `ws`'s queue has run dry (a wedged one fails the test).
    #[cfg(test)]
    pub(crate) async fn settled(&self, ws: &str) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while crate::lock(&self.queues).contains_key(ws) {
            assert!(
                std::time::Instant::now() < deadline,
                "the episode queue of {ws} never ran dry"
            );
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }

    /// Tests: whether `ws` has jobs queued or running.
    #[cfg(test)]
    pub(crate) fn busy(&self, ws: &str) -> bool {
        crate::lock(&self.queues).contains_key(ws)
    }

    /// Tests: queue a job that panics.
    #[cfg(test)]
    pub(crate) fn push_panic(&self, state: &Arc<AppState>, ws: &str) {
        self.push(state, ws, Job::Panic);
    }
}

/// A workspace's worker, while it runs. If a job panics, the jobs behind it
/// get a new worker — otherwise the queue would stay in the map with nobody
/// draining it, and every later turn end there would wait on it forever.
struct Worker {
    state: Arc<AppState>,
    ws: String,
}

impl Drop for Worker {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        tracing::error!(workspace = %self.ws, "an episode job panicked; the queue carries on");
        let mut queues = crate::lock(&self.state.episode_queue.queues);
        if queues.get(&self.ws).is_some_and(|q| !q.is_empty()) {
            drop(queues);
            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                rt.spawn(drain(self.state.clone(), self.ws.clone()));
                return;
            }
            queues = crate::lock(&self.state.episode_queue.queues);
        }
        queues.remove(&self.ws);
    }
}

/// One workspace's worker: its jobs in order, until none are left.
async fn drain(state: Arc<AppState>, ws: String) {
    let _worker = Worker {
        state: state.clone(),
        ws: ws.clone(),
    };
    loop {
        // The job, how many wait behind it, and whether its session has
        // another turn end queued (then the files may hold that turn's too).
        let (job, behind, later_turn) = {
            let mut queues = crate::lock(&state.episode_queue.queues);
            let Some(queue) = queues.get_mut(&ws) else {
                return;
            };
            let Some(job) = queue.pop_front() else {
                queues.remove(&ws);
                return;
            };
            let later_turn = match &job {
                Job::Episode { sid, .. } => queue
                    .iter()
                    .any(|j| matches!(j, Job::Episode { sid: s, .. } if s == sid)),
                _ => false,
            };
            (job, queue.len(), later_turn)
        };
        let catching_up = behind >= BACKLOG_SKIP;
        match job {
            Job::Prime if catching_up => {}
            Job::Prime => crate::knowledge::prime_workspace(&state, &ws).await,
            Job::Episode {
                sid,
                mut entry,
                outputs,
            } => {
                if let Some(evidence) = entry.evidence.as_mut() {
                    // Catching up, nothing is stat'ed: only the edit tools'
                    // files (an embed only when an edit tool wrote it), which
                    // the tools themselves confirmed (`lexical_outputs`).
                    let window = (!catching_up)
                        .then_some(entry.start_ts)
                        .flatten()
                        .map(|start| (start, entry.ts));
                    if let Some(job) = outputs {
                        let confirmed = confirm(&ws, job, window).await;
                        evidence.outputs = confirmed.outputs;
                        evidence.shown = confirmed.shown;
                    }
                }
                if catching_up {
                    crate::knowledge::forget_baseline(&state, &ws);
                } else if let Some(evidence) = entry.evidence.as_mut() {
                    let name = entry.name.clone().unwrap_or_else(|| sid.clone());
                    let may_credit = !later_turn && !mid_turn(&state, &sid);
                    evidence.recorded = crate::knowledge::recorded_since_last_check(
                        &state,
                        &ws,
                        &sid,
                        &name,
                        entry.start_ts,
                        may_credit,
                    )
                    .await;
                }
                state.timeline.append(&ws, entry).await;
                state.changes.notify_waiters();
            }
            Job::Append(entry) => {
                state.timeline.append(&ws, entry).await;
                state.changes.notify_waiters();
            }
            #[cfg(test)]
            Job::Panic => panic!("an episode job panicked (test)"),
        }
    }
}

/// Whether `sid` is in a turn right now — a later one than the job's.
fn mid_turn(state: &AppState, sid: &str) -> bool {
    use crate::agent_state::AgentState;
    crate::lock(&state.agents).get(sid).is_some_and(|r| {
        matches!(
            r.state,
            AgentState::Running | AgentState::NeedsPermission | AgentState::RateLimited
        )
    })
}

/// A turn started in `sid`: the Knowledge baseline is taken (if none
/// exists yet) in line on its workspace's queue.
pub(crate) fn turn_started(state: &Arc<AppState>, sid: &str) {
    let Some(ws) = crate::plugins::workspace_of_session(state, sid) else {
        return;
    };
    // Most turns start with a baseline already taken, and most workspaces
    // have no plugin switched on to provide one: nothing to queue.
    let any_on = crate::lock(&state.workspaces)
        .get(&ws)
        .is_some_and(|w| !w.plugins_on.is_empty());
    if any_on && !crate::knowledge::has_baseline(state, &ws) {
        state.episode_queue.push(state, &ws, Job::Prime);
    }
}

/// Attach session + workspace context to a draft and queue it; what the
/// turn recorded in Knowledge is attributed on the queue, then it's
/// appended. Everything read from the session happens now — by the time the
/// job runs, a dead session's workspace mapping and name may be gone. The
/// Mastermind's own turns are not project history (the observer, not the
/// observed).
pub(crate) fn record(state: &Arc<AppState>, sid: &str, draft: Draft, tier: &'static str) {
    if crate::mcp::mastermind_of(state, sid) {
        return;
    }
    let Some(ws) = crate::plugins::workspace_of_session(state, sid) else {
        return;
    };
    let root = crate::lock(&state.workspaces).get(&ws).map(|w| w.root);
    let (agent, ui) = session_kind(state, sid);
    let name = crate::session_view::display_name_now(state, sid);
    // Relative mentions resolve against the session's own folder.
    let cwd = state
        .chat
        .get(sid)
        .map(|c| c.cwd)
        .or_else(|| state.sessions.get(sid).map(|i| i.cwd))
        .or_else(|| root.clone());
    let outputs = match (root.clone(), cwd) {
        (Some(root), Some(cwd)) if !draft.outputs.is_empty() => Some(OutputJob {
            candidates: draft.outputs.clone(),
            // Only a chat turn's final answer is prose the agent wrote for
            // the reader; a hooks turn has none to read.
            embeds: if tier == "protocol" {
                prose_embeds(&draft.text)
            } else {
                Vec::new()
            },
            root,
            cwd,
        }),
        _ => None,
    };

    let mut entry = Entry::new(Kind::Episode);
    entry.sid = Some(sid.to_string());
    entry.name = name;
    entry.agent = agent;
    entry.ui = Some(ui.to_string());
    entry.tier = Some(tier.to_string());
    if let Some(prompt) = &draft.prompt {
        let (title, via) = timeline::prompt_title(prompt);
        entry.title = (!title.is_empty()).then_some(title);
        entry.via = via;
    }
    entry.result = timeline::headline(&draft.text);
    entry.end = Some(draft.end.to_string());
    // A chat thread's finished turn goes to the agent it is a thread of.
    if tier == "protocol" && draft.end == "finished" {
        crate::comms::report_turn(
            state,
            sid,
            entry.title.as_deref(),
            &draft.text,
            draft.start_ts,
        );
    }
    entry.start_ts = (draft.start_ts > 0).then_some(draft.start_ts);
    entry.ts = draft.end_ts;
    entry.ms = draft
        .duration_ms
        .or_else(|| (draft.start_ts > 0).then(|| draft.end_ts.saturating_sub(draft.start_ts)));
    let files_n = draft.files.len();
    let files: Vec<String> = draft
        .files
        .iter()
        .take(timeline::FILES_MAX)
        .map(|f| relative_to(root.as_deref(), f))
        .collect();
    entry.evidence = Some(Evidence {
        files,
        files_n,
        tools: draft.tools,
        recorded: None,
        outputs: Vec::new(),
        shown: Vec::new(),
    });
    let job = Job::Episode {
        sid: sid.to_string(),
        entry,
        outputs,
    };
    state.episode_queue.push(state, &ws, job);
}

/// A chat session that died on its own with an error is history ("claude-2
/// crashed"); a clean exit, a deliberate kill, or a handshake failure (which
/// degrades to a terminal and says so there) is not.
pub(crate) fn record_exit(
    state: &Arc<AppState>,
    sid: &str,
    exit: &chimaera_agent::driver::DriverExit,
) {
    use chimaera_agent::driver::DriverExit;
    let detail = match exit {
        DriverExit::Clean(Some(code)) if *code != 0 => format!("exited with code {code}"),
        DriverExit::ProtocolError(err) => {
            format!("stopped responding: {}", timeline::cap(err, 200))
        }
        _ => return,
    };
    if crate::mcp::mastermind_of(state, sid) {
        return;
    }
    let Some(ws) = crate::plugins::workspace_of_session(state, sid) else {
        return;
    };
    let (agent, ui) = session_kind(state, sid);
    let mut entry = Entry::new(Kind::Session);
    entry.sid = Some(sid.to_string());
    entry.name = crate::session_view::display_name_now(state, sid);
    entry.agent = agent;
    entry.ui = Some(ui.to_string());
    entry.end = Some("errored".to_string());
    entry.title = Some(detail);
    // Behind the session's last turn, which may still be on the queue.
    state.episode_queue.push(state, &ws, Job::Append(entry));
}

/// Commands worth remembering: a failure that ran ≥10 s, or anything that
/// ran ≥2 min. A Ctrl-C (exit 130) is the user's own stop, not news.
const COMMAND_FAIL_MIN_MS: u64 = 10_000;
const COMMAND_LONG_MIN_MS: u64 = 120_000;
/// Command-line head persisted to the Timeline (after redaction).
const COMMAND_HEAD: usize = 120;

/// Programs whose "duration" is a person sitting in them, not work.
const INTERACTIVE: [&str; 22] = [
    "ssh", "mosh", "vim", "vi", "nvim", "nano", "emacs", "less", "more", "man", "top", "htop",
    "btop", "tmux", "screen", "watch", "claude", "codex", "gemini", "jupyter", "tail", "sudo",
];
/// Interpreters/shells: interactive only when started bare (a REPL).
const REPLS: [&str; 10] = [
    "python", "python3", "ipython", "R", "julia", "node", "bash", "zsh", "fish", "sh",
];

pub(crate) fn command_is_notable(meta: &chimaera_pty::CommandMeta) -> bool {
    let ms = meta.ended_at_ms.saturating_sub(meta.started_at_ms);
    let Some(text) = meta.command.as_deref() else {
        return false;
    };
    if is_interactive(text) {
        return false;
    }
    match meta.exit_code {
        Some(130) => false,
        Some(0) | None => ms >= COMMAND_LONG_MIN_MS,
        Some(_) => ms >= COMMAND_FAIL_MIN_MS,
    }
}

// Windows shells and launchers: interactive when started bare or with
// flags alone (`pwsh -NoLogo`), never with a command (`cmd /c build.bat`).
// One list with the plugin card's run-anything programs.
use crate::plugins::platform::WINDOWS_SHELLS;
/// The flags that hand a Windows shell a command to run.
const WINDOWS_RUN_FLAGS: [&str; 9] = [
    "-c",
    "-command",
    "-f",
    "-file",
    "-encodedcommand",
    "/c",
    "-e",
    "--exec",
    "--",
];

/// Flags of theirs that take a value and still start a session
/// (`wsl -d Ubuntu --cd ~`, `pwsh -WorkingDirectory C:\repo`).
const WINDOWS_VALUE_FLAGS: [&str; 7] = [
    "-d",
    "--distribution",
    "--cd",
    "-u",
    "--user",
    "-workingdirectory",
    "-executionpolicy",
];

fn is_interactive(text: &str) -> bool {
    let text = text.trim_start();
    // PowerShell's call operator: `& "C:\Program Files\x\python.exe"`.
    let text = text.strip_prefix("& ").map_or(text, str::trim_start);
    // A quoted program path keeps its spaces.
    let (first, tail) = match text.strip_prefix(['"', '\'']) {
        Some(quoted) => match quoted.find(['"', '\'']) {
            Some(end) => (Some(&quoted[..end]), &quoted[end + 1..]),
            None => (Some(quoted), ""),
        },
        None => (None, text),
    };
    let mut words = tail
        .split_whitespace()
        // Leading VAR=value assignments.
        .skip_while(|w| first.is_none() && w.contains('=') && !w.starts_with('-'));
    let Some(first) = first.or_else(|| words.next()) else {
        return true;
    };
    let rest: Vec<&str> = words.collect();
    let (base, windows) = program_name(first);
    let named = |list: &[&str]| {
        list.iter()
            .any(|p| *p == base || (windows && p.eq_ignore_ascii_case(base)))
    };
    if named(&INTERACTIVE) {
        return true;
    }
    if named(&REPLS) && rest.is_empty() {
        return true;
    }
    if WINDOWS_SHELLS.iter().any(|p| p.eq_ignore_ascii_case(base)) {
        let flag_in = |list: &[&str], w: &str| list.iter().any(|f| w.eq_ignore_ascii_case(f));
        let mut words = rest.iter();
        while let Some(w) = words.next() {
            if !(w.starts_with('-') || w.starts_with('/')) || flag_in(&WINDOWS_RUN_FLAGS, w) {
                return false;
            }
            if flag_in(&WINDOWS_VALUE_FLAGS, w) {
                words.next();
            }
        }
        return true;
    }
    // An interactive allocation (`srun --pty bash`, `salloc`) is a session.
    base == "salloc" || (base == "srun" && rest.contains(&"--pty"))
}

/// A command word's program name: the last path segment (`/` or a Windows
/// `\`) without a Windows executable extension, and whether it reads as a
/// Windows name (a `\` path or an extension), which matches case-blind as
/// Windows does (`Python.exe`); a POSIX name stays exact (`R` is not `r`).
fn program_name(word: &str) -> (&str, bool) {
    let base = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let stem = [".exe", ".cmd", ".bat", ".com"].iter().find_map(|ext| {
        let cut = base.len().checked_sub(ext.len())?;
        (base.is_char_boundary(cut) && base[cut..].eq_ignore_ascii_case(ext)).then(|| &base[..cut])
    });
    match stem {
        Some(stem) => (stem, true),
        None => (base, word.contains('\\')),
    }
}

/// `scheme://user:pass@host` → `scheme://user:•••@host`; a bare
/// `scheme://TOKEN@host` masks the whole userinfo.
fn mask_url_userinfo(tok: &str) -> Option<String> {
    let start = tok.find("://")? + 3;
    let rest = &tok[start..];
    let at = rest[..rest.find('/').unwrap_or(rest.len())].rfind('@')?;
    let masked = match rest[..at].split_once(':') {
        Some((user, _)) => format!("{user}:•••"),
        None => "•••".to_string(),
    };
    Some(format!("{}{masked}{}", &tok[..start], &rest[at..]))
}

/// `user:password` (curl `-u`, `--user=`) → `user:•••`; a bare user stays.
fn mask_user_pass(value: &str) -> String {
    match value.split_once(':') {
        Some((user, _)) => format!("{user}:•••"),
        None => value.to_string(),
    }
}

/// Mask values that look like secrets before a command line is persisted or
/// shown to a model: `KEY=value` where the key names a credential, the
/// argument after a credential flag (`--token x`, `-p x`), the password half
/// of `-u`/`--user user:pass`, URL userinfo, mysql's glued `-pSECRET`, and
/// anything after "Bearer"/"Authorization:".
pub(crate) fn redact_command(text: &str) -> String {
    const SENSITIVE: [&str; 10] = [
        "token",
        "secret",
        "passw",
        "pwd",
        "apikey",
        "api_key",
        "api-key",
        "auth",
        "credential",
        "private",
    ];
    let sensitive = |w: &str| {
        let lower = w.to_lowercase();
        SENSITIVE.iter().any(|s| lower.contains(s))
    };
    let bare = |w: &str| w.trim_matches(['\'', '"']).to_lowercase();
    #[derive(PartialEq)]
    enum Mask {
        No,
        Next,
        /// After "Authorization:": a scheme word (Bearer/Basic/Token) is
        /// kept and the credential after it masked.
        AfterAuth,
        /// After `-u`/`--user`: only a `user:pass` value is secret.
        UserPass,
    }
    let program = text
        .split_whitespace()
        .next()
        .map(|p| p.rsplit('/').next().unwrap_or(p).to_lowercase())
        .unwrap_or_default();
    let glued_password = program.starts_with("mysql") || program.starts_with("mariadb");
    let mut out: Vec<String> = Vec::new();
    let mut mask = Mask::No;
    for tok in text.split_whitespace() {
        match mask {
            Mask::UserPass => {
                out.push(mask_user_pass(tok));
                mask = Mask::No;
                continue;
            }
            Mask::AfterAuth if matches!(bare(tok).as_str(), "bearer" | "basic" | "token") => {
                out.push(tok.to_string());
                mask = Mask::Next;
                continue;
            }
            Mask::AfterAuth | Mask::Next => {
                out.push("•••".to_string());
                mask = Mask::No;
                continue;
            }
            Mask::No => {}
        }
        if let Some((key, value)) = tok.split_once('=') {
            if sensitive(key) {
                out.push(format!("{key}=•••"));
                continue;
            }
            if key == "--user" {
                out.push(format!("{key}={}", mask_user_pass(value)));
                continue;
            }
        }
        if let Some(masked) = mask_url_userinfo(tok) {
            out.push(masked);
            continue;
        }
        if glued_password && tok.len() > 2 && tok.starts_with("-p") {
            out.push("-p•••".to_string());
            continue;
        }
        let word = bare(tok);
        out.push(tok.to_string());
        if word.starts_with("authorization") {
            mask = Mask::AfterAuth;
        } else if word == "bearer" || (tok.starts_with('-') && (sensitive(tok) || tok == "-p")) {
            mask = Mask::Next;
        } else if tok == "-u" || tok == "--user" {
            mask = Mask::UserPass;
        }
    }
    out.join(" ")
}

/// A notable command in a workspace terminal becomes a Timeline entry.
pub(crate) async fn record_command(
    state: &Arc<AppState>,
    sid: &str,
    meta: &chimaera_pty::CommandMeta,
) {
    if !command_is_notable(meta) {
        return;
    }
    let Some(ws) = crate::plugins::workspace_of_session(state, sid) else {
        return;
    };
    let text = timeline::cap(
        &redact_command(meta.command.as_deref().unwrap_or_default()),
        COMMAND_HEAD,
    );
    let mut entry = Entry::new(Kind::Command);
    entry.sid = Some(sid.to_string());
    entry.name = crate::session_view::display_name_now(state, sid);
    entry.ts = meta.ended_at_ms;
    entry.command = Some(timeline::CommandInfo {
        text,
        exit: meta.exit_code,
        ms: meta.ended_at_ms.saturating_sub(meta.started_at_ms),
        source: match meta.source {
            chimaera_pty::CommandSource::Agent => "agent".to_string(),
            chimaera_pty::CommandSource::User => "user".to_string(),
        },
    });
    state.timeline.append(&ws, entry).await;
    state.changes.notify_waiters();
}

/// How often the job task looks — and the floor between the queue refreshes
/// it triggers (scheduler-polite; the UI's own visible poll is separate).
const JOBS_TICK: std::time::Duration = std::time::Duration::from_secs(60);

/// The workspace whose root contains `workdir` (longest root wins).
fn workspace_for_dir(state: &AppState, workdir: &str) -> Option<String> {
    workspace_root_for_dir(state, workdir).map(|(id, _)| id)
}

fn workspace_root_for_dir(state: &AppState, workdir: &str) -> Option<(String, PathBuf)> {
    if workdir.is_empty() {
        return None;
    }
    let dir = Path::new(workdir);
    crate::lock(&state.workspaces)
        .list()
        .into_iter()
        .filter(|w| dir.starts_with(&w.root))
        .max_by_key(|w| w.root.as_os_str().len())
        .map(|w| (w.id, w.root))
}

/// Whether a live job may keep the background poll alive: only one owned by
/// a project workspace. A root at `$HOME` (or above it) claims every job the
/// user runs, which would turn the poll into a standing once-a-minute squeue
/// for as long as anything is queued; its ended jobs are still recorded
/// whenever a viewer's own refresh notices them.
fn keeps_poll_alive(state: &AppState, workdir: &str, home: Option<&Path>) -> bool {
    workspace_root_for_dir(state, workdir).is_some_and(|(_, root)| is_project_root(&root, home))
}

fn is_project_root(root: &Path, home: Option<&Path>) -> bool {
    home.is_none_or(|home| !home.starts_with(root))
}

/// Finished Slurm jobs → Timeline entries. One tick a minute: drain what
/// the compute service noticed, and — only while a job attributed to some
/// workspace is still live — refresh the queue so an unattended run still
/// reports its end. A laptop (no scheduler, no cache) does no work at all.
pub(crate) fn spawn_jobs_task(state: Arc<AppState>) {
    if state
        .timeline_jobs_started
        .swap(true, std::sync::atomic::Ordering::AcqRel)
    {
        return;
    }
    let home = chimaera_core::paths::home_dir();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(JOBS_TICK).await;
            let live_attributed = state.compute.peek().is_some_and(|(at, snap)| {
                at.elapsed() >= JOBS_TICK
                    && snap.jobs.iter().any(|j| {
                        crate::compute::is_live_state(&j.state)
                            && keeps_poll_alive(&state, &j.workdir, home.as_deref())
                    })
            });
            if live_attributed {
                state.compute.snapshot(false).await;
            }
            for end in state.compute.drain_ended() {
                let Some(ws) = workspace_for_dir(&state, &end.job.workdir) else {
                    continue;
                };
                let mut entry = Entry::new(Kind::Job);
                entry.job = Some(timeline::JobInfo {
                    id: end.job.id.clone(),
                    name: timeline::cap(&end.job.name, 120),
                    state: end.state.clone(),
                    elapsed: (!end.job.elapsed.is_empty()).then(|| end.job.elapsed.clone()),
                });
                state.timeline.append(&ws, entry).await;
                state.changes.notify_waiters();
            }
        }
    });
}

pub(crate) fn session_kind(state: &AppState, sid: &str) -> (Option<String>, &'static str) {
    let agent = crate::lock(&state.agents)
        .get(sid)
        .map(|r| r.kind.as_str().to_string());
    let ui = if state.chat.get(sid).is_some() {
        "chat"
    } else {
        "term"
    };
    (agent, ui)
}

// ---- Outputs: the files a turn produced that a person looks at or opens ----
//
// The rules are the chat's "Written this turn" gallery's, ported from the web
// UI so the dashboard's Outputs and the chat agree: `web-ui/src/lib/chat/
// artifacts.ts` (`artifactShape`, `keptByMachinery`, `artifactMentions`,
// `writtenDuring`, `MTIME_SLACK_MS`) over `previews/files.ts` (`viewKindFor`).

/// Candidates one turn keeps (edit files and mentions together).
const OUTPUT_CANDIDATES_MAX: usize = 48;
/// Bytes of one text scanned for mentions: its head and its tail (commands
/// name their files up front, outputs announce them at the end).
const SCAN_HEAD: usize = 4096;
const SCAN_TAIL: usize = 4096;
/// Slack between the journal's clock and a file's mtime (NFS stamps with
/// the file server's clock).
const MTIME_SLACK_MS: u64 = 3000;
/// How long one turn's stats may take before the mentions are given up
/// (a hung NFS mount must not hold the workspace's queue).
const OUTPUT_STAT_BUDGET: std::time::Duration = std::time::Duration::from_secs(5);

/// A turn's output candidates, deduped as written, bounded.
#[derive(Default)]
struct OutputCandidates(Vec<(String, bool)>);

impl OutputCandidates {
    fn push(&mut self, path: &str, edit: bool) {
        if let Some(seen) = self.0.iter_mut().find(|(p, _)| p == path) {
            seen.1 |= edit;
            return;
        }
        if self.0.len() < OUTPUT_CANDIDATES_MAX {
            self.0.push((path.to_string(), edit));
        }
    }

    /// An edit tool's files: the artifact-shaped ones.
    fn edits(&mut self, paths: &[String]) {
        for p in paths {
            if is_artifact_path(p) {
                self.push(p, true);
            }
        }
    }

    /// Artifact-shaped paths a text mentions.
    fn mentions(&mut self, text: &str) {
        if self.0.len() >= OUTPUT_CANDIDATES_MAX {
            return;
        }
        for path in artifact_mentions(text) {
            self.push(&path, false);
        }
    }
}

/// The extension that decides a path's view kind: a gzip wrapper's inner
/// one (`x.tsv.gz` is a table), as `previews/files.ts` `innerExtension`.
fn inner_extension(path: &str) -> String {
    let name = path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
        .to_lowercase();
    let ext_of = |name: &str| match name.rfind('.') {
        Some(i) if i > 0 => name[i + 1..].to_string(),
        _ => String::new(),
    };
    let ext = ext_of(&name);
    if ext != "gz" && ext != "bgz" {
        return ext;
    }
    let stem = &name[..name.len() - ext.len() - 1];
    match ext_of(stem) {
        inner if !inner.is_empty() => inner,
        _ => ext,
    }
}

/// Delimited text the table view pages (and the only gzip it opens).
const TABLE_EXTS: [&str; 11] = [
    "csv",
    "tsv",
    "vcf",
    "bed",
    "bedgraph",
    "narrowpeak",
    "broadpeak",
    "gff",
    "gff3",
    "gtf",
    "sam",
];
/// The other artifact kinds: image, markdown, html, spreadsheet, pdf,
/// video, audio, notebook, docx, pptx (`artifactShape`'s view kinds).
const ARTIFACT_EXTS: [&str; 39] = [
    "png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "ico", "avif", "md", "markdown", "html",
    "htm", "xlsx", "xls", "xlsm", "ods", "pdf", "mp4", "webm", "m4v", "ogv", "mov", "mp3", "wav",
    "m4a", "flac", "ogg", "oga", "opus", "aac", "ipynb", "docx", "docm", "dotx", "pptx", "pptm",
    "ppsx", "potx",
];

/// Whether a path is a file a person looks at or opens (a figure, a
/// report, a PDF, a table, a notebook, a document), by extension.
pub(crate) fn is_artifact_path(path: &str) -> bool {
    let gz = {
        let lower = path.to_lowercase();
        lower.ends_with(".gz") || lower.ends_with(".bgz")
    };
    let ext = inner_extension(path);
    if gz {
        return TABLE_EXTS.contains(&ext.as_str());
    }
    TABLE_EXTS.contains(&ext.as_str()) || ARTIFACT_EXTS.contains(&ext.as_str())
}

/// Whether `path` (absolute) lives where machinery keeps files for itself:
/// the daemon's plugin output cache (`…/chimaera|cache/plugins/<plugin>/
/// <workspace>/…`) or an agent CLI's copy of a tool's result
/// (`…/projects/<project>/<session uuid>/tool-results/…`). By folder alone.
pub(crate) fn kept_by_machinery(path: &str) -> bool {
    let parts: Vec<&str> = path.split(['/', '\\']).collect();
    let workspace_dir = |s: &str| {
        s == "_"
            || (s.len() == 10
                && s.starts_with("w-")
                && s[2..]
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
    };
    let session_dir = |s: &str| {
        let groups: Vec<&str> = s.split('-').collect();
        groups.len() == 5
            && groups
                .iter()
                .zip([8, 4, 4, 4, 12])
                .all(|(g, n)| g.len() == n && g.bytes().all(|b| b.is_ascii_hexdigit()))
    };
    for i in 0..parts.len().saturating_sub(1) {
        if parts[i] == "plugins"
            && i >= 1
            && (parts[i - 1] == "chimaera" || parts[i - 1] == "cache")
            && i + 3 < parts.len()
            && !parts[i + 1].is_empty()
            && workspace_dir(parts[i + 2])
        {
            return true;
        }
        if parts[i] == "tool-results"
            && i >= 3
            && session_dir(parts[i - 1])
            && parts[i - 3] == "projects"
        {
            return true;
        }
    }
    false
}

/// The head and tail of a long text, cut on char boundaries.
fn scanned(text: &str) -> std::borrow::Cow<'_, str> {
    if text.len() <= SCAN_HEAD + SCAN_TAIL {
        return text.into();
    }
    let mut head = SCAN_HEAD;
    while !text.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = text.len() - SCAN_TAIL;
    while !text.is_char_boundary(tail) {
        tail += 1;
    }
    format!("{}\n{}", &text[..head], &text[tail..]).into()
}

/// Artifact-shaped paths `text` mentions, as written, deduped, in order:
/// whitespace/quote/bracket-delimited tokens, trailing sentence punctuation
/// and markdown emphasis off, URLs and hidden files skipped.
pub(crate) fn artifact_mentions(text: &str) -> Vec<String> {
    const DELIMS: &[char] = &[
        '"', '\'', '`', '<', '>', '(', ')', '[', ']', '{', '}', '|', ',', ';', '=',
    ];
    let pathlike = |t: &str| {
        t.chars()
            .all(|c| c.is_alphanumeric() || "_./~@+%-".contains(c))
    };
    let mut out: Vec<String> = Vec::new();
    for raw in scanned(text).split(|c: char| c.is_whitespace() || DELIMS.contains(&c)) {
        let t = raw
            .trim_start_matches(['*', '_'])
            .trim_end_matches(['.', ':', '!', '?', '*', '_']);
        if t.chars().count() < 3 || !pathlike(t) || out.iter().any(|o| o == t) {
            continue;
        }
        if t.starts_with("//") || !is_artifact_path(t) {
            continue;
        }
        if t.starts_with('.') && !t.starts_with("./") && !t.starts_with("../") {
            continue;
        }
        out.push(t.to_string());
        if out.len() >= OUTPUT_CANDIDATES_MAX {
            break;
        }
    }
    out
}

/// `path` with `.` and `..` folded away, lexically (no filesystem).
fn normalized(path: &Path) -> Option<PathBuf> {
    use std::path::Component;
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            other => out.push(other),
        }
    }
    Some(out)
}

/// One turn's output candidates on their way to the queue's worker: the
/// paths as the turn wrote them (edit-tool files flagged), and the
/// workspace root and session folder they resolve against.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OutputJob {
    candidates: Vec<(String, bool)>,
    /// The final answer's embeds, as written: (target, caption). Empty for
    /// a hooks turn (no final prose to read).
    embeds: Vec<(String, Option<String>)>,
    root: PathBuf,
    cwd: PathBuf,
}

/// What a turn produced, as an episode names it: its outputs, and the ones
/// its final answer showed inline (`Evidence::shown`).
#[derive(Debug, Default, PartialEq)]
struct Confirmed {
    outputs: Vec<String>,
    shown: Vec<timeline::Shown>,
}

/// Fenced and inline code, where an embed is text, not a picture.
fn without_code(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find('`') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let fence = if tail.starts_with("```") { "```" } else { "`" };
        let body = &tail[fence.len()..];
        // An unclosed span is text (as markdown reads it); inline code
        // ends at its line.
        let close = if fence == "`" {
            body.find(['`', '\n'])
                .filter(|&j| body.as_bytes()[j] == b'`')
        } else {
            body.find(fence)
        };
        match close {
            Some(j) => rest = &body[j + fence.len()..],
            None => {
                out.push_str(fence);
                rest = body;
            }
        }
    }
    out.push_str(rest);
    out
}

/// `%XX` escapes decoded (markdown lets a target percent-encode a space);
/// the text as written when they do not decode to UTF-8.
fn percent_decoded(target: &str) -> String {
    let bytes = target.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(byte) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| target.to_string())
}

/// The images the final answer embeds, as written, in order: markdown
/// `![caption](target)` (a `<…>`-wrapped target may hold spaces; a bare one
/// ends at whitespace, so a `"title"` after it is not part of it) and the
/// wiki form `![[target]]` / `![[target|caption]]` on one line, the rules
/// of the chat's `proseEmbedTargets` (`web-ui/src/lib/chat/artifacts.ts`)
/// and the document parser's wiki embeds. Code spans are skipped; the
/// target's `#fragment` comes off and its `%XX` escapes are decoded. At
/// most [`OUTPUT_CANDIDATES_MAX`].
pub(crate) fn prose_embeds(text: &str) -> Vec<(String, Option<String>)> {
    let text = without_code(&scanned(text));
    let mut out: Vec<(String, Option<String>)> = Vec::new();
    let entry = |target: &str, caption: &str| {
        let path = target.split('#').next().unwrap_or_default().trim();
        if path.is_empty() || path.contains("://") || path.starts_with("//") {
            return None;
        }
        let caption = caption.trim();
        Some((
            percent_decoded(path),
            (!caption.is_empty()).then(|| caption.to_string()),
        ))
    };
    let mut rest = text.as_str();
    while let Some(i) = rest.find("![") {
        let after = &rest[i + 2..];
        if let Some(wiki) = after.strip_prefix('[') {
            // `![[target|caption]]` on one line, holding no bracket. The
            // search stops at the line's end, so unclosed `![[` cost no more
            // than their own line (the text is capped at 8 KiB).
            let line = &wiki[..wiki.find('\n').unwrap_or(wiki.len())];
            let end = line.find("]]").filter(|&j| !line[..j].contains(['[', ']']));
            if let Some(j) = end {
                let inner = &wiki[..j];
                let (target, caption) = inner.split_once('|').unwrap_or((inner, ""));
                out.extend(entry(target, caption));
                rest = &wiki[j + 2..];
                continue;
            }
            rest = wiki;
            continue;
        }
        // `![caption](target …)`: the caption holds no `]`.
        let Some(j) = after.find(']') else {
            break;
        };
        let caption = &after[..j];
        let Some(link) = after[j + 1..].strip_prefix('(') else {
            rest = &after[j + 1..];
            continue;
        };
        let link = link.trim_start();
        let target = if let Some(wrapped) = link.strip_prefix('<') {
            wrapped.find('>').map(|k| &wrapped[..k])
        } else {
            let k = link
                .find(|c: char| c.is_whitespace() || c == ')')
                .unwrap_or(link.len());
            Some(&link[..k])
        };
        if let Some(target) = target {
            out.extend(entry(target, caption));
        }
        rest = link;
        if out.len() >= OUTPUT_CANDIDATES_MAX {
            break;
        }
    }
    out.truncate(OUTPUT_CANDIDATES_MAX);
    out
}

/// Caption cap (`Shown::caption`), in characters.
const SHOWN_CAPTION_MAX: usize = 120;

/// An embed's caption as the dashboard shows it: one line (whitespace
/// folded), no control or invisible formatting characters, at most
/// [`SHOWN_CAPTION_MAX`] characters (cut), and none when that leaves it
/// empty or it only repeats the file's name.
pub(crate) fn clean_caption(caption: Option<&str>, path: &str) -> Option<String> {
    let caption = caption?;
    let folded = caption
        .chars()
        .filter(|c| !crate::mcp::is_invisible_format(*c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let cut: String = folded.chars().take(SHOWN_CAPTION_MAX).collect();
    let cut = cut.trim_end().to_string();
    let name = Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let stem = Path::new(path)
        .file_stem()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let lower = cut.to_lowercase();
    (!cut.is_empty() && lower != name && lower != stem).then_some(cut)
}

/// The embeds that name a confirmed output, in order, deduped, at most
/// [`timeline::OUTPUTS_MAX`]; `place` turns an embed's target into the
/// output's name, or `None` when it is not one.
fn shown_of(
    embeds: &[(String, Option<String>)],
    place: impl Fn(&str) -> Option<String>,
) -> Vec<timeline::Shown> {
    let mut out: Vec<timeline::Shown> = Vec::new();
    for (target, caption) in embeds {
        let Some(path) = place(target) else {
            continue;
        };
        if out.iter().any(|s| s.path == path) {
            continue;
        }
        out.push(timeline::Shown {
            caption: clean_caption(caption.as_deref(), &path),
            path,
        });
        if out.len() >= timeline::OUTPUTS_MAX {
            break;
        }
    }
    out
}

/// Whether a workspace-relative path lies under a folder no person browses
/// for results: a hidden one (`.git`, `.venv`, `.chimaera-dev`, …) or
/// `node_modules`. The file's own name may start with a dot only if it is
/// not hidden itself (`artifact_mentions` already skips those).
fn in_machine_folder(rel: &Path) -> bool {
    let parts: Vec<_> = rel.components().collect();
    parts.iter().take(parts.len().saturating_sub(1)).any(|c| {
        let name = c.as_os_str().to_string_lossy();
        name.starts_with('.') || name == "node_modules"
    })
}

/// How an episode names an output at `path`, or `None` when it is not one.
/// A path is allowed under the workspace `root` or under the session's
/// `cwd` (the worktree the chat works in, which may be `<root>/.claude/
/// worktrees/<name>` or a managed worktree outside the root); hidden and
/// `node_modules` folders are judged on the path relative to the DEEPEST
/// allowed base containing it, so a worktree's own `figs/a.png` is kept and
/// its `.venv/x.png` is not, while `<root>/.claude/…` from a chat at the
/// root stays out. Named workspace-relative under the root, absolute
/// otherwise — as the episode's `files` are (`relative_to`).
fn place_output(path: &Path, root: &Path, cwd: Option<&Path>) -> Option<String> {
    if kept_by_machinery(&path.to_string_lossy()) {
        return None;
    }
    let base = std::iter::once(root)
        .chain(cwd)
        .filter(|base| path.starts_with(base))
        .max_by_key(|base| base.components().count())?;
    let rel = path.strip_prefix(base).ok()?;
    if rel.as_os_str().is_empty() || in_machine_folder(rel) {
        return None;
    }
    // In wire form, as the UI reads every path (`C:/x`, `a/b` on Windows).
    Some(match path.strip_prefix(root) {
        Ok(under_root) => chimaera_core::paths::wire_path(under_root),
        Err(_) => chimaera_core::paths::wire_path(path),
    })
}

/// How a highlighted file is named (`mcp::highlight_result`), checked as an
/// output is: `written` resolved against the session's `cwd` (absolute as
/// written), a file a person views ([`is_artifact_path`], by the name given
/// and by the real one), whose real path lies under the workspace's real
/// root or the session's folder ([`cwd_base`]) outside hidden and
/// `node_modules` folders ([`place_output`]). Blocking (stats and
/// canonicalizes): run it on the blocking pool. The error is the agent's.
pub(crate) fn place_highlight(written: &str, root: &Path, cwd: &Path) -> Result<String, String> {
    let real_root = canonical(root);
    let real_cwd = canonical(cwd);
    let Some(abs) = candidate_path(written.trim(), &real_cwd, &real_root) else {
        return Err(format!(
            "{written}: give the path relative to your working directory, or absolute"
        ));
    };
    let viewable = |p: &Path| is_artifact_path(&p.to_string_lossy());
    if !viewable(&abs) {
        return Err(format!(
            "{written} isn't a file a person views on the dashboard: a figure, report, PDF, \
             table, notebook or document"
        ));
    }
    match std::fs::metadata(&abs) {
        Ok(meta) if meta.is_file() => {}
        _ => return Err(format!("no file at {written}")),
    }
    let real =
        chimaera_core::paths::canonicalize(&abs).map_err(|_| format!("no file at {written}"))?;
    let real_home = home_dir().map(|h| canonical(&h));
    let base = cwd_base(&real_root, &real_cwd, real_home.as_deref());
    match place_output(&real, &real_root, base) {
        Some(named) if viewable(&real) => Ok(named),
        _ => Err(format!(
            "{written} isn't in this workspace's files (hidden folders and node_modules \
             don't count)"
        )),
    }
}

/// [`place_highlight`] on the blocking pool within [`OUTPUT_STAT_BUDGET`],
/// one check per workspace at a time ([`InFlight`], keyed apart from the
/// output batches): a stat on a hung mount never returns, and the budget
/// gives up the wait, not the thread, so a check still out refuses the
/// next one instead of stranding another blocking thread.
pub(crate) async fn check_highlight(
    ws: &str,
    written: String,
    root: PathBuf,
    cwd: PathBuf,
) -> Result<String, String> {
    let Some(claim) = InFlight::claim(&format!("highlight\u{0}{ws}")) else {
        return Err(
            "an earlier highlight's file is still being checked in this workspace".to_string(),
        );
    };
    let shown = written.clone();
    let check = tokio::task::spawn_blocking(move || {
        let _claim = claim;
        place_highlight(&written, &root, &cwd)
    });
    match tokio::time::timeout(OUTPUT_STAT_BUDGET, check).await {
        Ok(Ok(placed)) => placed,
        Ok(Err(failed)) => {
            tracing::error!(workspace = ws, error = %failed, "highlight check failed");
            Err(format!(
                "couldn't check {shown}: an internal error stopped the check"
            ))
        }
        Err(_) => Err(format!(
            "couldn't check {shown}: the file system didn't answer within 5 s"
        )),
    }
}

/// The session's folder as a second base for [`place_output`]: when it is
/// the workspace root or under it, or a folder that is neither a
/// filesystem root nor the home directory or one of its ancestors (a
/// managed worktree elsewhere). A chat started at `/` or `~` would
/// otherwise make the whole machine, or the whole home, an output base.
fn cwd_base<'a>(root: &Path, cwd: &'a Path, home: Option<&Path>) -> Option<&'a Path> {
    if cwd.starts_with(root) {
        return Some(cwd);
    }
    if cwd.parent().is_none() || home.is_some_and(|home| home.starts_with(cwd)) {
        return None;
    }
    Some(cwd)
}

/// The user's home directory (`$HOME` on Unix, the profile folder on Windows).
fn home_dir() -> Option<PathBuf> {
    chimaera_core::paths::home_dir()
}

/// Where a candidate points, lexically: absolute as written, else under
/// `cwd`; `None` for `~` paths, `..` past the top, and (on Windows) a share
/// on a server neither `cwd` nor the workspace `root` stands on, or a device
/// path: an agent wrote the name, and a stat of another machine's share
/// signs in to it ([`chimaera_core::paths::may_touch`]). Nothing outside the
/// root and the session's folder is an output anyway.
fn candidate_path(written: &str, cwd: &Path, root: &Path) -> Option<PathBuf> {
    if written.starts_with('~') {
        return None;
    }
    let joined = if Path::new(written).is_absolute() {
        PathBuf::from(written)
    } else {
        cwd.join(written)
    };
    if !chimaera_core::paths::may_touch(&joined, &[cwd.to_path_buf(), root.to_path_buf()]) {
        return None;
    }
    normalized(&joined)
}

/// Whether a file modified at `mtime_ms` was written during a turn that ran
/// from `start` to `end` (journal stamps), within the clock slack.
fn written_during(mtime_ms: u64, start: u64, end: u64) -> bool {
    mtime_ms + MTIME_SLACK_MS >= start && mtime_ms <= end + MTIME_SLACK_MS
}

/// Workspaces with an output stat batch on the blocking pool. A stat on a
/// hung NFS/Lustre mount never returns, and the budget below gives up the
/// wait, not the thread: one batch per workspace at a time keeps every turn
/// end from stranding another blocking thread. Entries leave when their
/// batch's thread actually finishes ([`InFlight`]'s drop).
static STATS_IN_FLIGHT: std::sync::LazyLock<Mutex<HashSet<String>>> =
    std::sync::LazyLock::new(Default::default);

/// A workspace's claim on [`STATS_IN_FLIGHT`], released when dropped.
struct InFlight(String);

impl InFlight {
    fn claim(ws: &str) -> Option<Self> {
        crate::lock(&STATS_IN_FLIGHT)
            .insert(ws.to_string())
            .then(|| InFlight(ws.to_string()))
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        crate::lock(&STATS_IN_FLIGHT).remove(&self.0);
    }
}

/// Why a candidate is listed, which decides the checks it needs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Source {
    /// An edit tool wrote it: no fresh mtime needed, listed lexically too.
    Edit,
    /// The final answer embedded it (no edit tool wrote it): embedding is
    /// the agent's own choice to show a file, so under the workspace's real
    /// root it needs no fresh mtime (a figure a Bash command made, one from
    /// an earlier turn). Only the stat batch lists it: a symlink out of the
    /// workspace shows only on a stat, and nothing downstream re-checks it.
    Embed,
    /// A command line, its output or the prose named it: modified inside
    /// the turn, or not an output.
    Mention,
}

/// The turn's candidates with the final answer's embed targets first (the
/// viewable ones, at most [`timeline::OUTPUTS_MAX`] of them, each an
/// [`Source::Edit`] when an edit tool wrote the same path), so the outputs
/// cap never drops a file the answer showed: the dashboard tiles only those.
/// Paths compare as `candidate_path` resolves them against `cwd`.
fn embeds_first(job: &OutputJob, cwd: &Path) -> Vec<(String, Source)> {
    let edited: Vec<PathBuf> = job
        .candidates
        .iter()
        .filter(|(_, edit)| *edit)
        .filter_map(|(written, _)| candidate_path(written, cwd, &job.root))
        .collect();
    let mut out: Vec<(String, Source)> = job
        .embeds
        .iter()
        .filter(|(target, _)| is_artifact_path(target))
        .take(timeline::OUTPUTS_MAX)
        .map(|(target, _)| {
            let edit =
                candidate_path(target, cwd, &job.root).is_some_and(|abs| edited.contains(&abs));
            let source = if edit { Source::Edit } else { Source::Embed };
            (target.clone(), source)
        })
        .collect();
    out.extend(job.candidates.iter().map(|(written, edit)| {
        let source = if *edit { Source::Edit } else { Source::Mention };
        (written.clone(), source)
    }));
    out
}

/// The edit-tool files alone (an embed only when an edit tool also wrote
/// it), checked lexically: what an episode lists when nothing may be
/// stat'ed (no window, a backlog, a batch still out). An embed no edit tool
/// wrote waits for a stat batch ([`Source::Embed`]): by name alone, a
/// symlink out of the workspace would pass.
fn lexical_outputs(job: &OutputJob) -> Confirmed {
    let home = home_dir();
    let cwd = cwd_base(&job.root, &job.cwd, home.as_deref());
    let mut kept: Vec<(PathBuf, String)> = Vec::new();
    for (written, source) in &embeds_first(job, &job.cwd) {
        if *source != Source::Edit {
            continue;
        }
        let Some(abs) = candidate_path(written, &job.cwd, &job.root) else {
            continue;
        };
        let Some(rel) = place_output(&abs, &job.root, cwd) else {
            continue;
        };
        if !kept.iter().any(|(_, r)| *r == rel) {
            kept.push((abs, rel));
        }
    }
    kept.truncate(timeline::OUTPUTS_MAX);
    let shown = shown_of(&job.embeds, |target| {
        let abs = candidate_path(target, &job.cwd, &job.root)?;
        kept.iter().find(|(a, _)| *a == abs).map(|(_, r)| r.clone())
    });
    Confirmed {
        outputs: kept.into_iter().map(|(_, r)| r).collect(),
        shown,
    }
}

/// `path`'s real spelling (`paths::canonicalize`, so it compares with what
/// the rest of the daemon wrote and is never `\\?\`-prefixed), or `path` as
/// given when it can't be resolved: either way the same form as the other
/// side of each comparison.
fn canonical(path: &Path) -> PathBuf {
    chimaera_core::paths::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// The blocking batch: the root and the session folder resolved to their
/// real paths once (a `/var` vs `/private/var` or automount spelling, a
/// worktree cwd under or outside the root), each candidate stat'ed and kept
/// only when it is a file whose real path is still under the real root or
/// the real cwd (a symlink out of both is neither listed nor confirmed),
/// placed by [`place_output`], and modified inside `(start, end)` unless an
/// edit tool wrote it or the answer embedded it under the real root (an
/// embed reached only through the session's folder — `~/dev`, say, which
/// holds other projects — keeps the check).
fn stat_outputs(job: &OutputJob, start: u64, end: u64) -> Confirmed {
    let real_root = canonical(&job.root);
    let real_cwd = canonical(&job.cwd);
    let real_home = home_dir().map(|h| canonical(&h));
    let cwd_base = cwd_base(&real_root, &real_cwd, real_home.as_deref());
    let mut kept: Vec<(PathBuf, String)> = Vec::new();
    for (written, source) in &embeds_first(job, &real_cwd) {
        let Some(abs) = candidate_path(written, &real_cwd, &real_root) else {
            continue;
        };
        if kept_by_machinery(&abs.to_string_lossy()) {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&abs) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let Ok(real) = chimaera_core::paths::canonicalize(&abs) else {
            continue;
        };
        let Some(rel) = place_output(&real, &real_root, cwd_base) else {
            continue;
        };
        let any_age = match source {
            Source::Edit => true,
            Source::Embed => real.starts_with(&real_root),
            Source::Mention => false,
        };
        if !any_age {
            let fresh = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .is_some_and(|d| written_during(d.as_millis() as u64, start, end));
            if !fresh {
                continue;
            }
        }
        if !kept.iter().any(|(r, _)| *r == real) {
            kept.push((real, rel));
            if kept.len() >= timeline::OUTPUTS_MAX {
                break;
            }
        }
    }
    // An embed names an output when its target, resolved as a mention is,
    // is one of the files just confirmed (the same real path).
    let shown = shown_of(&job.embeds, |target| {
        let real =
            chimaera_core::paths::canonicalize(&candidate_path(target, &real_cwd, &real_root)?)
                .ok()?;
        kept.iter()
            .find(|(r, _)| *r == real)
            .map(|(_, rel)| rel.clone())
    });
    Confirmed {
        outputs: kept.into_iter().map(|(_, rel)| rel).collect(),
        shown,
    }
}

/// The first [`timeline::OUTPUTS_MAX`] outputs, in the turn's order. With
/// a window, one stat batch per workspace runs on the blocking pool within
/// a budget ([`stat_outputs`]); without one, past the budget, or while the
/// workspace's previous batch is still out, the edit tools' files alone,
/// checked lexically ([`lexical_outputs`]).
async fn confirm(ws: &str, job: OutputJob, window: Option<(u64, u64)>) -> Confirmed {
    let fallback = lexical_outputs;
    let Some((start, end)) = window else {
        return fallback(&job);
    };
    let Some(claim) = InFlight::claim(ws) else {
        tracing::debug!(
            workspace = ws,
            "an output stat batch is still out; listing edit files only"
        );
        return fallback(&job);
    };
    let batch = job.clone();
    let stat = tokio::task::spawn_blocking(move || {
        let _claim = claim;
        stat_outputs(&batch, start, end)
    });
    match tokio::time::timeout(OUTPUT_STAT_BUDGET, stat).await {
        Ok(Ok(found)) => found,
        _ => {
            tracing::debug!(
                workspace = ws,
                "output stats timed out or failed; listing edit files only"
            );
            fallback(&job)
        }
    }
}

/// [`confirm`]'s outputs alone (tests).
#[cfg(test)]
async fn confirm_outputs(ws: &str, job: OutputJob, window: Option<(u64, u64)>) -> Vec<String> {
    confirm(ws, job, window).await.outputs
}

fn relative_to(root: Option<&Path>, path: &str) -> String {
    root.and_then(|r| Path::new(path).strip_prefix(r).ok())
        .map(chimaera_core::paths::wire_path)
        .unwrap_or_else(|| path.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chimaera_agent::model::Usage;

    fn user(text: &str, id: Option<&str>, queued: bool) -> AgentEvent {
        AgentEvent::UserMessage {
            text: text.into(),
            attachments: 0,
            attachment_paths: Vec::new(),
            id: id.map(Into::into),
            queued,
            after_turn: false,
            origin: None,
        }
    }
    fn started() -> AgentEvent {
        AgentEvent::TurnStarted {
            turn_id: "t".into(),
        }
    }
    fn chunk(text: &str) -> AgentEvent {
        AgentEvent::MessageChunk {
            turn_id: "t".into(),
            text: text.into(),
        }
    }
    fn edit(id: &str, path: &str, status: ToolStatus) -> AgentEvent {
        AgentEvent::ToolCall {
            id: id.into(),
            kind: ToolKind::Edit,
            title: "Edit".into(),
            locations: vec![path.into()],
            status,
            cross_turn: false,
            command: None,
        }
    }
    fn done(id: &str, status: ToolStatus) -> AgentEvent {
        AgentEvent::ToolCallUpdate {
            id: id.into(),
            status,
            content: None,
        }
    }
    fn completed() -> AgentEvent {
        AgentEvent::TurnCompleted {
            turn_id: "t".into(),
            usage: Usage::default(),
        }
    }

    /// Which paths count as outputs: the artifact view kinds (a gzipped
    /// table too), never source, logs or a bare gzip.
    #[test]
    fn artifact_paths_follow_the_previews_view_kinds() {
        for yes in [
            "figs/umap.PNG",
            "report.html",
            "paper.pdf",
            "notes.md",
            "de.tsv",
            "calls.vcf.gz",
            "sheet.xlsx",
            "run.ipynb",
            "deck.pptx",
            "memo.docx",
            "clip.mp4",
            "tone.wav",
        ] {
            assert!(is_artifact_path(yes), "{yes}");
        }
        for no in [
            "qc.R",
            "main.rs",
            "slurm-1.out",
            "data.gz",
            "x.json",
            "README",
            "a.log",
        ] {
            assert!(!is_artifact_path(no), "{no}");
        }
    }

    /// Mentions: tokens out of commands, outputs and prose, punctuation and
    /// emphasis off, URLs, hidden files and non-artifacts skipped, deduped.
    #[test]
    fn mentions_find_artifact_paths_in_text() {
        let text = "python plot.py --out figs/umap.png && echo done\n\
                    Saved figs/umap.png. Also wrote **results/de.tsv** and `report.html`;\n\
                    see https://example.org/x.png and .hidden.png, ./local.pdf, ../up/a.svg!\n\
                    (tables/counts.csv) [x](notes/plan.md) main.rs";
        assert_eq!(
            artifact_mentions(text),
            [
                "figs/umap.png",
                "results/de.tsv",
                "report.html",
                "./local.pdf",
                "../up/a.svg",
                "tables/counts.csv",
                "notes/plan.md",
            ]
        );
        // A long output is scanned at its head and its tail only.
        let long = format!(
            "head.png {} middle.png {} tail.png",
            "x ".repeat(5000),
            "y ".repeat(5000)
        );
        assert_eq!(artifact_mentions(&long), ["head.png", "tail.png"]);
    }

    /// The machinery folders, by folder alone: a plugin's output cache and
    /// an agent CLI's tool-results copy; a person's own look-alike is kept.
    #[test]
    fn machinery_folders_are_never_outputs() {
        assert!(kept_by_machinery(
            "/home/u/.cache/chimaera/plugins/pptx/w-0a1b2c3d/slide-1.png"
        ));
        assert!(kept_by_machinery("/scratch/cache/plugins/latex/_/page.png"));
        assert!(kept_by_machinery(
            "/home/u/.claude/projects/-home-u-proj/3f2c7e1a-0000-4000-8000-000000000001/tool-results/img.png"
        ));
        assert!(!kept_by_machinery(
            "/home/u/proj/plugins/pptx/w-notes/a.png"
        ));
        assert!(!kept_by_machinery("/home/u/proj/figs/a.png"));
        assert!(!kept_by_machinery(
            "/home/u/.cache/chimaera/plugins/pptx/w-0a1b2c3d"
        ));
    }

    /// A fresh test folder (removed by the caller).
    fn scratch(label: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-server-test-{}-{label}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn touch(path: &Path, age_secs: u64) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
        if age_secs > 0 {
            std::fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(
                    std::time::SystemTime::now() - std::time::Duration::from_secs(age_secs),
                )
                .unwrap();
        }
    }

    fn job(root: &Path, cwd: &Path, candidates: &[(&str, bool)]) -> OutputJob {
        OutputJob {
            embeds: Vec::new(),
            candidates: candidates
                .iter()
                .map(|(p, e)| (p.to_string(), *e))
                .collect(),
            root: root.to_path_buf(),
            cwd: cwd.to_path_buf(),
        }
    }

    /// An agent's reply naming another machine's share never becomes a
    /// path to stat (on Windows the stat would sign in to that server); a
    /// share the workspace or the session's folder stands on still does.
    #[cfg(windows)]
    #[test]
    fn a_share_the_workspace_does_not_stand_on_is_not_a_candidate() {
        let (root, cwd) = (Path::new("C:/w"), Path::new("C:/w/run"));
        for written in [
            r"\\evil.example\s\plot.png",
            "//evil.example/s/plot.png",
            r"\\evil.example@80\s\plot.png",
            r"\\?\UNC\evil.example\s\plot.png",
            r"\\.\pipe\x",
        ] {
            assert_eq!(candidate_path(written, cwd, root), None, "{written}");
        }
        let share = Path::new("//fs.example/proj");
        assert!(candidate_path(r"\\fs.example\proj\plot.png", cwd, share).is_some());
        assert!(candidate_path("plot.png", &share.join("run"), root).is_some());
        assert!(candidate_path(r"\\fs.example\proj\plot.png", cwd, root).is_none());
    }

    /// A mention is kept only when its file exists and was modified inside
    /// the turn (with the clock slack); an edit tool's file needs no fresh
    /// mtime; relative mentions resolve against the session's folder; at
    /// most twelve, in order; without a window, the edit tools' files alone
    /// (`lexical_outputs`).
    #[tokio::test]
    async fn outputs_keep_mentions_written_during_the_turn() {
        let root = scratch("outputs-window");
        let cwd = root.join("analysis");
        touch(&cwd.join("figs/fresh.png"), 0);
        touch(&root.join("old.png"), 3600);
        touch(&root.join("edited.pdf"), 3600);
        let now = crate::session_view::now_ms();
        let candidates = [
            ("../edited.pdf", true),
            ("figs/fresh.png", false),
            ("/w/elsewhere.png", false),
            ("../old.png", false),
            ("missing.png", false),
            ("../../outside.png", false),
        ];
        let window = Some((now - 1000, now + 1000));
        assert_eq!(
            confirm_outputs("ws-window", job(&root, &cwd, &candidates), window).await,
            ["edited.pdf", "analysis/figs/fresh.png"]
        );
        // The slack: a turn that ended 2 s before the write still owns it.
        let fresh = [("figs/fresh.png", false)];
        assert_eq!(
            confirm_outputs(
                "ws-window",
                job(&root, &cwd, &fresh),
                Some((now - 9000, now - 2000))
            )
            .await,
            ["analysis/figs/fresh.png"]
        );
        assert!(confirm_outputs(
            "ws-window",
            job(&root, &cwd, &fresh),
            Some((now - 20_000, now - 10_000))
        )
        .await
        .is_empty());
        // No window (no start stamp, or a backlog): the edit tools' files
        // alone, checked by name.
        assert_eq!(
            confirm_outputs("ws-window", job(&root, &cwd, &candidates), None).await,
            ["edited.pdf"]
        );
        let many: Vec<String> = (0..20).map(|i| format!("e{i}.png")).collect();
        let many: Vec<(&str, bool)> = many.iter().map(|p| (p.as_str(), true)).collect();
        assert_eq!(
            confirm_outputs("ws-window", job(&root, &root, &many), None)
                .await
                .len(),
            timeline::OUTPUTS_MAX
        );
        std::fs::remove_dir_all(&root).ok();
    }

    /// While a workspace's stat batch is still out (a hung mount), the next
    /// turn's mentions are not stat'ed: its edit files alone are listed.
    #[tokio::test]
    async fn a_stat_batch_in_flight_skips_the_next_turns_mentions() {
        let root = scratch("outputs-inflight");
        touch(&root.join("fresh.png"), 0);
        let now = crate::session_view::now_ms();
        let candidates = [("edited.pdf", true), ("fresh.png", false)];
        let window = Some((now - 1000, now + 1000));
        let held = InFlight::claim("ws-inflight").expect("first claim");
        assert!(InFlight::claim("ws-inflight").is_none(), "one at a time");
        assert_eq!(
            confirm_outputs("ws-inflight", job(&root, &root, &candidates), window).await,
            ["edited.pdf"]
        );
        // Another workspace is not held up.
        assert_eq!(
            confirm_outputs("ws-other", job(&root, &root, &candidates), window).await,
            ["fresh.png"]
        );
        drop(held);
        assert_eq!(
            confirm_outputs("ws-inflight", job(&root, &root, &candidates), window).await,
            ["fresh.png"],
            "a batch that finished releases its workspace"
        );
        assert!(!crate::lock(&STATS_IN_FLIGHT).contains("ws-inflight"));
        std::fs::remove_dir_all(&root).ok();
    }

    /// Real paths decide: a symlink out of the workspace is neither listed
    /// nor confirmed; a root spelled through a link (macOS `/var` vs
    /// `/private/var`, an automount) still takes the session's mentions;
    /// nothing under a hidden folder or `node_modules` is listed.
    #[cfg(unix)]
    #[tokio::test]
    async fn outputs_follow_real_paths_and_skip_machine_folders() {
        let base = scratch("outputs-real");
        let real_root = base.join("real");
        let outside = base.join("outside");
        touch(&outside.join("leak.png"), 0);
        touch(&real_root.join("wt/fig.png"), 0);
        touch(&real_root.join(".venv/lib/plot.png"), 0);
        touch(&real_root.join("node_modules/pkg/logo.png"), 0);
        touch(&real_root.join(".git/x.md"), 0);
        std::os::unix::fs::symlink(outside.join("leak.png"), real_root.join("link.png")).unwrap();
        std::os::unix::fs::symlink(&outside, real_root.join("out")).unwrap();
        let alias = base.join("alias");
        std::os::unix::fs::symlink(&real_root, &alias).unwrap();
        let now = crate::session_view::now_ms();
        let window = Some((now - 1000, now + 1000));
        // The workspace is registered through the alias; the chat runs in a
        // worktree under its real path.
        let candidates = [
            ("fig.png", false),
            ("../link.png", false),
            ("../out/leak.png", false),
            ("../.venv/lib/plot.png", false),
            ("../node_modules/pkg/logo.png", true),
            ("../.git/x.md", true),
        ];
        let out = confirm_outputs(
            "ws-real",
            job(&alias, &real_root.join("wt"), &candidates),
            window,
        )
        .await;
        assert_eq!(out, ["wt/fig.png"]);
        // Lexically too (the no-stat fallback): machine folders stay out.
        assert!(lexical_outputs(&job(&real_root, &real_root, &candidates))
            .outputs
            .is_empty());
        std::fs::remove_dir_all(&base).ok();
    }

    /// A chat in a worktree keeps its outputs: one under the root's own
    /// `.claude/worktrees/<name>` (named workspace-relative) and one outside
    /// the root (named absolute, as `files` names a file outside the root);
    /// hidden folders inside either are judged from the worktree, and the
    /// root's own `.claude/…` from a chat at the root stays out.
    #[cfg(unix)]
    #[tokio::test]
    async fn outputs_of_a_chat_in_a_worktree_are_kept() {
        let base = scratch("outputs-worktree");
        let root = base.join("proj");
        let inner = root.join(".claude/worktrees/feat");
        let outer = base.join("managed/proj-feat");
        for dir in [&inner, &outer] {
            touch(&dir.join("figs/a.png"), 0);
            touch(&dir.join(".venv/x.png"), 0);
            touch(&dir.join("node_modules/p/y.png"), 0);
        }
        let leak = base.join("elsewhere/leak.png");
        touch(&leak, 0);
        std::os::unix::fs::symlink(&leak, outer.join("figs/link.png")).unwrap();
        let now = crate::session_view::now_ms();
        let window = Some((now - 1000, now + 1000));
        let candidates = [
            ("figs/a.png", false),
            (".venv/x.png", false),
            ("node_modules/p/y.png", true),
            ("figs/link.png", false),
        ];
        // Under the root, in a Claude Code worktree.
        assert_eq!(
            confirm_outputs("ws-wt-in", job(&root, &inner, &candidates), window).await,
            [".claude/worktrees/feat/figs/a.png"]
        );
        // Outside the root, in a managed worktree: absolute.
        let real_outer = chimaera_core::paths::canonicalize(&outer).unwrap();
        assert_eq!(
            confirm_outputs("ws-wt-out", job(&root, &outer, &candidates), window).await,
            [chimaera_core::paths::wire_path(
                &real_outer.join("figs/a.png")
            )]
        );
        // Lexically too, for an edit file in each.
        let edit = [("figs/a.png", true), (".venv/x.png", true)];
        assert_eq!(
            lexical_outputs(&job(&root, &inner, &edit)).outputs,
            [".claude/worktrees/feat/figs/a.png"]
        );
        assert_eq!(
            lexical_outputs(&job(&root, &outer, &edit)).outputs,
            [chimaera_core::paths::wire_path(&outer.join("figs/a.png"))]
        );
        // A chat at the root does not list what lies in its `.claude`.
        assert!(confirm_outputs(
            "ws-wt-root",
            job(
                &root,
                &root,
                &[(".claude/worktrees/feat/figs/a.png", false)]
            ),
            window
        )
        .await
        .is_empty());
        std::fs::remove_dir_all(&base).ok();
    }

    /// The session's folder adds a base only when it is under the root or
    /// a folder short of home and the filesystem root: a chat at `/` or at
    /// the home directory (or an ancestor of it) lists nothing outside the
    /// workspace.
    #[test]
    fn a_broad_session_folder_adds_no_base() {
        let root = Path::new("/home/u/proj");
        let home = Some(Path::new("/home/u"));
        assert_eq!(
            cwd_base(root, Path::new("/home/u/proj/wt"), home),
            Some(Path::new("/home/u/proj/wt"))
        );
        assert_eq!(
            cwd_base(root, Path::new("/scratch/wt/proj-feat"), home),
            Some(Path::new("/scratch/wt/proj-feat"))
        );
        for broad in ["/", "/home/u", "/home"] {
            assert_eq!(cwd_base(root, Path::new(broad), home), None, "{broad}");
        }
        // Placed with it: nothing outside the root comes in.
        let out = Path::new("/home/u/Downloads/plot.png");
        assert_eq!(
            place_output(out, root, cwd_base(root, Path::new("/home/u"), home)),
            None
        );
        assert_eq!(
            place_output(out, root, cwd_base(root, Path::new("/"), home)),
            None
        );
        assert_eq!(
            place_output(
                Path::new("/home/u/proj/figs/a.png"),
                root,
                cwd_base(root, Path::new("/"), home)
            ),
            Some("figs/a.png".to_string())
        );
    }

    /// Both embed forms, as the chat reads them: a title and a fragment come
    /// off, a `<…>` target keeps its spaces, `%20` decodes, code spans and
    /// URLs are not embeds.
    #[test]
    fn prose_embeds_read_markdown_and_wiki_forms() {
        let text = "Here it is:\n\n![UMAP after Harmony](figs/umap.png \"the title\")\n\
                    and ![](<my plots/a b.png>), page two ![p](report.pdf#page=2),\n\
                    ![[figs/wiki.png|From the vault]] ![[figs/bare.png]] ![](figs/my%20plot.png)\n\
                    not `![c](figs/code.png)` nor\n```\n![f](figs/fenced.png)\n```\n\
                    ![remote](https://example.org/x.png) ![no link] [x](y.png)";
        let got = prose_embeds(text);
        let want: Vec<(String, Option<String>)> = [
            ("figs/umap.png", Some("UMAP after Harmony")),
            ("my plots/a b.png", None),
            ("report.pdf", Some("p")),
            ("figs/wiki.png", Some("From the vault")),
            ("figs/bare.png", None),
            ("figs/my plot.png", None),
        ]
        .iter()
        .map(|(p, c)| (p.to_string(), c.map(str::to_string)))
        .collect();
        assert_eq!(got, want);
    }

    /// A caption is one clean line of at most 120 characters, and none when
    /// it is empty or only the file's name.
    #[test]
    fn shown_captions_are_cleaned_and_cut() {
        let path = "figs/umap.png";
        assert_eq!(
            clean_caption(Some("  UMAP\nafter\t\tHarmony\u{7}\u{202E} "), path).as_deref(),
            Some("UMAP after Harmony")
        );
        let long = "word ".repeat(40);
        let cut = clean_caption(Some(&long), path).unwrap();
        assert!(
            cut.chars().count() <= 120 && cut.starts_with("word word"),
            "{cut}"
        );
        for repeat in ["umap.png", "UMAP", "  ", "\u{200B}"] {
            assert_eq!(clean_caption(Some(repeat), path), None, "{repeat:?}");
        }
        assert_eq!(clean_caption(None, path), None);
    }

    /// `shown` lists only embeds of confirmed outputs, under the name the
    /// outputs use, in embed order, once each; an embedded file needs no
    /// fresh mtime (the answer chose to show it), a missing one stays out.
    #[tokio::test]
    async fn shown_names_the_outputs_the_answer_embedded() {
        let root = scratch("outputs-shown");
        let cwd = root.join("analysis");
        touch(&cwd.join("figs/umap.png"), 0);
        touch(&cwd.join("figs/qc.png"), 0);
        touch(&cwd.join("figs/old.png"), 3600);
        let now = crate::session_view::now_ms();
        let mut job = job(
            &root,
            &cwd,
            &[
                ("figs/qc.png", false),
                ("figs/umap.png", false),
                ("figs/old.png", false),
            ],
        );
        job.embeds = prose_embeds(
            "![QC per sample](figs/qc.png) ![Old](figs/old.png) ![[figs/umap.png|UMAP after Harmony]]\n\
             ![again](./figs/qc.png#top) ![](figs/missing.png)",
        );
        let confirmed = confirm("ws-shown", job, Some((now - 1000, now + 1000))).await;
        assert_eq!(
            confirmed.outputs,
            [
                "analysis/figs/qc.png",
                "analysis/figs/old.png",
                "analysis/figs/umap.png"
            ]
        );
        assert_eq!(
            confirmed.shown,
            [
                timeline::Shown {
                    path: "analysis/figs/qc.png".into(),
                    caption: Some("QC per sample".into()),
                },
                timeline::Shown {
                    path: "analysis/figs/old.png".into(),
                    caption: None,
                },
                timeline::Shown {
                    path: "analysis/figs/umap.png".into(),
                    caption: Some("UMAP after Harmony".into()),
                },
            ]
        );
        std::fs::remove_dir_all(&root).ok();
    }

    /// A turn that edits more viewable files than the outputs cap and then
    /// embeds a figure still shows the figure: the dashboard tiles only what
    /// an answer showed. With the stat batch and on the lexical fallback.
    #[tokio::test]
    async fn an_embedded_figure_survives_the_outputs_cap() {
        let root = scratch("outputs-shown-cap");
        let mut candidates: Vec<(String, bool)> = (0..timeline::OUTPUTS_MAX + 3)
            .map(|i| (format!("docs/page{i}.md"), true))
            .collect();
        for (doc, _) in &candidates {
            touch(&root.join(doc), 0);
        }
        touch(&root.join("plot.png"), 0);
        candidates.push(("plot.png".into(), true));
        let as_refs: Vec<(&str, bool)> = candidates.iter().map(|(p, e)| (p.as_str(), *e)).collect();
        let now = crate::session_view::now_ms();
        let shown = [timeline::Shown {
            path: "plot.png".into(),
            caption: Some("Accuracy by epoch".into()),
        }];
        for window in [Some((now - 1000, now + 1000)), None] {
            let mut job = job(&root, &root, &as_refs);
            job.embeds = prose_embeds("Done.\n\n![Accuracy by epoch](plot.png)");
            let confirmed = confirm("ws-shown-cap", job, window).await;
            assert_eq!(confirmed.shown, shown, "{window:?}");
            assert_eq!(confirmed.outputs.len(), timeline::OUTPUTS_MAX);
            assert_eq!(confirmed.outputs[0], "plot.png");
        }
        std::fs::remove_dir_all(&root).ok();
    }

    /// A figure the answer embedded under the workspace root shows whenever
    /// it was written (a Bash command made it, or an earlier turn) and
    /// whatever the turn's tools were — on the stat batch. Every path check
    /// still holds there: an embed outside the workspace, through a symlink
    /// out of it, under a hidden folder or `node_modules`, or not a viewable
    /// kind is refused.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_embedded_file_shows_whenever_it_was_written() {
        let base = scratch("outputs-embed-old");
        let root = base.join("proj");
        touch(&root.join("figs/made_by_bash.png"), 3600);
        touch(&root.join(".cache/hidden.png"), 0);
        touch(&root.join("node_modules/p/logo.png"), 0);
        touch(&root.join("notes.bin"), 0);
        touch(&base.join("outside/leak.png"), 0);
        std::os::unix::fs::symlink(base.join("outside/leak.png"), root.join("link.png")).unwrap();
        let now = crate::session_view::now_ms();
        let mut with_window = job(&root, &root, &[]);
        with_window.embeds = prose_embeds(
            "Here it is: ![Loss](figs/made_by_bash.png)\n\
             ![x](../outside/leak.png) ![y](link.png) ![z](.cache/hidden.png)\n\
             ![w](node_modules/p/logo.png) ![v](notes.bin) ![u](/etc/passwd.png)",
        );
        let confirmed = confirm("ws-embed-old", with_window, Some((now - 1000, now + 1000))).await;
        assert_eq!(confirmed.outputs, ["figs/made_by_bash.png"]);
        assert_eq!(
            confirmed.shown,
            [timeline::Shown {
                path: "figs/made_by_bash.png".into(),
                caption: Some("Loss".into()),
            }]
        );
        std::fs::remove_dir_all(&base).ok();
    }

    /// The lexical fallback (no window, a backlog, a batch still out) lists
    /// an embed only when an edit tool also wrote it: by name alone a
    /// symlink out of the workspace would pass, and nothing downstream
    /// re-checks it (the dashboard resolves from `/` and follows links).
    #[cfg(unix)]
    #[tokio::test]
    async fn the_lexical_fallback_never_lists_an_embed_no_tool_wrote() {
        let base = scratch("outputs-embed-lexical");
        let root = base.join("proj");
        touch(&base.join("private/secret.pdf"), 3600);
        std::fs::create_dir_all(&root).unwrap();
        std::os::unix::fs::symlink(base.join("private/secret.pdf"), root.join("report.pdf"))
            .unwrap();
        touch(&root.join("figs/old.png"), 3600);
        touch(&root.join("figs/edited.png"), 0);
        let mut lexical = job(&root, &root, &[("figs/edited.png", true)]);
        lexical.embeds =
            prose_embeds("![r](report.pdf) ![o](figs/old.png) ![Edited plot](figs/edited.png)");
        let confirmed = confirm("ws-embed-lexical", lexical, None).await;
        assert_eq!(confirmed.outputs, ["figs/edited.png"]);
        assert_eq!(
            confirmed.shown,
            [timeline::Shown {
                path: "figs/edited.png".into(),
                caption: Some("Edited plot".into()),
            }]
        );
        std::fs::remove_dir_all(&base).ok();
    }

    /// An embed reached only through the session's folder (a chat started
    /// in `~/dev`, which holds other projects) keeps the written-this-turn
    /// check unless an edit tool wrote it; under the root any age shows.
    #[tokio::test]
    async fn an_embed_outside_the_root_must_be_fresh() {
        let base = scratch("outputs-embed-cwd");
        let root = base.join("dev/proj");
        let cwd = base.join("dev");
        touch(&cwd.join("other/old.png"), 3600);
        touch(&cwd.join("other/new.png"), 0);
        touch(&cwd.join("other/edited_old.png"), 3600);
        touch(&root.join("figs/old.png"), 3600);
        let mut with_window = job(&root, &cwd, &[("other/edited_old.png", true)]);
        with_window.embeds = prose_embeds(
            "![a](other/old.png) ![b](other/new.png) ![c](other/edited_old.png) ![d](proj/figs/old.png)",
        );
        let now = crate::session_view::now_ms();
        let confirmed = confirm("ws-embed-cwd", with_window, Some((now - 1000, now + 1000))).await;
        assert_eq!(
            confirmed.outputs,
            ["other/new.png", "other/edited_old.png", "figs/old.png"].map(|p| {
                if p.starts_with("other/") {
                    chimaera_core::paths::wire_path(
                        &chimaera_core::paths::canonicalize(&cwd.join(p)).unwrap(),
                    )
                } else {
                    p.to_string()
                }
            })
        );
        std::fs::remove_dir_all(&base).ok();
    }

    /// `shown` rides an episode's evidence only when there is some; a
    /// caption-less entry has no `caption` key.
    #[test]
    fn evidence_shown_is_additive_on_the_wire() {
        let ev = Evidence {
            files: Vec::new(),
            files_n: 0,
            tools: 2,
            recorded: None,
            outputs: vec!["figures/umap.png".into(), "report.html".into()],
            shown: vec![
                timeline::Shown {
                    path: "figures/umap.png".into(),
                    caption: Some("UMAP after Harmony integration".into()),
                },
                timeline::Shown {
                    path: "report.html".into(),
                    caption: None,
                },
            ],
        };
        assert_eq!(
            serde_json::to_value(&ev).unwrap(),
            serde_json::json!({"files_n": 0, "tools": 2,
            "outputs": ["figures/umap.png", "report.html"],
            "shown": [
                {"path": "figures/umap.png", "caption": "UMAP after Harmony integration"},
                {"path": "report.html"}
            ]})
        );
        let old: Evidence = serde_json::from_str(r#"{"files_n":0,"tools":0}"#).unwrap();
        assert!(old.shown.is_empty());
    }

    /// `outputs` rides an episode's evidence only when there are some.
    #[test]
    fn evidence_outputs_are_additive_on_the_wire() {
        let mut ev = Evidence {
            files: vec!["qc.R".into()],
            files_n: 1,
            tools: 3,
            recorded: None,
            outputs: Vec::new(),
            shown: Vec::new(),
        };
        assert!(serde_json::to_value(&ev).unwrap().get("outputs").is_none());
        ev.outputs = vec!["figs/umap.png".into(), "report.html".into()];
        assert_eq!(
            serde_json::to_value(&ev).unwrap(),
            serde_json::json!({"files": ["qc.R"], "files_n": 1, "tools": 3,
                "outputs": ["figs/umap.png", "report.html"]})
        );
        let old: Evidence = serde_json::from_str(r#"{"files_n":0,"tools":0}"#).unwrap();
        assert!(old.outputs.is_empty());
    }

    /// A chat turn collects its edit tools' artifact files (all of them, not
    /// the first ten) and the paths its commands, their output and its
    /// final prose mention, in order; a hooks turn its edit files only.
    #[test]
    fn a_turn_collects_output_candidates_in_order() {
        let mut eps = ChatEpisodes::default();
        let s = "s-out";
        eps.observe(s, 1, &user("plot it", Some("u"), false));
        eps.observe(s, 2, &started());
        eps.observe(
            s,
            3,
            &AgentEvent::ToolCall {
                id: "b1".into(),
                kind: ToolKind::Execute,
                title: "Bash".into(),
                locations: Vec::new(),
                status: ToolStatus::InProgress,
                cross_turn: false,
                command: Some("Rscript plot.R --out figs/umap.png".into()),
            },
        );
        eps.observe(
            s,
            4,
            &AgentEvent::ToolCallUpdate {
                id: "b1".into(),
                status: ToolStatus::Completed,
                content: Some(ToolContent::Output {
                    text: "wrote tables/de.tsv".into(),
                    truncated: false,
                }),
            },
        );
        for i in 0..12 {
            eps.observe(
                s,
                5,
                &edit(
                    &format!("e{i}"),
                    &format!("/w/src{i}.R"),
                    ToolStatus::Completed,
                ),
            );
        }
        eps.observe(
            s,
            6,
            &edit("e-doc", "/w/report.html", ToolStatus::Completed),
        );
        eps.observe(s, 7, &chunk("Done: see figs/umap.png and notes.md."));
        let d = eps.observe(s, 8, &completed()).expect("closed");
        assert_eq!(
            d.outputs,
            [
                ("figs/umap.png".to_string(), false),
                ("tables/de.tsv".to_string(), false),
                ("/w/report.html".to_string(), true),
                ("notes.md".to_string(), false),
            ]
        );

        let mut tui = TuiEpisodes::default();
        tui.prompt("t", 1, "plot");
        tui.tool("t", Some("/w/fig.png"));
        tui.tool("t", Some("/w/plot.R"));
        let d = tui
            .stop("t", 2, "finished", Some("Saved other.png"))
            .unwrap();
        assert_eq!(d.outputs, [("/w/fig.png".to_string(), true)]);
    }

    #[test]
    fn a_claude_turn_keeps_the_prompt_final_prose_and_written_files_only() {
        let mut eps = ChatEpisodes::default();
        let s = "s1";
        assert!(eps
            .observe(s, 1, &user("fix QC", Some("u1"), false))
            .is_none());
        eps.observe(s, 2, &started());
        eps.observe(s, 3, &chunk("Let me look at the filter."));
        eps.observe(s, 4, &edit("e1", "/w/qc.R", ToolStatus::InProgress));
        eps.observe(s, 5, &edit("e2", "/w/denied.R", ToolStatus::InProgress));
        eps.observe(s, 6, &done("e1", ToolStatus::Completed));
        eps.observe(s, 7, &done("e2", ToolStatus::Failed));
        eps.observe(s, 8, &chunk("Done! Per-sample MAD thresholds now."));
        let d = eps.observe(s, 9, &completed()).expect("closed");
        assert_eq!(d.prompt.as_deref(), Some("fix QC"));
        assert_eq!(d.text, "Done! Per-sample MAD thresholds now.");
        assert_eq!(d.files, vec!["/w/qc.R".to_string()]);
        assert_eq!(d.tools, 2);
        assert_eq!((d.start_ts, d.end_ts, d.end), (2, 9, "finished"));
    }

    #[test]
    fn a_re_emitted_call_counts_once() {
        let mut eps = ChatEpisodes::default();
        eps.observe("a", 1, &user("notify", Some("u"), false));
        eps.observe("a", 2, &started());
        let call = |title: &str| AgentEvent::ToolCall {
            id: "m1".into(),
            kind: ToolKind::Other,
            title: title.into(),
            locations: Vec::new(),
            status: ToolStatus::InProgress,
            cross_turn: false,
            command: None,
        };
        eps.observe("a", 3, &call("MCP: tool"));
        eps.observe("a", 4, &call("chimaera: notify"));
        eps.observe("a", 5, &done("m1", ToolStatus::Completed));
        let d = eps.observe("a", 6, &completed()).expect("closed");
        assert_eq!(d.tools, 1);
    }

    #[test]
    fn codex_message_before_a_late_turn_start_still_titles_the_turn() {
        let mut eps = ChatEpisodes::default();
        eps.observe("c", 1, &user("re-run DE", Some("m"), false));
        eps.observe("c", 5, &started());
        eps.observe("c", 6, &chunk("Re-ran it."));
        let d = eps.observe("c", 7, &completed()).unwrap();
        assert_eq!(d.prompt.as_deref(), Some("re-run DE"));
    }

    #[test]
    fn queued_follow_ups_title_the_next_turn_and_feedback_is_ignored() {
        let mut eps = ChatEpisodes::default();
        let s = "q";
        eps.observe(s, 1, &user("first", Some("a"), false));
        eps.observe(s, 2, &started());
        eps.observe(s, 3, &user("deny feedback", None, false));
        eps.observe(s, 4, &user("second", Some("b"), true));
        eps.observe(s, 5, &user("third", Some("c"), true));
        eps.observe(
            s,
            6,
            &AgentEvent::UserMessageUpdate {
                id: "c".into(),
                state: UserMessageState::Cancelled,
            },
        );
        let first = eps.observe(s, 7, &completed()).unwrap();
        assert_eq!(first.prompt.as_deref(), Some("first"));
        eps.observe(
            s,
            8,
            &AgentEvent::UserMessageUpdate {
                id: "b".into(),
                state: UserMessageState::Sent,
            },
        );
        eps.observe(s, 9, &started());
        eps.observe(s, 10, &chunk("ok"));
        let second = eps.observe(s, 11, &completed()).unwrap();
        assert_eq!(second.prompt.as_deref(), Some("second"));
    }

    #[test]
    fn a_message_read_mid_turn_does_not_title_the_next_turn() {
        let mut eps = ChatEpisodes::default();
        let s = "m";
        eps.observe(s, 1, &user("first", Some("a"), false));
        eps.observe(s, 2, &started());
        eps.observe(s, 3, &user("also this", Some("b"), true));
        // Read at the agent's next step, inside the running turn.
        eps.observe(
            s,
            4,
            &AgentEvent::UserMessageUpdate {
                id: "b".into(),
                state: UserMessageState::Sent,
            },
        );
        let first = eps.observe(s, 5, &completed()).unwrap();
        assert_eq!(first.prompt.as_deref(), Some("first"));
        eps.observe(s, 6, &user("next", Some("c"), false));
        eps.observe(s, 7, &started());
        eps.observe(s, 8, &chunk("ok"));
        let next = eps.observe(s, 9, &completed()).unwrap();
        assert_eq!(next.prompt.as_deref(), Some("next"));
    }

    #[test]
    fn a_lost_turn_end_closes_as_unknown_instead_of_merging() {
        let mut eps = ChatEpisodes::default();
        eps.observe("x", 1, &user("one", Some("1"), false));
        eps.observe("x", 2, &started());
        eps.observe("x", 3, &chunk("partial"));
        eps.observe("x", 4, &user("two", Some("2"), false));
        let lost = eps.observe("x", 5, &started()).expect("old turn closed");
        assert_eq!((lost.prompt.as_deref(), lost.end), (Some("one"), "unknown"));
    }

    #[test]
    fn superseded_prose_is_dropped_and_empty_turns_are_not_history() {
        let mut eps = ChatEpisodes::default();
        eps.observe("r", 1, &started());
        eps.observe("r", 2, &chunk("withdrawn"));
        eps.observe("r", 3, &AgentEvent::MessagesSuperseded);
        assert!(eps.observe("r", 4, &completed()).is_none(), "nothing left");
        eps.observe("r", 5, &started());
        eps.observe("r", 6, &chunk("kept"));
        assert!(eps.flush("r", 7).is_some_and(|d| d.end == "exited"));
    }

    #[test]
    fn a_turn_that_waits_on_its_schedule_is_recorded_when_it_answered() {
        let mut eps = ChatEpisodes::default();
        let waiting = |waiting| AgentEvent::TurnWaiting {
            turn_id: "t".into(),
            waiting,
        };
        eps.observe("w", 1, &user("watch it", Some("w"), false));
        eps.observe("w", 2, &started());
        let d = eps.observe("w", 10, &waiting(true)).expect("recorded");
        assert_eq!((d.start_ts, d.end_ts, d.end), (2, 10, "finished"));
        // Its real end, two hours on, adds nothing.
        let done = AgentEvent::TurnCompleted {
            turn_id: "t".into(),
            usage: Default::default(),
        };
        assert!(eps.observe("w", 7_200_000, &done).is_none());
        // Nor does a wait taken back with nothing after it.
        eps.observe("w", 7_200_001, &started());
        eps.observe("w", 7_200_002, &waiting(true));
        eps.observe("w", 7_200_003, &waiting(false));
        assert!(eps.observe("w", 7_200_004, &done).is_none());
    }

    #[test]
    fn interrupted_and_failed_turns_say_so() {
        let mut eps = ChatEpisodes::default();
        eps.observe("i", 1, &user("go", Some("g"), false));
        eps.observe("i", 2, &started());
        let d = eps
            .observe(
                "i",
                3,
                &AgentEvent::TurnAborted {
                    turn_id: "t".into(),
                    reason: "stop".into(),
                    interrupted: true,
                },
            )
            .unwrap();
        assert_eq!(d.end, "interrupted");
    }

    #[test]
    fn tui_hooks_fold_prompt_files_and_final_text() {
        let mut tui = TuiEpisodes::default();
        assert!(tui.prompt("p", 1, "draft legends").is_none());
        tui.tool("p", Some("/w/fig2.md"));
        tui.tool("p", None);
        let d = tui
            .stop("p", 9, "finished", Some("Drafted all six legends."))
            .unwrap();
        assert_eq!(d.prompt.as_deref(), Some("draft legends"));
        assert_eq!(d.files, vec!["/w/fig2.md".to_string()]);
        assert_eq!(d.tools, 2);
        assert!(
            tui.stop("p", 10, "finished", None).is_none(),
            "no open turn"
        );
    }

    fn meta(cmd: &str, exit: Option<i32>, secs: u64) -> chimaera_pty::CommandMeta {
        chimaera_pty::CommandMeta {
            seq: 1,
            command: Some(cmd.into()),
            source: chimaera_pty::CommandSource::User,
            exit_code: exit,
            started_at_ms: 1_000,
            ended_at_ms: 1_000 + secs * 1000,
        }
    }

    #[test]
    fn only_notable_commands_become_history() {
        assert!(command_is_notable(&meta(
            "snakemake -j 32 de_all",
            Some(1),
            7980
        )));
        assert!(
            !command_is_notable(&meta("make", Some(2), 3)),
            "quick failure"
        );
        assert!(
            command_is_notable(&meta("Rscript de.R", Some(0), 300)),
            "long success"
        );
        assert!(!command_is_notable(&meta("ls", Some(0), 1)));
        assert!(
            !command_is_notable(&meta("sleep 999", Some(130), 999)),
            "Ctrl-C"
        );
        assert!(!command_is_notable(&meta("vim notes.md", Some(0), 900)));
        assert!(!command_is_notable(&meta("ssh cluster", Some(255), 3600)));
        assert!(
            !command_is_notable(&meta("python3", Some(0), 600)),
            "a REPL"
        );
        assert!(command_is_notable(&meta("python3 train.py", Some(0), 600)));
        assert!(!command_is_notable(&meta("srun --pty bash", Some(0), 3600)));
        assert!(!command_is_notable(&meta("FOO=1 htop", Some(0), 600)));
    }

    #[test]
    fn windows_shells_and_repls_are_sessions_not_work() {
        for cmd in [
            "pwsh",
            "powershell -NoLogo",
            "cmd",
            "CMD.EXE",
            "wsl",
            "wsl -d Ubuntu --cd ~",
            "py",
            "python.exe",
            "Python.exe",
            r"C:\Python312\python.exe",
            r#"& "C:\Program Files\nodejs\node.exe""#,
            r"C:\tools\vim.exe notes.md",
            "ssh.exe cluster",
        ] {
            assert!(!command_is_notable(&meta(cmd, Some(0), 900)), "{cmd}");
        }
        for cmd in [
            "cmd /c build.bat",
            "pwsh -File build.ps1",
            "powershell -Command Invoke-Build",
            "wsl -e make",
            "wsl make test",
            "python.exe train.py",
            r#"& "C:\Program Files\nodejs\node.exe" server.js"#,
            "py -3 train.py",
        ] {
            assert!(command_is_notable(&meta(cmd, Some(0), 900)), "{cmd}");
        }
        // A POSIX name keeps its case: `r` is not R's REPL.
        assert!(command_is_notable(&meta("r", Some(0), 900)));
    }

    #[test]
    fn secrets_are_masked_before_persisting() {
        assert_eq!(
            redact_command("export GITHUB_TOKEN=ghp_abc123 && make"),
            "export GITHUB_TOKEN=••• && make"
        );
        assert_eq!(
            redact_command("curl -H 'Authorization: Bearer xyz' https://api"),
            "curl -H 'Authorization: Bearer ••• https://api"
        );
        assert_eq!(
            redact_command("curl -H \"Authorization: s3cr3t\" x"),
            "curl -H \"Authorization: ••• x"
        );
        assert_eq!(
            redact_command("mysql -u me -p hunter2"),
            "mysql -u me -p •••"
        );
        assert_eq!(
            redact_command("tool --api-key=k1 run"),
            "tool --api-key=••• run"
        );
        assert_eq!(redact_command("snakemake -j 32"), "snakemake -j 32");
        assert_eq!(
            redact_command("curl -u me:hunter2 https://x"),
            "curl -u me:••• https://x"
        );
        assert_eq!(
            redact_command("curl --user=me:hunter2 x"),
            "curl --user=me:••• x"
        );
        assert_eq!(redact_command("squeue -u martin"), "squeue -u martin");
        assert_eq!(redact_command("mysql -phunter2 db"), "mysql -p••• db");
        assert_eq!(redact_command("mkdir -pv out"), "mkdir -pv out");
        assert_eq!(
            redact_command("git clone https://me:tok@github.com/o/r"),
            "git clone https://me:•••@github.com/o/r"
        );
        assert_eq!(
            redact_command("git push https://ghp_abc@github.com/o/r"),
            "git push https://•••@github.com/o/r"
        );
        assert_eq!(
            redact_command("open https://example.com/a@b"),
            "open https://example.com/a@b"
        );
    }

    #[test]
    fn relative_paths_are_workspace_relative_when_inside() {
        assert_eq!(relative_to(Some(Path::new("/w")), "/w/a/b.rs"), "a/b.rs");
        assert_eq!(
            relative_to(Some(Path::new("/w")), "/elsewhere/c"),
            "/elsewhere/c"
        );
    }

    #[test]
    fn only_project_roots_keep_the_job_poll_alive() {
        let home = Some(Path::new("/home/u"));
        assert!(is_project_root(Path::new("/home/u/proj"), home));
        assert!(is_project_root(Path::new("/scratch/u/proj"), home));
        assert!(!is_project_root(Path::new("/home/u"), home));
        assert!(!is_project_root(Path::new("/home"), home));
        assert!(!is_project_root(Path::new("/"), home));
        assert!(is_project_root(Path::new("/home/u"), None));
    }
}
