//! Agent-plugin installs and updates in the background: the same
//! `install-agent.sh`, arguments, login shell, Environment prelude and git
//! directory as the terminal path (`install_requirement`), run as a bounded
//! `operation` per agent instead of a PTY session. Nothing opens: the card
//! shows progress on its own control and the captured output only when the
//! run failed.
//!
//! Windows has no POSIX shell to run that script, so there the job runs the
//! agent's own commands itself ([`Program::Steps`]): the same commands in
//! the same order with the same words between them, one process each (its
//! own Job Object, through `operation`), under the one deadline, a cancel
//! stopping whichever is running. Unix keeps the script: the terminal path
//! needs it anyway, and one login-shell start serves both commands.
//!
//! Windows learn about a job from the agent-plugins report they already
//! refetch on the `agent_plugins` epoch (`installs`, merged in at response
//! time, never cached with a probe answer): a start and an acknowledgement
//! advance the epoch without touching the probe cache, a completion clears
//! the cache and advances it, as the terminal path's completion marker does.
//! The agent's own report stays the truth for "installed": a clean exit is
//! "done" whether or not the plugin shows up there.
use std::{
    path::{Path as FsPath, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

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
    #[cfg(test)]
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
    pub(crate) program: Program,
    pub(crate) env: Vec<(String, String)>,
    pub(crate) env_remove: Vec<String>,
    /// The script's completion marker and the per-run prelude: removed
    /// when the run ends.
    pub(crate) completion: PathBuf,
    pub(crate) prelude: Option<PathBuf>,
    /// The agent executable's usage lease, held for the run.
    pub(crate) usage: crate::runtime_retention::Usage,
}

/// What a job runs.
pub(crate) enum Program {
    /// One process: the login-shell-wrapped argv of `install-agent.sh`.
    Script(Vec<String>),
    /// The agent's own commands, one process each, no shell between them.
    Steps(Steps),
}

/// `install-agent.sh`'s arguments, for a job that runs the commands itself.
pub(crate) struct Steps {
    /// The Chimaera plugin's display name, for the first line.
    pub(crate) plugin_name: String,
    /// The agent executable as it is spawned (`launcher::wrap_login_shell`).
    pub(crate) agent: Vec<String>,
    pub(crate) marketplace: String,
    /// `plugin <install_verb> <id>`.
    pub(crate) install_verb: String,
    /// An update refreshes `market` with `plugin marketplace <refresh_verb>`
    /// first, when both are given.
    pub(crate) refresh_verb: String,
    pub(crate) market: String,
    /// An update's `-s <scope>`, when given.
    pub(crate) scope: String,
}

/// One job's surroundings, the same for each of its commands.
struct StepRun<'a> {
    op: &'a Arc<operation::Operation<Job>>,
    kind: AgentKind,
    agent: &'a [String],
    cwd: &'a FsPath,
    env: &'a [(String, String)],
    env_remove: &'a [String],
    started: Instant,
    deadline: Duration,
}

impl StepRun<'_> {
    fn say(&self, text: &str) {
        use operation::Progress as _;
        self.op
            .update(|j| j.on_output(operation::Stream::Stdout, text.as_bytes()));
    }

    /// `<agent> plugin <args>`, echoed first as the script echoes it, inside
    /// what is left of the job's deadline.
    async fn plugin(&self, args: &[&str]) -> Exit {
        self.say(&format!(
            "$ {} plugin {}\n",
            self.kind.as_str(),
            args.join(" ")
        ));
        let Some(left) = self
            .deadline
            .checked_sub(self.started.elapsed())
            .filter(|left| !left.is_zero())
        else {
            return Exit::TimedOut(None);
        };
        let mut argv = self.agent.to_vec();
        argv.push("plugin".into());
        argv.extend(args.iter().map(|arg| arg.to_string()));
        self.op
            .run(Run {
                command: operation::command(
                    &argv,
                    self.cwd,
                    self.env.to_vec(),
                    self.env_remove.to_vec(),
                ),
                stdin: Stdin::Closed,
                deadline: left,
                output: OutputEnd::Grace(PIPE_GRACE),
            })
            .await
    }

    /// A marketplace command, whose failure the install goes on from (a
    /// marketplace already here still serves). `Err` ends the job: a cancel,
    /// the deadline, or an agent that could not be started at all.
    async fn marketplace(&self, args: &[&str], went_on: &str) -> Result<(), Exit> {
        match self.plugin(args).await {
            Exit::Exited(Some(0)) => Ok(()),
            Exit::Exited(_) => {
                if let Some(why) = claude_git_trouble(self.kind, self.env).await {
                    self.say(why);
                }
                self.say(&format!("{went_on}\n"));
                Ok(())
            }
            other => Err(other),
        }
    }
}

