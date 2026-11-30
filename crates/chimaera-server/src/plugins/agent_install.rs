//! Agent-plugin installs and updates in the background: the same
//! `install-agent.sh`, arguments, login shell, Environment prelude and git
//! directory as the terminal path (`install_requirement`), run as a bounded
//! `operation` per agent instead of a PTY session. Nothing opens: the card
//! shows progress on its own control and the captured output only when the
//! run failed.
//!
//! Windows learn about a job from the agent-plugins report they already
//! refetch on the `agent_plugins` epoch (`installs`, merged in at response
//! time, never cached with a probe answer): a start and an acknowledgement
//! advance the epoch without touching the probe cache, a completion clears
//! the cache and advances it, as the terminal path's completion marker does.
//! The agent's own report stays the truth for "installed": a clean exit is
//! "done" whether or not the plugin shows up there.
use std::{path::PathBuf, sync::Arc, time::Duration};

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Serialize;
use serde_json::{json, Value};

use crate::{
    agents::AgentKind,
    operation::{self, CancelRefused, Exit, OutputEnd, Phase, Run, Stdin},
    AppState,
};

/// A marketplace clone on a slow host, then the install itself.
const DEADLINE: Duration = Duration::from_secs(5 * 60);
/// A finished job is listed this long unless acknowledged or replaced.
const KEEP_FINISHED_MS: u64 = 30 * 60 * 1000;
/// How much of a failed run's output the report carries (the tail). The
/// engine keeps `operation::OUTPUT_LIMIT`; a card needs the cause, not that.
const OUTPUT_TAIL: usize = 16 * 1024;
/// After the script exits, how long a helper still holding its pipes gets to
/// land what they hold: the verdict is the exit status, never the pipes.
const PIPE_GRACE: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Debug)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Mode {
    Install,
    Update,
}

/// One background install or update: the engine's record. Its wire form is
/// [`Job::wire`] (the engine's `Serialize` is never sent as is).
#[derive(Clone, Serialize)]
pub(crate) struct Job {
    id: String,
    #[serde(skip)]
    agent: AgentKind,
    /// The Chimaera plugin whose manifest declares the agent plugin.
    plugin: String,
    workspace_id: String,
    agent_plugin_id: String,
    mode: Mode,
    phase: Phase,
    message: String,
    output: String,
    truncated: bool,
    exit_status: Option<i32>,
    started_ms: u64,
    ended_ms: Option<u64>,
    acknowledged: bool,
}

impl operation::Progress for Job {
    fn id(&self) -> &str {
        &self.id
    }
    fn phase(&self) -> Phase {
        self.phase
    }
    fn set_phase(&mut self, phase: Phase) {
        self.phase = phase;
    }
    fn set_message(&mut self, message: &str) {
        self.message = message.into();
    }
    fn on_output(&mut self, _stream: operation::Stream, bytes: &[u8]) {
        // Plain text: the CLI's colours, titles and cursor moves go.
        let text = operation::strip_controls(&String::from_utf8_lossy(bytes));
        if operation::append_capped(&mut self.output, &text) {
            self.truncated = true;
        }
    }
}

impl Job {
    /// The wire form: `phase` in the card's words, and the output only for
    /// a failure (its tail).
    pub(crate) fn wire(&self) -> Value {
        let phase = match self.phase {
            Phase::Running | Phase::Cancelling => "running",
            Phase::Succeeded => "done",
            Phase::Failed => "failed",
            Phase::Cancelled => "cancelled",
        };
        let (output, truncated) = if self.phase == Phase::Failed {
            let (tail, cut) = tail(&self.output, OUTPUT_TAIL);
            (Some(tail.trim_end().to_string()), cut || self.truncated)
        } else {
            (None, false)
        };
        json!({
            "id": self.id,
            "agent": self.agent.as_str(),
            "plugin": self.plugin,
            "workspace_id": self.workspace_id,
            "agent_plugin_id": self.agent_plugin_id,
            "mode": self.mode,
            "phase": phase,
            "message": self.message,
            "output": output,
            "truncated": truncated,
            "exit_status": self.exit_status,
            "started_ms": self.started_ms,
            "ended_ms": self.ended_ms,
        })
    }
    fn same_request(&self, plugin: &str, agent_plugin_id: &str, mode: Mode) -> bool {
        self.plugin == plugin && self.agent_plugin_id == agent_plugin_id && self.mode == mode
    }
    /// Listed in the report: running, or finished, unacknowledged and recent.
    fn listed(&self, now_ms: u64) -> bool {
        use operation::Progress as _;
        self.running()
            || (!self.acknowledged
                && self
                    .ended_ms
                    .is_none_or(|end| now_ms.saturating_sub(end) < KEEP_FINISHED_MS))
    }
}