/// Why Claude's marketplace fetch may have failed, when Git is the reason
/// (the script's `explain_claude_git_failure`). Asked only after a failed
/// fetch: a local or cached marketplace installs without a modern Git, and
/// Codex has its own fetcher.
async fn claude_git_trouble(kind: AgentKind, env: &[(String, String)]) -> Option<&'static str> {
    if kind != AgentKind::Claude {
        return None;
    }
    let mut git = tokio::process::Command::new("git");
    git.args(["clone", "-h"])
        .envs(
            env.iter()
                .filter(|(name, _)| name.eq_ignore_ascii_case("PATH"))
                .map(|(name, value)| (name, value)),
        )
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    git.creation_flags(chimaera_core::CREATE_NO_WINDOW);
    match tokio::time::timeout(Duration::from_secs(10), git.output()).await {
        Ok(Err(err)) if err.kind() == std::io::ErrorKind::NotFound => Some(
            "Claude needs Git to fetch this marketplace, but git is not on PATH.\n\
             Set Settings > Git binary path (or add your Git setup command in Settings > Environment), then retry.\n",
        ),
        Ok(Ok(help)) => {
            let knows = |bytes: &[u8]| String::from_utf8_lossy(bytes).contains("shallow-submodules");
            (!knows(&help.stdout) && !knows(&help.stderr)).then_some(
                "Claude needs a Git that supports --shallow-submodules.\n\
                 Set Settings > Git binary path to a newer git (or load one in Settings > Environment), then retry.\n",
            )
        }
        _ => None,
    }
}

/// `install-agent.sh`, command for command: how the last one ended is how
/// the job ended.
async fn run_steps(run: StepRun<'_>, steps: &Steps, mode: Mode, plugin_id: &str) -> Exit {
    let name = run.kind.as_str();
    let verb = steps.install_verb.as_str();
    // A cancel between two commands finds nothing running: still a cancel.
    let later = |exit: Exit| match exit {
        Exit::NotStarted => Exit::Cancelled(None),
        other => other,
    };
    match mode {
        Mode::Install => {
            run.say(&format!(
                "Installing {} for {name} with the agent plugin manager.\n\n",
                steps.plugin_name
            ));
            if let Err(exit) = run
                .marketplace(
                    &["marketplace", "add", &steps.marketplace],
                    "Marketplace registration failed; trying the existing local marketplace, if any.",
                )
                .await
            {
                return exit;
            }
            run.say("\n");
            later(run.plugin(&[verb, plugin_id]).await)
        }
        Mode::Update => {
            run.say(&format!(
                "Updating {} for {name} with the agent plugin manager.\n\n",
                steps.plugin_name
            ));
            let refreshes = !steps.refresh_verb.is_empty() && !steps.market.is_empty();
            if refreshes {
                if let Err(exit) = run
                    .marketplace(
                        &["marketplace", &steps.refresh_verb, &steps.market],
                        "Marketplace refresh failed; updating from the copy already here.",
                    )
                    .await
                {
                    return exit;
                }
            }
            run.say("\n");
            let mut args = vec![verb, plugin_id];
            if !steps.scope.is_empty() {
                args.extend(["-s", &steps.scope]);
            }
            let exit = run.plugin(&args).await;
            if refreshes {
                later(exit)
            } else {
                exit
            }
        }
    }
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
            program,
            env,
            env_remove,
            completion,
            prelude,
            usage,
            agent_plugin_id,
            ..
        } = s;
        let exit = match program {
            Program::Script(argv) => {
                op.run(Run {
                    command: operation::command(&argv, &cwd, env, env_remove),
                    stdin: Stdin::Closed,
                    deadline,
                    output: OutputEnd::Grace(PIPE_GRACE),
                })
                .await
            }
            Program::Steps(steps) => {
                let run = StepRun {
                    op: &op,
                    kind,
                    agent: &steps.agent,
                    cwd: &cwd,
                    env: &env,
                    env_remove: &env_remove,
                    started: Instant::now(),
                    deadline,
                };
                run_steps(run, &steps, mode, &agent_plugin_id).await
            }
        };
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

    // --- a job that runs the agent's commands itself (`Program::Steps`) ---

    struct Bed {
        dir: PathBuf,
        state: Arc<AppState>,
    }

    fn bed(label: &str) -> Bed {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-plugin-steps-{label}-{}",
            &chimaera_core::generate_token()[..8]
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = Arc::new(AppState::new(
            "token".into(),
            "test".into(),
            1,
            0,
            dir.join("data"),
            dir.join("config"),
        ));
        Bed { dir, state }
    }

    /// A stand-in agent: says what it was asked, ends a `marketplace`
    /// command with `$FAIL_MARKET`, stays running for the plugin `hang@m`,
    /// and ends anything else with `$FAIL_INSTALL`.
    fn stand_in(dir: &FsPath) -> String {
        #[cfg(windows)]
        let (name, body) = (
            "agent.cmd",
            "@echo off\r\n\
             echo agent %*\r\n\
             if \"%2\"==\"marketplace\" exit /b %FAIL_MARKET%\r\n\
             if \"%3\"==\"hang@m\" ping -n 60 127.0.0.1 >nul\r\n\
             exit /b %FAIL_INSTALL%\r\n",
        );
        #[cfg(unix)]
        let (name, body) = (
            "agent",
            "#!/bin/sh\n\
             echo \"agent $*\"\n\
             if [ \"$2\" = marketplace ]; then exit \"$FAIL_MARKET\"; fi\n\
             if [ \"$3\" = hang@m ]; then sleep 60; fi\n\
             exit \"$FAIL_INSTALL\"\n",
        );
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path.to_string_lossy().into_owned()
    }

    struct Ask {
        kind: AgentKind,
        id: &'static str,
        update: bool,
        verb: &'static str,
        refresh: &'static str,
        scope: &'static str,
        fail_market: i32,
        fail_install: i32,
    }

    async fn begin(bed: &Bed, ask: Ask) -> String {
        let (usage, _) = crate::runtime_retention::acquire(&bed.state, Some(ask.kind), Vec::new())
            .await
            .unwrap();
        let completion = bed.dir.join("completion");
        std::fs::write(&completion, "").unwrap();
        let response = start(
            bed.state.clone(),
            Start {
                kind: ask.kind,
                plugin: "pptx".into(),
                workspace_id: "w".into(),
                agent_plugin_id: ask.id.into(),
                update: ask.update,
                cwd: bed.dir.clone(),
                program: Program::Steps(Steps {
                    plugin_name: "Decks".into(),
                    agent: vec![stand_in(&bed.dir)],
                    marketplace: "owner/market".into(),
                    install_verb: ask.verb.into(),
                    refresh_verb: ask.refresh.into(),
                    market: "m".into(),
                    scope: ask.scope.into(),
                }),
                env: vec![
                    ("FAIL_MARKET".into(), ask.fail_market.to_string()),
                    ("FAIL_INSTALL".into(), ask.fail_install.to_string()),
                ],
                env_remove: Vec::new(),
                completion,
                prelude: None,
                usage,
            },
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        bed.state
            .agent_plugin_installs
            .ops
            .snapshot(ask.kind)
            .unwrap()
            .id
    }

    /// The job once it has ended: its record, and its wire form.
    async fn ended(bed: &Bed, kind: AgentKind) -> (Job, Value) {
        use operation::Progress as _;
        tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                let job = bed.state.agent_plugin_installs.ops.snapshot(kind).unwrap();
                if !job.running() {
                    let wire = job.wire();
                    return (job, wire);
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("the job ends")
    }

    fn in_order(text: &str, parts: &[&str]) {
        let mut from = 0;
        for part in parts {
            let at = text[from..]
                .find(part)
                .unwrap_or_else(|| panic!("{part:?} missing or out of order in:\n{text}"));
            from += at + part.len();
        }
    }

    #[tokio::test]
    async fn steps_run_the_commands_of_the_script_and_end_as_the_last_one_does() {
        // The marketplace can't be registered: the install goes on, and its
        // own failure is the job's.
        let bed = bed("install");
        begin(
            &bed,
            Ask {
                kind: AgentKind::Codex,
                id: "decks@m",
                update: false,
                verb: "add",
                refresh: "",
                scope: "",
                fail_market: 3,
                fail_install: 7,
            },
        )
        .await;
        let (job, wire) = ended(&bed, AgentKind::Codex).await;
        assert_eq!(wire["phase"], "failed", "{}", job.output);
        assert_eq!(wire["exit_status"], 7);
        assert_eq!(wire["message"], "Install failed (exit 7).");
        in_order(
            wire["output"].as_str().unwrap(),
            &[
                "Installing Decks for codex with the agent plugin manager.",
                "$ codex plugin marketplace add owner/market",
                "agent plugin marketplace add owner/market",
                "Marketplace registration failed; trying the existing local marketplace, if any.",
                "$ codex plugin add decks@m",
                "agent plugin add decks@m",
            ],
        );
        // The marker and the lease are let go when the job ends.
        assert!(!bed.dir.join("completion").exists());

        // An update: the marketplace refreshed first, then the plugin, in
        // the scope it is installed in.
        let bed = self::bed("update");
        begin(
            &bed,
            Ask {
                kind: AgentKind::Claude,
                id: "decks@m",
                update: true,
                verb: "update",
                refresh: "update",
                scope: "project",
                fail_market: 0,
                fail_install: 0,
            },
        )
        .await;
        let (job, wire) = ended(&bed, AgentKind::Claude).await;
        assert_eq!(wire["phase"], "done", "{}", job.output);
        assert_eq!(wire["exit_status"], 0);
        assert!(wire["output"].is_null());
        in_order(
            &job.output,
            &[
                "Updating Decks for claude with the agent plugin manager.",
                "$ claude plugin marketplace update m",
                "agent plugin marketplace update m",
                "$ claude plugin update decks@m -s project",
                "agent plugin update decks@m -s project",
            ],
        );
        assert!(!job.output.contains("Marketplace refresh failed"));

        // An update with no marketplace to refresh is the one command.
        let bed = self::bed("update-plain");
        begin(
            &bed,
            Ask {
                kind: AgentKind::Claude,
                id: "decks@m",
                update: true,
                verb: "update",
                refresh: "",
                scope: "",
                fail_market: 9,
                fail_install: 0,
            },
        )
        .await;
        let (job, wire) = ended(&bed, AgentKind::Claude).await;
        assert_eq!(wire["phase"], "done", "{}", job.output);
        assert!(!job.output.contains("marketplace"), "{}", job.output);
        assert!(
            job.output.contains("agent plugin update decks@m\n")
                || job.output.contains("agent plugin update decks@m\r")
        );
    }

    #[tokio::test]
    async fn a_cancel_or_the_deadline_stops_the_command_that_is_running() {
        let hang = |kind| Ask {
            kind,
            id: "hang@m",
            update: false,
            verb: "install",
            refresh: "",
            scope: "",
            fail_market: 0,
            fail_install: 0,
        };
        let bed = bed("cancel");
        let id = begin(&bed, hang(AgentKind::Codex)).await;
        let ops = &bed.state.agent_plugin_installs.ops;
        tokio::time::timeout(Duration::from_secs(30), async {
            while !ops
                .snapshot(AgentKind::Codex)
                .unwrap()
                .output
                .contains("agent plugin install hang@m")
            {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("the second command starts");
        let started = Instant::now();
        assert!(ops.cancel(AgentKind::Codex, &id, "Stopping…").is_ok());
        let (job, wire) = ended(&bed, AgentKind::Codex).await;
        assert_eq!(wire["phase"], "cancelled", "{}", job.output);
        assert!(started.elapsed() < Duration::from_secs(20));

        // One deadline for the whole job, whichever command it catches.
        let bed = self::bed("deadline");
        bed.state
            .agent_plugin_installs
            .set_deadline_for_tests(Duration::from_secs(3));
        begin(&bed, hang(AgentKind::Codex)).await;
        let (job, wire) = ended(&bed, AgentKind::Codex).await;
        assert_eq!(wire["phase"], "failed", "{}", job.output);
        assert!(
            wire["message"]
                .as_str()
                .unwrap()
                .contains("took longer than 3 seconds"),
            "{wire}"
        );
    }
}