/// The last `limit` bytes of `text`, cut on a char boundary; true when cut.
fn tail(text: &str, limit: usize) -> (&str, bool) {
    if text.len() <= limit {
        return (text, false);
    }
    let mut cut = text.len() - limit;
    while !text.is_char_boundary(cut) {
        cut += 1;
    }
    (&text[cut..], true)
}

/// Every agent's background install: at most one per agent (the engine's
/// keying), the last one kept until acknowledged, replaced or expired.
#[derive(Default)]
pub(crate) struct Installs {
    ops: operation::Operations<Job>,
    /// Tests only: a shorter deadline than [`DEADLINE`].
    #[cfg(test)]
    deadline: std::sync::Mutex<Option<Duration>>,
}

impl Installs {
    fn deadline(&self) -> Duration {
        #[cfg(test)]
        if let Some(d) = *crate::lock(&self.deadline) {
            return d;
        }
        DEADLINE
    }
    #[cfg(all(test, unix))]
    pub(crate) fn set_deadline_for_tests(&self, deadline: Duration) {
        *crate::lock(&self.deadline) = Some(deadline);
    }
}

/// The jobs the agent-plugins report carries (`installs`), oldest first.
pub(crate) fn report(state: &AppState) -> Vec<Value> {
    let now = crate::timeline::now_ms();
    let mut jobs: Vec<Job> = AgentKind::ALL
        .iter()
        .filter_map(|k| state.agent_plugin_installs.ops.snapshot(*k))
        .filter(|j| j.listed(now))
        .collect();
    jobs.sort_by_key(|j| j.started_ms);
    jobs.iter().map(Job::wire).collect()
}

/// Tell every window the jobs changed without forgetting any probe answer:
/// their refetch is a cache hit plus the merged jobs.
fn announce(state: &AppState) {
    state.probes.announce();
    state.changes.notify_waiters();
}

fn busy(kind: AgentKind) -> Response {
    operation::error(
        StatusCode::CONFLICT,
        &format!(
            "{} is already installing a plugin. Try again when it finishes.",
            kind.product_name()
        ),
    )
}

/// Before any preparation: a running job for this agent is joined when it
/// is the same request, else refused. None lets the route go on.
pub(crate) fn join_or_refuse(
    state: &AppState,
    kind: AgentKind,
    plugin: &str,
    agent_plugin_id: &str,
    update: bool,
) -> Option<Response> {
    use operation::Progress as _;
    let mode = if update { Mode::Update } else { Mode::Install };
    let job = state
        .agent_plugin_installs
        .ops
        .snapshot(kind)
        .filter(|j| j.running())?;
    Some(if job.same_request(plugin, agent_plugin_id, mode) {
        Json(json!({"job": job.wire()})).into_response()
    } else {
        busy(kind)
    })
}

/// Everything the terminal path would hand its PTY, prepared by the route.
pub(crate) struct Start {
    pub(crate) kind: AgentKind,
    pub(crate) plugin: String,
    pub(crate) workspace_id: String,
    pub(crate) agent_plugin_id: String,
    pub(crate) update: bool,
    pub(crate) cwd: PathBuf,
    /// The login-shell-wrapped argv of `install-agent.sh`.
    pub(crate) argv: Vec<String>,
    pub(crate) env: Vec<(String, String)>,
    pub(crate) env_remove: Vec<String>,
    /// The script's completion marker and the per-run prelude: removed
    /// when the run ends.
    pub(crate) completion: PathBuf,
    pub(crate) prelude: Option<PathBuf>,
    /// The agent executable's usage lease, held for the run.
    pub(crate) usage: crate::runtime_retention::Usage,
}

/// Start the job (or join/refuse, decided under the engine's lock) and
/// answer `{job}` at once; the run continues on its own task.
pub(crate) async fn start(state: Arc<AppState>, s: Start) -> Response {
    use operation::Progress as _;
    let mode = if s.update {
        Mode::Update
    } else {
        Mode::Install
    };
    let job = Job {
        id: chimaera_core::generate_token(),
        agent: s.kind,
        plugin: s.plugin.clone(),
        workspace_id: s.workspace_id.clone(),
        agent_plugin_id: s.agent_plugin_id.clone(),
        mode,
        phase: Phase::Running,
        message: running_words(s.kind, mode, &s.agent_plugin_id),
        output: String::new(),
        truncated: false,
        exit_status: None,
        started_ms: crate::timeline::now_ms(),
        ended_ms: None,
        acknowledged: false,
    };
    let op = match state.agent_plugin_installs.ops.start(s.kind, job.clone()) {
        Ok(op) => op,
        Err(existing) => {
            cleanup(s.completion, s.prelude).await;
            // A fresh id never matches a finished job: `existing` runs.
            return if existing.same_request(&s.plugin, &s.agent_plugin_id, mode) {
                Json(json!({"job": existing.wire()})).into_response()
            } else {
                busy(s.kind)
            };
        }
    };
    debug_assert!(op.snapshot().running());
    tracing::info!(workspace = %s.workspace_id, plugin = %s.plugin, agent = s.kind.as_str(), ?mode, "agent plugin background install started");
    announce(&state);
    let deadline = state.agent_plugin_installs.deadline();
    let task_state = state.clone();
    tokio::spawn(async move {
        let Start {
            kind,
            cwd,
            argv,
            env,
            env_remove,
            completion,
            prelude,
            usage,
            agent_plugin_id,
            ..
        } = s;
        let exit = op
            .run(Run {
                command: operation::command(&argv, &cwd, env, env_remove),
                stdin: Stdin::Closed,
                deadline,
                output: OutputEnd::Grace(PIPE_GRACE),
            })
            .await;
        let (phase, code, message) = verdict(exit, mode, &deadline);
        drop(usage);
        cleanup(completion, prelude).await;
        // What the terminal path's completion marker does: the agents'
        // answers changed, whatever the outcome. The cache goes BEFORE the
        // job reads finished, so no report pairs "done" with an answer from
        // before the install; the epoch moves again after, so every window
        // reads a report that has both.
        task_state.probes.changed();
        op.update(|j| {
            j.phase = phase;
            j.exit_status = code;
            j.message = message;
            j.ended_ms = Some(crate::timeline::now_ms());
        });
        tracing::info!(agent = kind.as_str(), plugin = %agent_plugin_id, ?phase, "agent plugin background install ended");
        announce(&task_state);
    });
    Json(json!({"job": job.wire()})).into_response()
}

async fn cleanup(completion: PathBuf, prelude: Option<PathBuf>) {
    let _ = tokio::fs::remove_file(completion).await;
    if let Some(prelude) = prelude {
        let _ = tokio::fs::remove_file(prelude).await;
    }
}

fn running_words(kind: AgentKind, mode: Mode, id: &str) -> String {
    let verb = match mode {
        Mode::Install => "Installing",
        Mode::Update => "Updating",
    };
    format!("{verb} {id} for {}…", kind.product_name())
}

fn verdict(exit: Exit, mode: Mode, deadline: &Duration) -> (Phase, Option<i32>, String) {
    let (noun, done) = match mode {
        Mode::Install => (
            "Install",
            "Installed. Start a new agent session to load the plugin.",
        ),
        Mode::Update => (
            "Update",
            "Updated. Start a new agent session to load the new version.",
        ),
    };
    match exit {
        Exit::Exited(Some(0)) => (Phase::Succeeded, Some(0), done.into()),
        Exit::Exited(Some(code)) => (
            Phase::Failed,
            Some(code),
            format!("{noun} failed (exit {code})."),
        ),
        Exit::Exited(None) => (
            Phase::Failed,
            None,
            format!("{noun} failed: the process was stopped by a signal."),
        ),
        Exit::NotStarted => (
            Phase::Cancelled,
            None,
            format!("{noun} cancelled before it started."),
        ),
        Exit::SpawnFailed(err) => (
            Phase::Failed,
            None,
            format!("{noun} could not start: {err}"),
        ),
        Exit::Cancelled(code) => (
            Phase::Cancelled,
            code,
            format!("{noun} cancelled. The agent may have changed some files; check its plugin list before retrying."),
        ),
        Exit::TimedOut(code) => (
            Phase::Failed,
            code,
            format!(
                "{noun} took longer than {} and was stopped. Check the output and the connection, then retry.",
                minutes(deadline)
            ),
        ),
    }
}

fn minutes(d: &Duration) -> String {
    match d.as_secs() {
        s if s >= 120 => format!("{} minutes", s / 60),
        s => format!("{s} seconds"),
    }
}

fn unknown_agent() -> Response {
    operation::error(StatusCode::NOT_FOUND, "Unknown agent.")
}

/// DELETE /agent-plugin-installs/{agent}/{job} — stop a running job (its
/// whole process group). Only that job: an old card never stops a newer one.
pub(crate) async fn cancel(
    State(state): State<Arc<AppState>>,
    Path((agent, job)): Path<(String, String)>,
) -> Response {
    let Some(kind) = operation::kind(&agent) else {
        return unknown_agent();
    };
    match state
        .agent_plugin_installs
        .ops
        .cancel(kind, &job, "Stopping…")
    {
        Ok(j) => {
            announce(&state);
            Json(json!({"job": j.wire()})).into_response()
        }
        Err(CancelRefused::Gone) => {
            operation::error(StatusCode::NOT_FOUND, "This install is no longer listed.")
        }
        Err(CancelRefused::Newer) => operation::error(
            StatusCode::CONFLICT,
            "A newer install has started for this agent.",
        ),
    }
}

/// POST /agent-plugin-installs/{agent}/{job}/ack — the user has seen a
/// finished job: it leaves the report. A running job can't be acknowledged.
pub(crate) async fn acknowledge(
    State(state): State<Arc<AppState>>,
    Path((agent, job)): Path<(String, String)>,
) -> Response {
    use operation::Progress as _;
    let Some(kind) = operation::kind(&agent) else {
        return unknown_agent();
    };
    let Some(op) = state.agent_plugin_installs.ops.get(kind) else {
        return operation::error(StatusCode::NOT_FOUND, "This install is no longer listed.");
    };
    let outcome = op.update(|j| {
        if j.id != job {
            Err(StatusCode::NOT_FOUND)
        } else if j.running() {
            Err(StatusCode::CONFLICT)
        } else {
            let changed = !j.acknowledged;
            j.acknowledged = true;
            Ok(changed)
        }
    });
    match outcome {
        Ok(changed) => {
            if changed {
                announce(&state);
            }
            StatusCode::NO_CONTENT.into_response()
        }
        Err(StatusCode::CONFLICT) => {
            operation::error(StatusCode::CONFLICT, "This install is still running.")
        }
        Err(status) => operation::error(status, "This install is no longer listed."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(phase: Phase, ended_ms: Option<u64>) -> Job {
        Job {
            id: "j".into(),
            agent: AgentKind::Claude,
            plugin: "pptx".into(),
            workspace_id: "w".into(),
            agent_plugin_id: "decks@m".into(),
            mode: Mode::Install,
            phase,
            message: String::new(),
            output: "line\n".repeat(10_000),
            truncated: false,
            exit_status: None,
            started_ms: 0,
            ended_ms,
            acknowledged: false,
        }
    }

    #[test]
    fn output_reaches_the_wire_only_for_a_failure_and_only_its_tail() {
        let failed = job(Phase::Failed, Some(1)).wire();
        assert_eq!(failed["phase"], "failed");
        let out = failed["output"].as_str().unwrap();
        assert!(out.len() <= OUTPUT_TAIL);
        assert_eq!(failed["truncated"], true);
        for phase in [Phase::Running, Phase::Succeeded, Phase::Cancelled] {
            let w = job(phase, Some(1)).wire();
            assert!(w["output"].is_null(), "{phase:?}");
        }
        assert_eq!(job(Phase::Cancelling, None).wire()["phase"], "running");
        assert_eq!(job(Phase::Succeeded, Some(1)).wire()["phase"], "done");
    }

    #[test]
    fn a_finished_job_is_listed_until_acknowledged_or_half_an_hour_old() {
        let now = 10 * KEEP_FINISHED_MS;
        assert!(job(Phase::Running, None).listed(now));
        assert!(job(Phase::Failed, Some(now - 1000)).listed(now));
        assert!(!job(Phase::Failed, Some(now - KEEP_FINISHED_MS)).listed(now));
        let mut seen = job(Phase::Succeeded, Some(now));
        seen.acknowledged = true;
        assert!(!seen.listed(now));
    }

    #[test]
    fn a_timeout_says_how_long_it_waited() {
        let (phase, _, words) = verdict(Exit::TimedOut(None), Mode::Install, &DEADLINE);
        assert_eq!(phase, Phase::Failed);
        assert!(words.contains("5 minutes"), "{words}");
        let (phase, code, _) = verdict(Exit::Exited(Some(0)), Mode::Update, &DEADLINE);
        assert_eq!((phase, code), (Phase::Succeeded, Some(0)));
    }
}
