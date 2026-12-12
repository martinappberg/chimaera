//! Programs a plugin runs, as jobs the host owns (docs/design/plugin-platform-plan.md
//! §6). Only a program the manifest declares (`[[programs]]`) can run, by
//! name: the host resolves it on the PATH the user's terminals get (the
//! login shell plus the environment prelude, captured once per prelude),
//! else in the plugin's own tools (`toolchain`). A plugin never passes a
//! path to a binary, and there is no shell between it and the program.
//!
//! What the host enforces, whoever asked (a person or an agent's tool):
//!
//! - **A queue:** at most `RUNNING_MAX` jobs daemon-wide, one per plugin,
//!   `WAITING_MAX` waiting per plugin, taken by priority (`user`, `agent`,
//!   `background`) then age.
//! - **Time:** `wall_s` (60 s unless the job says, at most 600 s), then
//!   SIGTERM to the job's process group and SIGKILL 5 s later.
//! - **Limits** set in the job's own process before the program starts, by
//!   a fixed POSIX `sh` preamble (no daemon memory is touched, no `unsafe`):
//!   `ulimit -v` (4 GiB of address space), `-t` (CPU: the wall time plus
//!   slack), `-f` (256 MiB per written file), then `nice -n 10` and, where
//!   there is one, `ionice -c 3`. A limit the kernel refuses (macOS and
//!   `-v`) is skipped, never a failed job.
//! - **Output:** stdout and stderr to `output:.jobs/<id>/{stdout,stderr}.log`,
//!   `LOG_MAX` each (the rest is drained and dropped); never into daemon
//!   memory. stdin is closed unless the spec gives it (≤ 4 MiB).
//! - **Environment:** the captured login environment minus the daemon's own
//!   variables, plus the spec's `env` — never `PATH`, `HOME`, `SHELL`,
//!   `LD_*`, `DYLD_*` or `CHIMAERA_*`, which the host owns.
//!
//! When a job ends the plugin hears `job-finished` (with the 30 s budget
//! `knowledge` has), a `job` frame tells the workspace's windows, and an
//! agent tool waiting on it (`tool-result.wait`) is answered.
//!
//! A job starts only for the build that runs now and only where its plugin
//! is switched on, checked when it is asked for and again when it leaves
//! the queue; an update that drops a program stops that program's jobs. A
//! tool's setup step is registered like a job, so a block, an untrust, a
//! remove and the daemon's exit reach it too.
//!
//! What the host can't stop: a program that leaves its process group
//! (`setsid`, a double fork, a daemon) outlives the group's SIGKILL; its
//! CPU is still bounded by `ulimit -t`, and the host stops reading its
//! output after the grace, never holding a task for it. `ssh -f` is one:
//! it daemonizes into a session of its own after signing in, with or
//! without `keep`, so a plugin that runs ssh can leave a master running
//! whether or not its program says `keeps`. Neither a missing `keeps` line
//! nor the end of a job is a guarantee that nothing of it still runs.
//!
//! Two things a program may declare and a job may then ask for:
//!
//! - **`asks` / `ask`:** the program may ask the user a question
//!   (`SSH_ASKPASS`), shown in the plugin's own view: `asks.rs`. Only the
//!   user's own copy on the PATH (or a declared usual folder) may ask, never
//!   one of the plugin's tools: the plugin would have chosen the binary
//!   that reads the answer.
//! - **`keeps` / `keep`:** the program may leave something running after it
//!   ends (an ssh master and its `ProxyJump` child). Such a job runs without
//!   `ulimit -t` and `nice`/`ionice` (a connection that outlives the job
//!   must not inherit a CPU limit sized for it, nor idle priority), writes
//!   its output straight to its two log files (so nothing it leaves behind
//!   holds a pipe the host reads, or dies of SIGPIPE when the host stops
//!   reading: the files are capped by `ulimit -f`, 256 MiB each, which what
//!   it leaves inherits, not `LOG_MAX`; what it leaves may write there and
//!   hold them open, so a log on NFS that `output::prune_oldest` removes can
//!   linger as `.nfs*` until it exits, and its bytes are counted against the
//!   quota at the plugin's next job), and when it exits by itself with
//!   status 0 within its wall time the host leaves its process group alone.
//!   A timeout, a cancel, a switch-off, a block or the daemon stopping while
//!   the job runs still stop the job's group as above.
//!
//!   What it left behind has no wall time and no CPU limit. The host keeps
//!   the group's id (at most `KEPT_MAX` a plugin: a keep job past that is
//!   refused) and ends that group (SIGTERM, SIGKILL after `TERM_GRACE`) when
//!   the plugin is blocked, untrusted or removed. Switching the plugin off in
//!   a workspace leaves it: a connection the user opened is shared by the
//!   plugin's views in every project on this host, and a view switch must not
//!   drop it. The daemon stopping leaves it too (an update or a restart must
//!   not sign the user out), and a new daemon doesn't know it: a block after
//!   a restart can't reach it. A process that left the group (`ssh -f`'s
//!   master, above) is reached only through what stays in it: with
//!   `ProxyJump` the hop stays, and ending it ends the master's connection;
//!   a direct master is outside the host's reach. On a cluster the Slurm
//!   job's end reaches all of it.
//!
//! On Windows there is no shell between the host and the program at all:
//! the program runs directly in a Job Object that carries the limits
//! (memory per process, the job's CPU time, below-normal priority; no
//! per-file size or I/O priority limit exists there), the environment is
//! the daemon's own, and a stop has no SIGTERM, so the job is killed at
//! once: a grace nothing was told about would only delay it. A job's
//! processes can't leave it. A `keep` job's Job Object carries only the
//! memory limit, its output goes straight to its log files as on Unix
//! (with no 256 MiB cap: Windows has no per-file limit), and what it left
//! is the kept Job Object, ended at once on a block, an untrust or a
//! remove.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::runtime::wit;
use super::{EventKind, Manifest};
use crate::AppState;

const RUNNING_MAX: usize = 2;
const WAITING_MAX: usize = 8;
const WALL_DEFAULT: u64 = 60;
pub(crate) const WALL_MAX: u64 = 600;
const TERM_GRACE: Duration = Duration::from_secs(5);
/// Process groups a plugin's `keep` jobs may leave running at once.
pub(crate) const KEPT_MAX: usize = 4;
/// How long a job's output is still read after its group is gone.
const DRAIN_GRACE: Duration = Duration::from_secs(5);
/// Address space, in KiB (`ulimit -v`).
const AS_KB: u64 = 4 << 20;
/// A written file, in 512-byte blocks (`ulimit -f`, POSIX units): 256 MiB.
#[cfg(unix)]
const FSIZE_BLOCKS: u64 = (256 << 20) / 512;
pub(crate) const LOG_MAX: u64 = 16 << 20;
const STDIN_MAX: usize = 4 << 20;
/// Input all waiting jobs hold together, daemon-wide: a queue full of
/// 4 MiB inputs across plugins must not grow the daemon past its budget.
const STDIN_WAITING_MAX: usize = 16 << 20;
const ENV_MAX: usize = 64;
const ARGS_MAX: usize = 256;
const ARG_LEN_MAX: usize = 16 << 10;
/// Finished jobs kept for `job-status` (the newest).
const FINISHED_KEPT: usize = 128;
/// Jobs whose logs an output folder keeps (the newest).
const JOB_LOGS_KEPT: usize = 32;
/// Arguments an activity entry keeps (the rest are the log's detail).
const ACTIVITY_ARGS: usize = 4;
/// How long the captured login environment is trusted before it is
/// captured again (a profile edit, a new module).
const ENV_TTL: Duration = Duration::from_secs(10 * 60);
#[cfg(unix)]
const ENV_CAPTURE_TIMEOUT: Duration = Duration::from_secs(20);
/// How long an agent's tool call waits on its job before answering
/// "still running" (under the agents' MCP timeouts).
pub(crate) const TOOL_WAIT: Duration = Duration::from_secs(45);

/// Variables the host owns: a job's `env` never sets them, in any case
/// (zsh ties `path` to `PATH`).
fn reserved(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    matches!(
        name.as_str(),
        "PATH" | "HOME" | "SHELL" | "USER" | "LOGNAME" | "IFS" | "ENV" | "BASH_ENV"
    ) || name.starts_with("LD_")
        || name.starts_with("DYLD_")
        || name.starts_with("CHIMAERA_")
}

/// A portable variable name, either case: TeX's own settings are lowercase
/// (`max_print_line`, `openout_any`) and kpathsea reads them from the
/// environment.
fn valid_env_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Priority {
    User,
    Agent,
    Background,
}

/// A job's spec, as `job-start` receives it.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Spec {
    program: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    env: HashMap<String, String>,
    #[serde(default)]
    stdin: Option<String>,
    #[serde(default, alias = "wall-s")]
    wall_s: Option<u64>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    priority: Option<String>,
    /// `tool:<id>`: this plugin's own copy even when the user has one.
    #[serde(default)]
    prefer: Option<String>,
    /// The program may ask the user (it declares `asks`).
    #[serde(default)]
    ask: bool,
    /// The program may leave something running (it declares `keeps`).
    #[serde(default)]
    keep: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum State {
    Queued,
    Running,
    Done,
}

/// One job, shared by the queue, its runner and whoever waits on it.
pub(crate) struct Job {
    pub(crate) id: String,
    pub(crate) plugin: String,
    pub(crate) workspace: String,
    program: String,
    /// `path` or `tool:<id>`: which copy of the program it runs.
    from: String,
    label: String,
    priority: Priority,
    seq: u64,
    status: Mutex<Status>,
    /// Flips to true when the job ends.
    done: tokio::sync::watch::Sender<bool>,
    cancel: tokio::sync::Notify,
    launch: Mutex<Option<Launch>>,
    /// Its `stdin`'s size, held until it starts.
    stdin_bytes: usize,
    /// Its process tree once it runs (None before): what `kill_all` stops.
    group: TreeSlot,
    /// Its question to the user, for a job that says `ask`.
    asker: Option<super::asks::Asker>,
}

#[derive(Clone)]
struct Status {
    state: State,
    exit: Option<i32>,
    timed_out: bool,
    cancelled: bool,
    error: Option<String>,
    queued_ms: u64,
    started_ms: Option<u64>,
    finished_ms: Option<u64>,
    started: Option<Instant>,
    duration_ms: u64,
}

/// What the runner needs to start the process.
struct Launch {
    program: PathBuf,
    args: Vec<String>,
    cwd: PathBuf,
    env: Vec<(String, String)>,
    stdin: Option<Vec<u8>>,
    wall: Duration,
    output: PathBuf,
    /// It may leave something running (`keep`): see the module header.
    keep: bool,
}

impl Job {
    fn status(&self) -> Status {
        crate::lock(&self.status).clone()
    }

    /// `job-status`'s answer.
    pub(crate) fn json(&self) -> Value {
        let s = self.status();
        json!({
            "id": self.id,
            "state": match s.state {
                State::Queued => "queued",
                State::Running => "running",
                State::Done => "done",
            },
            "program": self.program,
            // Which copy runs it: the user's (`path`) or a tool of the
            // plugin's (`tool:<id>`), e.g. whether a missing TeX package
            // may be installed into it.
            "from": self.from,
            "label": self.label,
            "exit": s.exit,
            "timed_out": s.timed_out,
            "cancelled": s.cancelled,
            "error": s.error,
            "queued_ms": s.queued_ms,
            "started_ms": s.started_ms,
            "finished_ms": s.finished_ms,
            "duration_ms": s.duration_ms,
            "stdout": format!("output:.jobs/{}/stdout.log", self.id),
            "stderr": format!("output:.jobs/{}/stderr.log", self.id),
            // Whether its program waits on the user now (never the question
            // or an answer: those are the user's, in the plugin's view).
            "asking": self.asker.as_ref().is_some_and(|a| a.asking()),
        })
    }

    /// What windows get (the `job` frame, the status route): `json` and the
    /// pending question's text, never an answer.
    pub(crate) fn json_for_windows(&self) -> Value {
        let mut v = self.json();
        v["question"] = self
            .asker
            .as_ref()
            .map_or(Value::Null, |a| a.question_json(&self.program));
        v
    }

    pub(crate) fn is_done(&self) -> bool {
        self.status().state == State::Done
    }

    pub(crate) fn asker(&self) -> Option<&super::asks::Asker> {
        self.asker.as_ref()
    }

    pub(crate) fn program(&self) -> &str {
        &self.program
    }

    pub(crate) fn done_rx(&self) -> tokio::sync::watch::Receiver<bool> {
        self.done.subscribe()
    }
}

/// Tests only: a running `ssh` job as the wire fixtures pin it, with a
/// pending sign-in question when `asking`.
#[cfg(test)]
pub(crate) fn sample_job(asking: bool) -> Job {
    let (done, _) = tokio::sync::watch::channel(false);
    let asker = super::asks::Asker::new();
    if asking {
        asker.ask_for_tests("(user@hpc-a) Password:", "", "ssh");
    }
    Job {
        id: "j-0123456789".into(),
        plugin: "hpc".into(),
        workspace: "w1".into(),
        program: "ssh".into(),
        from: "path".into(),
        label: "Connect to hpc-a".into(),
        priority: Priority::User,
        seq: 1,
        status: Mutex::new(Status {
            state: State::Running,
            exit: None,
            timed_out: false,
            cancelled: false,
            error: None,
            queued_ms: 1_700_000_000_000,
            started_ms: Some(1_700_000_000_100),
            finished_ms: None,
            started: None,
            duration_ms: 0,
        }),
        done,
        cancel: tokio::sync::Notify::new(),
        launch: Mutex::new(None),
        stdin_bytes: 0,
        group: Mutex::new(None),
        asker: Some(asker),
    }
}

/// The captured login environment, per prelude text.
struct Captured {
    env: Arc<Vec<(String, String)>>,
    at: Instant,
}

/// A tool's setup step while it runs: not a queued job, but stopped like one.
struct Setup {
    plugin: String,
    cancel: tokio::sync::Notify,
    group: TreeSlot,
}

/// A running process's tree (its process group, or its Job Object), shared
/// with `kill_all`.
type TreeSlot = Mutex<Option<Arc<chimaera_core::proc::ProcessTree>>>;

/// The host's jobs (on `Platform`).
#[derive(Default)]
pub(crate) struct Jobs {
    inner: Mutex<Inner>,
    envs: tokio::sync::Mutex<HashMap<String, Captured>>,
    /// Bumped by `forget_envs` under the `envs` lock: a capture that began
    /// before a re-check (Windows, where the lock is let go across it) is
    /// never put in the cache afterwards.
    #[cfg(windows)]
    envs_generation: std::sync::atomic::AtomicU64,
    /// Tests only: each login-environment capture first waits this long.
    #[cfg(all(test, unix))]
    capture_delay_ms: std::sync::atomic::AtomicU64,
}

#[derive(Default)]
struct Inner {
    seq: u64,
    running: usize,
    waiting: Vec<Arc<Job>>,
    live: HashMap<String, Arc<Job>>,
    finished: VecDeque<Arc<Job>>,
    setups: Vec<Arc<Setup>>,
    /// Process trees (groups; Job Objects on Windows) `keep` jobs left
    /// running, by plugin (≤ `KEPT_MAX` each): what a block, an untrust or a
    /// remove ends.
    kept: HashMap<String, Vec<Arc<chimaera_core::proc::ProcessTree>>>,
}

/// `plugin`'s kept trees that still run (the gone ones dropped).
fn kept_alive<'a>(
    kept: &'a mut HashMap<String, Vec<Arc<chimaera_core::proc::ProcessTree>>>,
    plugin: &str,
) -> &'a mut Vec<Arc<chimaera_core::proc::ProcessTree>> {
    let trees = kept.entry(plugin.to_string()).or_default();
    trees.retain(|t| t.alive());
    trees
}

impl Jobs {
    pub(crate) fn blocks_update(&self) -> bool {
        let inner = crate::lock(&self.inner);
        !inner.live.is_empty()
            || !inner.waiting.is_empty()
            || !inner.setups.is_empty()
            || inner.kept.values().flatten().any(|tree| tree.alive())
    }

    /// Tests only: every login-environment capture first waits `delay` (a
    /// slow login shell, as module loads make one on a cluster).
    #[cfg(all(test, unix))]
    pub(crate) fn set_capture_delay_for_tests(&self, delay: Duration) {
        self.capture_delay_ms.store(
            delay.as_millis() as u64,
            std::sync::atomic::Ordering::Relaxed,
        );
    }

    pub(crate) fn get(&self, id: &str) -> Option<Arc<Job>> {
        let inner = crate::lock(&self.inner);
        inner
            .live
            .get(id)
            .cloned()
            .or_else(|| inner.finished.iter().find(|j| j.id == id).cloned())
    }

    /// Every running job's process group gets SIGKILL now (the daemon is
    /// stopping: `kill_on_drop` would reach only each group's leader, and
    /// what it started would run on unowned).
    pub(crate) fn kill_all(&self) {
        let inner = crate::lock(&self.inner);
        let trees: Vec<Arc<chimaera_core::proc::ProcessTree>> = inner
            .live
            .values()
            .map(|j| &j.group)
            .chain(inner.setups.iter().map(|s| &s.group))
            .filter_map(|g| crate::lock(g).clone())
            .collect();
        drop(inner);
        for tree in trees {
            tree.kill();
        }
    }

    /// A `keep` job of `plugin` left `tree` running: kept, unless the
    /// plugin already keeps `KEPT_MAX` (then it is ended now).
    fn keep_group(&self, plugin: &str, tree: Arc<chimaera_core::proc::ProcessTree>) -> bool {
        if !tree.alive() {
            return true;
        }
        let mut inner = crate::lock(&self.inner);
        let trees = kept_alive(&mut inner.kept, plugin);
        if trees.len() < KEPT_MAX {
            trees.push(tree);
            return true;
        }
        drop(inner);
        tree.kill();
        false
    }

    /// How many groups `plugin`'s `keep` jobs left that still run.
    #[cfg(test)]
    pub(crate) fn kept_count(&self, plugin: &str) -> usize {
        kept_alive(&mut crate::lock(&self.inner).kept, plugin).len()
    }

    /// End every tree `plugin`'s `keep` jobs left (a block, an untrust, a
    /// remove): SIGTERM now (an ssh master removes its socket), SIGKILL
    /// after `TERM_GRACE`; Windows, with no polite signal for a tree, ends
    /// it now. A tree already gone is fine.
    fn end_kept(&self, plugin: &str) {
        let trees = crate::lock(&self.inner)
            .kept
            .remove(plugin)
            .unwrap_or_default();
        if trees.is_empty() {
            return;
        }
        tracing::info!(
            plugin,
            groups = trees.len(),
            "ending what a plugin's jobs kept running"
        );
        for tree in &trees {
            if !tree.terminate() {
                tree.kill();
            }
        }
        tokio::spawn(async move {
            tokio::time::sleep(TERM_GRACE).await;
            for tree in trees {
                tree.kill();
            }
        });
    }

    /// Record a job's end and move it to the finished ring.
    fn finish(
        &self,
        job: &Arc<Job>,
        exit: Option<i32>,
        timed_out: bool,
        cancelled: bool,
        error: Option<String>,
    ) {
        {
            let mut s = crate::lock(&job.status);
            s.state = State::Done;
            s.exit = exit;
            s.timed_out = timed_out;
            s.cancelled = cancelled;
            s.error = error;
            s.finished_ms = Some(crate::timeline::now_ms());
            s.duration_ms = s.started.map_or(0, |t| t.elapsed().as_millis() as u64);
        }
        let mut inner = crate::lock(&self.inner);
        inner.live.remove(&job.id);
        inner.finished.push_back(job.clone());
        while inner.finished.len() > FINISHED_KEPT {
            inner.finished.pop_front();
        }
        drop(inner);
        // Its question goes with it (the helper hears "cancelled").
        if let Some(asker) = &job.asker {
            asker.end();
        }
        // `send` drops the value when no one has subscribed yet, and a job
        // can end before its agent's call starts waiting on it.
        job.done.send_replace(true);
    }
}

/// Stop one job (queued: it never starts, and ends like any other job —
/// its frame, an activity line, the plugin's `job-finished` where it is
/// still on; running: its process group gets SIGTERM, then SIGKILL).
pub(crate) fn cancel(state: &Arc<AppState>, id: &str) {
    let jobs = &state.plugin_platform.jobs;
    let Some(job) = crate::lock(&jobs.inner).live.get(id).cloned() else {
        return;
    };
    let queued = {
        let mut inner = crate::lock(&jobs.inner);
        match inner.waiting.iter().position(|w| w.id == id) {
            Some(at) => {
                inner.waiting.remove(at);
                true
            }
            None => false,
        }
    };
    if !queued {
        job.cancel.notify_one();
        return;
    }
    jobs.finish(
        &job,
        None,
        false,
        true,
        Some("cancelled before it started".into()),
    );
    let state = state.clone();
    tokio::spawn(async move {
        let entry = json!({
            "kind": "job",
            "job": job.id,
            "workspace": job.workspace,
            "program": job.program,
            "cancelled": true,
            "started": false,
        });
        super::activity::record(&state, &job.plugin, entry).await;
        after(&state, &job).await;
    });
}

/// Stop every job of `plugin`, its tool setup steps and what its `keep`
/// jobs left running (a hard block, an untrust, a remove), or only its jobs
/// in `workspace` (switched off there: what it kept stays, see the module
/// header).
pub(crate) fn cancel_where(state: &Arc<AppState>, plugin: &str, workspace: Option<&str>) {
    if workspace.is_none() {
        state.plugin_platform.jobs.end_kept(plugin);
    }
    let inner = crate::lock(&state.plugin_platform.jobs.inner);
    let ids: Vec<String> = inner
        .live
        .values()
        .filter(|j| j.plugin == plugin && workspace.is_none_or(|w| j.workspace == w))
        .map(|j| j.id.clone())
        .collect();
    if workspace.is_none() {
        for setup in inner.setups.iter().filter(|s| s.plugin == plugin) {
            setup.cancel.notify_one();
        }
    }
    drop(inner);
    for id in ids {
        cancel(state, &id);
    }
}

/// `plugin`'s build changed (an update, a rollback, a remove): its jobs
/// whose program the build now current no longer declares stop — all of
/// them when nothing of it is installed. The rest keep running; they run
/// what the user's build still declares.
pub(crate) fn cancel_undeclared(state: &Arc<AppState>, plugin: &str) {
    let current = super::manifest(state, plugin);
    let ids: Vec<String> = crate::lock(&state.plugin_platform.jobs.inner)
        .live
        .values()
        .filter(|j| {
            j.plugin == plugin
                && current
                    .as_ref()
                    .is_none_or(|m| !m.programs.iter().any(|p| p.name == j.program))
        })
        .map(|j| j.id.clone())
        .collect();
    for id in ids {
        cancel(state, &id);
    }
}

/// Wait (at most `limit`) for `id` to end; whether it did.
pub(crate) async fn wait(state: &AppState, plugin: &str, id: &str, limit: Duration) -> bool {
    let Some(job) = state.plugin_platform.jobs.get(id) else {
        return false;
    };
    if job.plugin != plugin {
        return false;
    }
    let mut rx = job.done.subscribe();
    if *rx.borrow() {
        return true;
    }
    let ended = tokio::time::timeout(limit, rx.wait_for(|d| *d)).await;
    ended.is_ok()
}

/// Tell the workspace's windows about `job` (its state, its question).
pub(crate) fn push_frame(state: &AppState, job: &Job) {
    frame(state, job);
}

fn frame(state: &AppState, job: &Job) {
    let v = crate::ws::frames::plugin_job(job.json_for_windows(), &job.plugin, &job.workspace);
    state
        .plugin_runtime
        .push_event(&job.workspace, v.to_string());
    state.changes.notify_waiters();
}

/// The login environment for `ws` (the user's shell, `-l`, and the
/// prelude), captured once per prelude text (on Windows also per daemon
/// environment and PowerShell profiles) and `ENV_TTL`. The capture runs
/// on its own task: a job start inside a guest call can be abandoned at the
/// call's budget, and a slow login shell (module loads) must still finish
/// and be cached for the next try instead of being killed with the caller.
pub(crate) async fn login_env(
    state: &Arc<AppState>,
    ws: Option<&str>,
) -> Result<Arc<Vec<(String, String)>>, String> {
    let (state, ws) = (state.clone(), ws.map(str::to_string));
    tokio::spawn(async move { login_env_cached(&state, ws.as_deref()).await })
        .await
        .map_err(|e| format!("the login environment: {e}"))?
}

/// Capture `ws`'s login environment ahead of a job (a plugin with programs
/// switched on, a new build), so the job start finds it cached.
pub(crate) async fn warm_env(state: &Arc<AppState>, ws: &str) {
    if let Err(err) = login_env(state, Some(ws)).await {
        tracing::debug!(workspace = ws, %err, "login environment not captured ahead");
    }
}

/// The user asked to look again (Extensions' re-check): a job's next start
/// captures its environment afresh, as sessions do. Windows only, where the
/// lock is never held across a capture; on Unix it is, and clearing it
/// would make the re-check wait out a running login shell.
#[cfg(windows)]
pub(crate) async fn forget_envs(state: &AppState) {
    let mut envs = state.plugin_platform.jobs.envs.lock().await;
    state
        .plugin_platform
        .jobs
        .envs_generation
        .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    envs.clear();
}

/// The jobs cache's generation (read under the `envs` lock by callers).
#[cfg(windows)]
fn jobs_generation(state: &AppState) -> u64 {
    state
        .plugin_platform
        .jobs
        .envs_generation
        .load(std::sync::atomic::Ordering::Acquire)
}

/// The jobs cache's key: the login shell, the prelude's text and, when
/// there are any, what else the capture depends on (`inputs`, as a digest:
/// they carry the daemon's environment, secrets included).
fn env_key(shell: &str, prelude_text: &str, inputs: &[u8]) -> String {
    use sha2::Digest;
    let mut key = format!("{shell}\u{0}{prelude_text}");
    if !inputs.is_empty() {
        key.push('\u{0}');
        for byte in sha2::Sha256::digest(inputs) {
            key.push_str(&format!("{byte:02x}"));
        }
    }
    key
}

async fn login_env_cached(
    state: &Arc<AppState>,
    ws: Option<&str>,
) -> Result<Arc<Vec<(String, String)>>, String> {
    // The cluster job's startup commands are a scope like any other: in the
    // key, so an edit there re-captures too.
    let startup = crate::environment::job_startup().await;
    let prelude_text = {
        let preludes = crate::lock(&state.env_preludes);
        match ws {
            Some(ws) => preludes
                .data_cached()
                .effective(startup.as_deref(), ws, None),
            None => preludes.data_cached().host_only(startup.as_deref()),
        }
    };
    // Windows: a job's environment starts from the daemon's, which follows
    // the registry while the daemon runs, and the PowerShell profiles run in
    // its prelude capture; both are in the key, as a probe's reuse has them.
    #[cfg(windows)]
    let inputs = tokio::task::spawn_blocking(crate::environment::capture_inputs)
        .await
        .unwrap_or_default();
    #[cfg(not(windows))]
    let inputs: Vec<u8> = Vec::new();
    let key = env_key(&crate::launcher::login_shell(), &prelude_text, &inputs);
    let envs = state.plugin_platform.jobs.envs.lock().await;
    if let Some(c) = envs.get(&key).filter(|c| c.at.elapsed() < ENV_TTL) {
        return Ok(c.env.clone());
    }
    // Windows: the PowerShell run is already one per prelude and folder,
    // shared by whoever asks (`environment::powershell`), so this lock need
    // not be held across it, and a hung prelude must not hold every other
    // workspace's job start behind it. (Unix keeps it: the lock is what
    // makes concurrent starts share one login shell.)
    #[cfg(windows)]
    let generation = {
        let generation = jobs_generation(state);
        drop(envs);
        generation
    };
    let env = Arc::new(capture_env(state, ws).await?);
    #[cfg(windows)]
    let envs = state.plugin_platform.jobs.envs.lock().await;
    // A re-check came while this captured: this caller gets what it asked
    // for, but nothing stale is kept to serve the next.
    #[cfg(windows)]
    if jobs_generation(state) != generation {
        return Ok(env);
    }
    let mut envs = envs;
    envs.retain(|_, c| c.at.elapsed() < ENV_TTL);
    envs.insert(
        key,
        Captured {
            env: env.clone(),
            at: Instant::now(),
        },
    );
    Ok(env)
}

/// Whether a Windows job gets the daemon's variable `name`. Windows' own
/// names are not all identifiers (`ProgramFiles(x86)`,
/// `CommonProgramFiles(x86)`), so only the per-drive `=C:` entries, the
/// daemon's markers and the launcher context go.
#[cfg(windows)]
fn windows_job_keeps(name: &str, launcher: &[String]) -> bool {
    !name.is_empty()
        && !name.starts_with('=')
        && !name.to_ascii_uppercase().starts_with("CHIMAERA_")
        && !launcher.iter().any(|n| n.eq_ignore_ascii_case(name))
}

/// Windows has no login shell to ask: the daemon's own environment is the
/// one its terminals and agents get, with what the PowerShell prelude set
/// laid over it, so it is a job's too. A prelude that did not apply is an
/// error, as a login shell that failed is on Unix: never kept as the job
/// environment, so the next start tries again (after the capture's own
/// retry wait).
#[cfg(windows)]
async fn capture_env(
    state: &Arc<AppState>,
    ws: Option<&str>,
) -> Result<Vec<(String, String)>, String> {
    let launcher = crate::api::launcher_context_env();
    let mut env: Vec<(String, String)> = std::env::vars()
        .filter(|(k, _)| windows_job_keeps(k, &launcher))
        // One spelling: Windows names it `Path`, the job code looks up `PATH`.
        .map(|(k, v)| {
            if k.eq_ignore_ascii_case("PATH") {
                ("PATH".to_string(), v)
            } else {
                (k, v)
            }
        })
        .collect();
    if env.is_empty() {
        return Err("the daemon has no environment".into());
    }
    let prelude = crate::agent_probe::ProbePrelude::write(state, ws).await;
    if prelude.path().is_some() {
        let applied = prelude
            .applied()
            .ok_or("the environment prelude did not apply (the daemon log says why)")?;
        applied.apply_to(&mut env);
    }
    Ok(env)
}

#[cfg(unix)]
async fn capture_env(
    state: &Arc<AppState>,
    ws: Option<&str>,
) -> Result<Vec<(String, String)>, String> {
    let prelude = {
        let state = state.clone();
        let ws = ws.map(str::to_string);
        tokio::task::spawn_blocking(move || {
            crate::environment::materialize_probe_prelude(&state, ws.as_deref())
        })
        .await
        .ok()
        .flatten()
    };
    let argv = crate::launcher::wrap_login_shell(
        &crate::launcher::login_shell(),
        vec!["env".into(), "-0".into()],
    );
    let mut cmd = tokio::process::Command::from(chimaera_core::proc::command(&argv[0]));
    cmd.args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    chimaera_core::proc::TreePolicy::default().prepare(cmd.as_std_mut());
    let mut env: Vec<(String, String)> = prelude
        .as_ref()
        .map(|p| ("CHIMAERA_PRELUDE".to_string(), p.display().to_string()))
        .into_iter()
        .collect();
    // A job's tools resolve the way an agent's do: with what the rc exports.
    crate::shell_env::overlay(&mut env).await;
    for name in crate::api::spawn_env_remove(&env) {
        cmd.env_remove(name);
    }
    cmd.envs(env);
    #[cfg(test)]
    let delay = Duration::from_millis(
        state
            .plugin_platform
            .jobs
            .capture_delay_ms
            .load(std::sync::atomic::Ordering::Relaxed),
    );
    let out = async {
        #[cfg(test)]
        tokio::time::sleep(delay).await;
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("the login shell did not start: {e}"))?;
        let mut stdout = child.stdout.take().ok_or("no stdout")?;
        let mut bytes = Vec::new();
        (&mut stdout)
            .take(1 << 20)
            .read_to_end(&mut bytes)
            .await
            .map_err(|e| e.to_string())?;
        let _ = child.wait().await;
        Ok::<_, String>(bytes)
    };
    let result = tokio::time::timeout(ENV_CAPTURE_TIMEOUT, out).await;
    if let Some(p) = prelude {
        tokio::task::spawn_blocking(move || crate::environment::remove_prelude_path(&p));
    }
    let bytes = result.map_err(|_| "the login shell took too long to start".to_string())??;
    let text = String::from_utf8_lossy(&bytes);
    // `env -0`; a shell whose `env` has no `-0` printed lines instead.
    let sep = if text.contains('\0') { '\0' } else { '\n' };
    // The daemon's own markers never reach a job (the spawn hygiene).
    let launcher = crate::api::launcher_context_env();
    let env: Vec<(String, String)> = text
        .split(sep)
        .filter_map(|kv| kv.split_once('='))
        .filter(|(k, _)| {
            !k.is_empty()
                && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                && !k.starts_with("CHIMAERA_")
                && !launcher.iter().any(|n| n == k)
        })
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    if env.is_empty() {
        return Err("the login shell printed no environment".into());
    }
    Ok(env)
}

/// `path`'s absolute entries. A job starts in the workspace, so a relative
/// one (`.`, an empty entry, `bin`) would find a project's file first — for
/// the preamble's `nice`, and for every program the program starts.
#[cfg(windows)]
fn absolute_path(path: &str) -> String {
    let kept: Vec<PathBuf> = std::env::split_paths(path)
        .filter(|d| d.is_absolute())
        .collect();
    let joined = std::env::join_paths(&kept)
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
        .filter(|p| !p.is_empty());
    joined.unwrap_or_else(|| {
        let root = chimaera_core::win::windows_dir().display();
        format!(r"{root}\System32;{root}")
    })
}

#[cfg(unix)]
fn absolute_path(path: &str) -> String {
    let kept: Vec<&str> = path.split(':').filter(|d| d.starts_with('/')).collect();
    if kept.is_empty() {
        "/usr/local/bin:/usr/bin:/bin".to_string()
    } else {
        kept.join(":")
    }
}

/// `name` in the first absolute `path` folder holding an executable file.
/// A relative entry (`.`, `bin`) is skipped: the job starts in the
/// workspace, so it would run whatever file of that name the project has.
#[cfg(unix)]
fn on_path(name: &str, path: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    path.split(':')
        .filter(|d| d.starts_with('/'))
        .find_map(|dir| {
            let candidate = Path::new(dir).join(name);
            let meta = std::fs::metadata(&candidate).ok()?;
            (meta.is_file() && meta.permissions().mode() & 0o111 != 0).then_some(candidate)
        })
}

/// Windows: the same search, `name` tried as written and with each
/// `PATHEXT` extension in every absolute folder.
#[cfg(windows)]
fn on_path(name: &str, path: &str) -> Option<PathBuf> {
    if Path::new(name).components().count() != 1 {
        return None;
    }
    let absolute =
        std::env::join_paths(std::env::split_paths(path).filter(|d| d.is_absolute())).ok()?;
    chimaera_core::paths::find_on_path(name, Some(&absolute))
}

/// A program's `also` folders as one search list in this host's PATH form
/// (`;` on Windows, `:` elsewhere), for [`on_path`]. A folder that holds the
/// separator can't be in such a list and is left out. None when none is left.
fn also_path(also: &[String]) -> Option<String> {
    let dirs: Vec<PathBuf> = also
        .iter()
        .filter_map(|d| super::platform::also_dir(d))
        .filter(|d| std::env::join_paths([d]).is_ok())
        .collect();
    if dirs.is_empty() {
        return None;
    }
    std::env::join_paths(dirs).ok()?.into_string().ok()
}

/// `bin` first on `path`, a whole PATH value kept as it is.
fn prepend_path(bin: &Path, path: &str) -> String {
    let separator = if cfg!(windows) { ';' } else { ':' };
    format!("{}{separator}{path}", bin.display())
}

/// Where `program` runs from: the user's copy on the login PATH, unless
/// `prefer` names one of the plugin's tools; else the plugin's installed
/// tool that provides it. With that tool's id and the folder to put first
/// on the job's PATH.
async fn resolve(
    state: &Arc<AppState>,
    m: &Manifest,
    program: &str,
    prefer: Option<&str>,
    path: &str,
) -> Result<(PathBuf, Option<(String, PathBuf)>), String> {
    let providers: Vec<&super::platform::ToolDecl> = m
        .tools
        .iter()
        .filter(|t| t.programs.iter().any(|p| p == program))
        .collect();
    if let Some(tool) = prefer.and_then(|p| p.strip_prefix("tool:")) {
        if !providers.iter().any(|t| t.id == tool) {
            return Err(format!("{} provides no {program} to prefer", tool));
        }
        let bin = super::toolchain::installed_bin(state, &m.id, tool)
            .await
            .ok_or_else(|| format!("{tool} is not installed: install it first"))?;
        let exe = super::toolchain::tool_program(&bin, program).await;
        return Ok((exe, Some((tool.to_string(), bin))));
    }
    let name = program.to_string();
    let path = path.to_string();
    let found = tokio::task::spawn_blocking(move || on_path(&name, &path))
        .await
        .ok()
        .flatten();
    if let Some(exe) = found {
        return Ok((exe, None));
    }
    // Where an installer that leaves the PATH alone puts it.
    if let Some(dirs) = m
        .programs
        .iter()
        .find(|p| p.name == program)
        .and_then(|p| also_path(&p.also))
    {
        let name = program.to_string();
        let found = tokio::task::spawn_blocking(move || on_path(&name, &dirs))
            .await
            .ok()
            .flatten();
        if let Some(exe) = found {
            return Ok((exe, None));
        }
    }
    for t in providers {
        if let Some(bin) = super::toolchain::installed_bin(state, &m.id, &t.id).await {
            let exe = super::toolchain::tool_program(&bin, program).await;
            if tokio::fs::metadata(&exe).await.is_ok() {
                return Ok((exe, Some((t.id.clone(), bin))));
            }
        }
    }
    Err(format!(
        "{program} was not found on this host's PATH{}",
        if m.tools.is_empty() {
            String::new()
        } else {
            " and none of this plugin's tools that provide it is installed".to_string()
        }
    ))
}

/// `job-start` for `m` in `ws`: checked, queued, maybe started.
pub(crate) async fn start(
    state: &Arc<AppState>,
    m: &Arc<Manifest>,
    ws: &str,
    spec: &str,
) -> Result<String, String> {
    // The instance asking may be one an update, a remove or a switch-off
    // already superseded (its call still in flight).
    super::still_current(state, m, Some(ws))?;
    if spec.len() > STDIN_MAX + (1 << 20) {
        return Err("a job spec is at most 5 MiB".into());
    }
    let spec: Spec = serde_json::from_str(spec).map_err(|e| format!("the job spec: {e}"))?;
    let Some(decl) = m.programs.iter().find(|p| p.name == spec.program) else {
        return Err(format!(
            "{} is not one of {}'s declared programs ([[programs]])",
            spec.program, m.name
        ));
    };
    if spec.ask && !decl.asks {
        return Err(format!(
            "{} may not ask the user: its [[programs]] entry doesn't say `asks = true`",
            spec.program
        ));
    }
    if spec.keep && decl.keeps.is_none() {
        return Err(format!(
            "{} may not leave anything running: its [[programs]] entry doesn't say `keeps`",
            spec.program
        ));
    }
    if spec.args.len() > ARGS_MAX
        || spec
            .args
            .iter()
            .any(|a| a.len() > ARG_LEN_MAX || a.contains('\0'))
    {
        return Err(format!(
            "at most {ARGS_MAX} arguments of at most 16 KiB, without NUL"
        ));
    }
    if spec.env.len() > ENV_MAX {
        return Err(format!("at most {ENV_MAX} environment variables"));
    }
    for (k, v) in &spec.env {
        if !valid_env_name(k) {
            return Err(format!("{k:?} is not an environment variable name"));
        }
        if reserved(k) {
            return Err(format!("{k} is the host's to set"));
        }
        if v.len() > 4096 || v.contains('\0') {
            return Err(format!("{k}: a value is at most 4 KiB, without NUL"));
        }
    }
    let stdin = spec.stdin.map(String::into_bytes);
    if stdin.as_ref().is_some_and(|s| s.len() > STDIN_MAX) {
        return Err("stdin is at most 4 MiB".into());
    }
    let priority = match spec.priority.as_deref() {
        None | Some("user") => Priority::User,
        Some("agent") => Priority::Agent,
        Some("background") => Priority::Background,
        Some(other) => return Err(format!("priority {other:?} is user, agent or background")),
    };
    let wall = Duration::from_secs(spec.wall_s.unwrap_or(WALL_DEFAULT).clamp(1, WALL_MAX));
    let label = crate::timeline::cap(spec.label.as_deref().unwrap_or(&spec.program), 200);

    let root = crate::lock(&state.workspaces)
        .get(ws)
        .map(|w| w.root)
        .ok_or("this workspace is gone")?;
    let output = super::output::folder(&state.plugin_platform.output_root, &m.id, ws);
    let cwd = match spec.cwd.as_deref() {
        None | Some("") => root.clone(),
        Some(c) if c.starts_with("output:") => {
            let rel = super::output::relative(c)?;
            let dir = output.clone();
            let made = rel.clone();
            tokio::task::spawn_blocking(move || super::output::make_dir(&dir, &made))
                .await
                .map_err(|e| e.to_string())??;
            output.join(rel)
        }
        Some(c) => {
            let rel = super::hostfns_relative(c)?;
            let root = root.clone();
            let c = c.to_string();
            tokio::task::spawn_blocking(move || {
                let dir = chimaera_core::paths::canonicalize(&root.join(&rel))
                    .map_err(|e| format!("{c}: {e}"))?;
                let base = chimaera_core::paths::canonicalize(&root).map_err(|e| e.to_string())?;
                if !crate::confined::canonical_beneath(&dir, &base) || !dir.is_dir() {
                    return Err(format!("{c}: not a folder inside the workspace"));
                }
                Ok(dir)
            })
            .await
            .map_err(|e| e.to_string())??
        }
    };

    let env = login_env(state, Some(ws)).await?;
    let path = absolute_path(
        env.iter()
            .find(|(k, _)| k == "PATH")
            .map_or("", |(_, v)| v.as_str()),
    );
    let (program, tool_bin) =
        resolve(state, m, &spec.program, spec.prefer.as_deref(), &path).await?;
    // The program that hears the user's answer is the user's own, never a
    // binary the plugin downloaded.
    if let (true, Some((tool, _))) = (spec.ask, &tool_bin) {
        return Err(format!(
            "{} may ask the user only as this host's own copy on the PATH, not {tool}'s",
            spec.program
        ));
    }
    let mut job_env: Vec<(String, String)> =
        env.iter().filter(|(k, _)| k != "PATH").cloned().collect();
    let job_path = match &tool_bin {
        Some((_, bin)) => prepend_path(bin, &path),
        None => path,
    };
    let from = tool_bin
        .as_ref()
        .map_or_else(|| "path".to_string(), |(id, _)| format!("tool:{id}"));
    job_env.push(("PATH".into(), job_path));
    job_env.push(("TERM".into(), "dumb".into()));
    for (k, v) in spec.env {
        job_env.retain(|(x, _)| *x != k);
        job_env.push((k, v));
    }

    // Again after the awaits above (the login shell can take seconds).
    super::still_current(state, m, Some(ws))?;
    let (done, _) = tokio::sync::watch::channel(false);
    let jobs = &state.plugin_platform.jobs;
    let job = {
        let mut inner = crate::lock(&jobs.inner);
        if spec.keep && kept_alive(&mut inner.kept, &m.id).len() >= KEPT_MAX {
            return Err(format!(
                "{} already keeps {KEPT_MAX} things running; end one first",
                m.name
            ));
        }
        let waiting = inner.waiting.iter().filter(|j| j.plugin == m.id).count();
        if waiting >= WAITING_MAX {
            return Err(format!(
                "{} already has {WAITING_MAX} jobs waiting; try again when one has run",
                m.name
            ));
        }
        let stdin_bytes = stdin.as_ref().map_or(0, Vec::len);
        let held: usize = inner.waiting.iter().map(|j| j.stdin_bytes).sum();
        if held + stdin_bytes > STDIN_WAITING_MAX {
            return Err(
                "too much input is waiting to run; try again when a job has started".into(),
            );
        }
        inner.seq += 1;
        let job = Arc::new(Job {
            id: format!("j-{}", &chimaera_core::generate_token()[..10]),
            plugin: m.id.clone(),
            workspace: ws.to_string(),
            program: spec.program.clone(),
            from,
            label,
            priority,
            seq: inner.seq,
            status: Mutex::new(Status {
                state: State::Queued,
                exit: None,
                timed_out: false,
                cancelled: false,
                error: None,
                queued_ms: crate::timeline::now_ms(),
                started_ms: None,
                finished_ms: None,
                started: None,
                duration_ms: 0,
            }),
            done,
            cancel: tokio::sync::Notify::new(),
            launch: Mutex::new(Some(Launch {
                program,
                args: spec.args,
                cwd,
                env: job_env,
                stdin,
                wall,
                output,
                keep: spec.keep,
            })),
            stdin_bytes,
            group: Mutex::new(None),
            asker: spec.ask.then(super::asks::Asker::new),
        });
        inner.live.insert(job.id.clone(), job.clone());
        inner.waiting.push(job.clone());
        job
    };
    tracing::info!(plugin = %m.id, workspace = ws, job = %job.id, program = %job.program, "plugin job queued");
    frame(state, &job);
    dispatch(state);
    Ok(job.id.clone())
}

/// Start what the limits allow: the best waiting job whose plugin has
/// nothing running, while fewer than `RUNNING_MAX` run.
fn dispatch(state: &Arc<AppState>) {
    loop {
        let next = {
            let mut inner = crate::lock(&state.plugin_platform.jobs.inner);
            if inner.running >= RUNNING_MAX {
                return;
            }
            let busy: Vec<String> = inner
                .live
                .values()
                .filter(|j| j.status().state == State::Running)
                .map(|j| j.plugin.clone())
                .collect();
            let best = inner
                .waiting
                .iter()
                .enumerate()
                .filter(|(_, j)| !busy.contains(&j.plugin))
                .min_by_key(|(_, j)| (j.priority, j.seq))
                .map(|(i, _)| i);
            let Some(at) = best else {
                return;
            };
            let job = inner.waiting.remove(at);
            inner.running += 1;
            {
                let mut s = crate::lock(&job.status);
                s.state = State::Running;
                s.started = Some(Instant::now());
                s.started_ms = Some(crate::timeline::now_ms());
            }
            job
        };
        // A plugin blocked, untrusted, refused, removed or switched off
        // since its job queued never starts it, nor does a build that no
        // longer declares its program.
        let held = super::manifest(state, &next.plugin).is_none_or(|m| {
            super::still_current(state, &m, Some(&next.workspace)).is_err()
                || !m.programs.iter().any(|p| p.name == next.program)
        });
        if held {
            let jobs = &state.plugin_platform.jobs;
            crate::lock(&jobs.inner).running -= 1;
            jobs.finish(
                &next,
                None,
                false,
                true,
                Some("its plugin can't run here now".into()),
            );
            frame(state, &next);
            continue;
        }
        let state = state.clone();
        tokio::spawn(async move {
            run(&state, &next).await;
            crate::lock(&state.plugin_platform.jobs.inner).running -= 1;
            dispatch(&state);
            after(&state, &next).await;
        });
    }
}

/// The limits' preamble: POSIX `sh`, fixed text, the program and its
/// arguments passed through as `"$0" "$@"` (nothing interpolated). A `keep`
/// job's has no CPU limit and no `nice`/`ionice`: what it leaves running
/// would inherit them.
#[cfg(unix)]
fn preamble(wall: Duration, keep: bool) -> String {
    if keep {
        return format!(
            "ulimit -v {AS_KB} 2>/dev/null; ulimit -f {FSIZE_BLOCKS} 2>/dev/null\n\
             exec \"$0\" \"$@\""
        );
    }
    let cpu = wall.as_secs() + 30;
    format!(
        "ulimit -v {AS_KB} 2>/dev/null; ulimit -t {cpu} 2>/dev/null; ulimit -f {FSIZE_BLOCKS} 2>/dev/null\n\
         N=''; command -v nice >/dev/null 2>&1 && N='nice -n 10'\n\
         if command -v ionice >/dev/null 2>&1; then exec ionice -c 3 -t $N \"$0\" \"$@\"; fi\n\
         exec $N \"$0\" \"$@\""
    )
}

/// Run one job to its end (or its limit, or a cancel).
async fn run(state: &Arc<AppState>, job: &Arc<Job>) {
    let jobs = &state.plugin_platform.jobs;
    let Some(mut launch) = crate::lock(&job.launch).take() else {
        jobs.finish(job, None, false, false, Some("nothing to run".into()));
        return;
    };
    // An asking job's child gets the host's askpass helper (`asks.rs`).
    if let Some(asker) = &job.asker {
        let runtime = state.runtime_dir_later();
        let link = tokio::task::spawn_blocking(move || super::asks::helper_link(&runtime()))
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
        match link {
            Ok(link) => {
                let add =
                    super::asks::helper_env(&launch.env, &link, state.port, &job.id, asker.key());
                // Windows names are one variable in any case.
                let same = |a: &str, b: &str| {
                    if cfg!(windows) {
                        a.eq_ignore_ascii_case(b)
                    } else {
                        a == b
                    }
                };
                launch.env.retain(|(k, _)| {
                    !add.iter().any(|(a, _)| same(a, k)) && !same(k, "SSH_ASKPASS_PROMPT")
                });
                launch.env.extend(add);
            }
            Err(err) => {
                jobs.finish(job, None, false, false, Some(err));
                return;
            }
        }
    }
    frame(state, job);
    let logs = {
        let dir = launch.output.clone();
        let id = job.id.clone();
        tokio::task::spawn_blocking(move || {
            // The newest jobs' logs stay (a plugin reads its last build's);
            // older ones go, so a build on every save doesn't fill the disk.
            if let Err(err) = super::output::prune_oldest(&dir, Path::new(".jobs"), JOB_LOGS_KEPT) {
                tracing::debug!(%err, "old job logs not pruned");
            }
            let rel = PathBuf::from(".jobs").join(&id);
            super::output::make_dir(&dir, &rel)?;
            let out = super::output::create_file(&dir, &rel.join("stdout.log"))?;
            let err = super::output::create_file(&dir, &rel.join("stderr.log"))?;
            Ok::<_, String>((out, err))
        })
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r)
    };
    let (out_file, err_file) = match logs {
        Ok(files) => files,
        Err(err) => {
            jobs.finish(
                job,
                None,
                false,
                false,
                Some(format!("its log files: {err}")),
            );
            return;
        }
    };
    // The activity log's line (plan §2): the program, its first arguments
    // (clipped), where it ran — then how it ended.
    let mut entry = json!({
        "kind": "job",
        "job": job.id,
        "workspace": job.workspace,
        "program": job.program,
        "args": launch.args.iter().take(ACTIVITY_ARGS).map(|a| super::runtime::clip(a, 120)).collect::<Vec<_>>(),
        "cwd": chimaera_core::paths::wire_path(&launch.cwd),
    });
    let outcome = run_process(
        launch,
        Some(&job.cancel),
        Some(&job.group),
        out_file,
        err_file,
    )
    .await;
    tracing::info!(
        plugin = %job.plugin,
        job = %job.id,
        exit = ?outcome.exit,
        timed_out = outcome.timed_out,
        cancelled = outcome.cancelled,
        "plugin job ended"
    );
    let refused = outcome
        .kept
        .is_some_and(|tree| !jobs.keep_group(&job.plugin, tree));
    let error = if refused {
        Some(format!(
            "what it left running was ended: this plugin already keeps {KEPT_MAX}"
        ))
    } else {
        outcome.error
    };
    jobs.finish(
        job,
        outcome.exit,
        outcome.timed_out,
        outcome.cancelled,
        error,
    );
    let s = job.status();
    entry["exit"] = json!(s.exit);
    entry["timed_out"] = json!(s.timed_out);
    entry["cancelled"] = json!(s.cancelled);
    entry["duration_ms"] = json!(s.duration_ms);
    super::activity::record(state, &job.plugin, entry).await;
    // What the job wrote counts against the plugin's output quota.
    super::output::usage(state, &job.plugin, false).await;
}

/// How a process ended.
struct Outcome {
    /// The process tree a `keep` job left running.
    kept: Option<Arc<chimaera_core::proc::ProcessTree>>,
    exit: Option<i32>,
    timed_out: bool,
    cancelled: bool,
    error: Option<String>,
}

/// Start `launch` under the limits, its output into the two files, and wait
/// for its end, its wall time, or `cancel`.
async fn run_process(
    launch: Launch,
    cancel: Option<&tokio::sync::Notify>,
    group_slot: Option<&TreeSlot>,
    out_file: std::fs::File,
    err_file: std::fs::File,
) -> Outcome {
    let keep = launch.keep;
    // A `keep` job's output goes straight to its files: what it leaves
    // running holds no pipe of ours (see the module header).
    let (stdout, stderr, files) = if keep {
        (Stdio::from(out_file), Stdio::from(err_file), None)
    } else {
        (Stdio::piped(), Stdio::piped(), Some((out_file, err_file)))
    };
    #[cfg(unix)]
    let mut cmd = {
        let mut cmd = tokio::process::Command::from(chimaera_core::proc::command("/bin/sh"));
        cmd.arg("-c")
            .arg(preamble(launch.wall, keep))
            .arg(&launch.program);
        cmd
    };
    // No shell: the limits are the job's (`ProcessTree::limit` below).
    #[cfg(windows)]
    let mut cmd = tokio::process::Command::from(chimaera_core::proc::command(&launch.program));
    cmd.args(&launch.args)
        .current_dir(&launch.cwd)
        .env_clear()
        .envs(launch.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(if launch.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(stdout)
        .stderr(stderr)
        .kill_on_drop(true);
    // Windows: the job's limits, and the child held suspended until it is
    // in its job with them on, so nothing it starts runs outside them. A
    // `keep` job's tree gets no CPU limit and no low priority: what it
    // leaves running stays in the job and would inherit them. Unix sets its
    // limits in the shell preamble above.
    let policy = chimaera_core::proc::TreePolicy {
        limits: chimaera_core::proc::JobLimits {
            memory_bytes: Some(AS_KB * 1024),
            cpu_seconds: (!keep).then(|| launch.wall.as_secs() + 30),
            below_normal_priority: !keep,
        },
        contain: true,
        ..chimaera_core::proc::TreePolicy::default()
    };
    policy.prepare(cmd.as_std_mut());
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            return Outcome {
                kept: None,
                exit: None,
                timed_out: false,
                cancelled: false,
                error: Some(format!("{} did not start: {err}", launch.program.display())),
            }
        }
    };
    // Windows: held off the reactor, since the resume walks a snapshot of
    // every thread on the machine. Unix only names the group.
    let held = match child.id() {
        #[cfg(windows)]
        Some(pid) => tokio::task::spawn_blocking(move || policy.take(pid))
            .await
            .unwrap_or_else(|e| Err(std::io::Error::other(e))),
        #[cfg(unix)]
        Some(pid) => policy.take(pid),
        None => Err(std::io::Error::other("the process ended before it started")),
    };
    let group = match held {
        Ok(tree) => Some(Arc::new(tree)),
        // Unix: no group to signal leaves the job running without one, as
        // a shell's own `ulimit`s still bound it.
        #[cfg(unix)]
        Err(_) => None,
        // A job the host can neither stop as a whole nor bound never runs.
        #[cfg(windows)]
        Err(err) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Outcome {
                kept: None,
                exit: None,
                timed_out: false,
                cancelled: false,
                error: Some(format!(
                    "{} could not be started in its limits: {err}",
                    launch.program.display()
                )),
            };
        }
    };
    if let (Some(slot), Some(g)) = (group_slot, &group) {
        *crate::lock(slot) = Some(g.clone());
    }
    let mut tasks = Vec::with_capacity(3);
    if let (Some(bytes), Some(mut stdin)) = (launch.stdin, child.stdin.take()) {
        tasks.push(tokio::spawn(async move {
            let _ = stdin.write_all(&bytes).await;
        }));
    }
    if let Some((out_file, err_file)) = files {
        tasks.push(copy_capped(child.stdout.take(), out_file));
        tasks.push(copy_capped(child.stderr.take(), err_file));
    }
    // Whether the tree was asked to stop: never on Windows, which has no
    // polite signal for it.
    let terminate = || group.as_ref().is_some_and(|g| g.terminate());
    let kill = || {
        if let Some(g) = &group {
            g.kill();
        }
    };
    let never = tokio::sync::Notify::new();
    let cancel = cancel.unwrap_or(&never);
    let mut timed_out = false;
    let mut cancelled = false;
    let status = tokio::select! {
        s = child.wait() => s.ok(),
        () = tokio::time::sleep(launch.wall) => { timed_out = true; None }
        () = cancel.notified() => { cancelled = true; None }
    };
    let status = match status {
        Some(s) => Some(s),
        None => {
            // A tree that was not asked (Windows) gets no grace: nothing
            // would tell it to finish, and it holds one of the job slots.
            let ended = if terminate() {
                tokio::time::timeout(TERM_GRACE, child.wait()).await.ok()
            } else {
                None
            };
            match ended {
                Some(s) => s.ok(),
                None => {
                    kill();
                    child.wait().await.ok()
                }
            }
        }
    };
    // Whatever the program left behind in its group goes too, unless it
    // may keep it (`keep`) and ended by itself, cleanly, in time.
    let kept = keep && !timed_out && !cancelled && status.is_some_and(|s| s.success());
    if !kept {
        kill();
    }
    // The job handle is let go with the job (a group id needs no closing);
    // a kept tree's handle moves to the kept list.
    #[cfg(windows)]
    if let Some(slot) = group_slot {
        *crate::lock(slot) = None;
    }
    settle(tasks, DRAIN_GRACE).await;
    Outcome {
        kept: if kept { group } else { None },
        exit: status.and_then(|s| s.code()),
        timed_out,
        cancelled,
        error: None,
    }
}

/// Wait at most `grace` for a job's pipe tasks, then abort what is left: a
/// process that escaped the group (`setsid`) can hold stdout open, or never
/// read its stdin, for as long as it lives.
async fn settle(tasks: Vec<tokio::task::JoinHandle<()>>, grace: Duration) {
    let aborts: Vec<_> = tasks.iter().map(|t| t.abort_handle()).collect();
    let all = async {
        for task in tasks {
            let _ = task.await;
        }
    };
    if tokio::time::timeout(grace, all).await.is_err() {
        for abort in aborts {
            abort.abort();
        }
    }
}

/// Copy a pipe into `file`, keeping `LOG_MAX` bytes and draining the rest
/// (a program never blocks on a full pipe).
fn copy_capped<R: tokio::io::AsyncRead + Unpin + Send + 'static>(
    pipe: Option<R>,
    file: std::fs::File,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let Some(mut pipe) = pipe else { return };
        let mut file = tokio::fs::File::from_std(file);
        let mut buf = vec![0u8; 64 << 10];
        let mut kept: u64 = 0;
        loop {
            match pipe.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let room = LOG_MAX.saturating_sub(kept) as usize;
                    if room > 0 {
                        let take = n.min(room);
                        if file.write_all(&buf[..take]).await.is_err() {
                            kept = LOG_MAX;
                        } else {
                            kept += take as u64;
                        }
                    }
                }
            }
        }
        let _ = file.flush().await;
    })
}

/// A tool's setup step (`toolchain::install`): its own program, in its
/// folder, with the host's login environment and the tool first on PATH;
/// the log beside it. Not queued: the user's click waits on it.
pub(crate) async fn run_setup(
    state: &Arc<AppState>,
    m: &Manifest,
    bin: &Path,
    cwd: &Path,
    program: &str,
    args: &[String],
) -> Result<(), String> {
    let setup = Arc::new(Setup {
        plugin: m.id.clone(),
        cancel: tokio::sync::Notify::new(),
        group: Mutex::new(None),
    });
    let jobs = &state.plugin_platform.jobs;
    // Registered before the check below: a block or a remove after it
    // cancels this step, one before it is what the check sees.
    crate::lock(&jobs.inner).setups.push(setup.clone());
    let result = setup_step(state, m, bin, cwd, program, args, &setup).await;
    crate::lock(&jobs.inner)
        .setups
        .retain(|s| !Arc::ptr_eq(s, &setup));
    result
}

async fn setup_step(
    state: &Arc<AppState>,
    m: &Manifest,
    bin: &Path,
    cwd: &Path,
    program: &str,
    args: &[String],
    setup: &Setup,
) -> Result<(), String> {
    // A download can take an hour: the plugin may have been blocked,
    // untrusted, updated or removed since the user asked for its tool.
    super::still_current(state, m, None)?;
    let env = login_env(state, None).await?;
    let path = absolute_path(
        env.iter()
            .find(|(k, _)| k == "PATH")
            .map_or("", |(_, v)| v.as_str()),
    );
    let mut job_env: Vec<(String, String)> =
        env.iter().filter(|(k, _)| k != "PATH").cloned().collect();
    job_env.push(("PATH".into(), prepend_path(bin, &path)));
    job_env.push(("TERM".into(), "dumb".into()));
    let exe = super::toolchain::tool_program(bin, program).await;
    if tokio::fs::metadata(&exe).await.is_err() {
        return Err(format!("{program} is not in the tool's folder"));
    }
    let (out, err) = {
        let cwd = cwd.to_path_buf();
        let program = program.to_string();
        tokio::task::spawn_blocking(move || {
            let open = |suffix: &str| {
                std::fs::File::options()
                    .create(true)
                    .append(true)
                    .open(cwd.join(format!(".chimaera-setup-{program}.{suffix}")))
            };
            Ok::<_, std::io::Error>((open("out")?, open("err")?))
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?
    };
    let launch = Launch {
        program: exe,
        args: args.to_vec(),
        cwd: cwd.to_path_buf(),
        env: job_env,
        stdin: None,
        wall: Duration::from_secs(WALL_MAX),
        output: cwd.to_path_buf(),
        keep: false,
    };
    tracing::info!(plugin = %m.id, %program, "plugin tool setup step");
    let outcome = run_process(launch, Some(&setup.cancel), Some(&setup.group), out, err).await;
    match (outcome.error, outcome.exit, outcome.timed_out) {
        (Some(err), _, _) => Err(err),
        _ if outcome.cancelled => Err(format!(
            "{program} was stopped: {} can't run here now",
            m.name
        )),
        (None, _, true) => Err(format!("{program} ran past {WALL_MAX} s")),
        (None, Some(0), false) => Ok(()),
        (None, code, false) => Err(format!(
            "{program} exited {}",
            code.map_or("on a signal".to_string(), |c| c.to_string())
        )),
    }
}

/// A job ended: its frame, and the plugin's `job-finished` if it declared it
/// and is still on in the job's workspace (a job stopped by a switch-off
/// must not start the plugin's next one).
async fn after(state: &Arc<AppState>, job: &Arc<Job>) {
    frame(state, job);
    let Some(m) = super::manifest(state, &job.plugin) else {
        return;
    };
    if !m.provides.hears(EventKind::JobFinished) {
        return;
    }
    let on = crate::lock(&state.workspaces)
        .get(&job.workspace)
        .is_some_and(|w| w.plugins_on.iter().any(|p| p == &job.plugin));
    if !on {
        return;
    }
    let s = job.status();
    let end = wit::JobEnd {
        id: job.id.clone(),
        exit: s.exit,
        timed_out: s.timed_out,
        duration_ms: s.duration_ms,
    };
    state
        .plugin_runtime
        .on_event(
            state,
            &m,
            &job.workspace,
            None,
            wit::Event::JobFinished(end),
        )
        .await;
}

/// A tool that answered `wait`: hold the agent's call until the job ends
/// (at most `TOOL_WAIT`), whether it did.
pub(crate) async fn tool_wait(state: &AppState, plugin: &str, job: &str) -> bool {
    wait(state, plugin, job, TOOL_WAIT).await
}

/// `GET /workspaces/{id}/jobs/{job}`: a job's state and where its output
/// is (`output:.jobs/<id>/…` in its plugin's output folder).
pub(crate) async fn status_route(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
    axum::extract::Path((ws, id)): axum::extract::Path<(String, String)>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    match state.plugin_platform.jobs.get(&id) {
        Some(job) if job.workspace == ws => {
            let mut v = job.json_for_windows();
            v["plugin"] = json!(job.plugin);
            axum::Json(v).into_response()
        }
        _ => super::not_found(&format!("job {id}")),
    }
}

/// `DELETE /workspaces/{id}/jobs/{job}`: the user's Stop.
pub(crate) async fn cancel_route(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
    axum::extract::Path((ws, id)): axum::extract::Path<(String, String)>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let jobs = &state.plugin_platform.jobs;
    match jobs.get(&id) {
        Some(job) if job.workspace == ws => {
            cancel(&state, &id);
            axum::Json(json!({"id": id, "cancelled": true})).into_response()
        }
        _ => super::not_found(&format!("job {id}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A Unix executable in an app bundle's folder.
    #[cfg(unix)]
    #[test]
    fn a_programs_usual_folder_is_searched_as_a_path() {
        use std::os::unix::fs::PermissionsExt;
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-also-{}-{}",
            std::process::id(),
            &chimaera_core::generate_token()[..8]
        ));
        let app = dir.join("Office.app/Contents/MacOS");
        std::fs::create_dir_all(&app).unwrap();
        let exe = app.join("soffice");
        std::fs::write(&exe, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let abs = super::super::platform::also_dir(&app.display().to_string()).unwrap();
        assert_eq!(on_path("soffice", &abs.display().to_string()), Some(exe));
        let home = super::super::platform::also_dir("~/Applications/X.app").unwrap();
        assert!(
            home.is_absolute() && home.ends_with("Applications/X.app"),
            "{home:?}"
        );
    }

    /// A change to what a capture depends on (the daemon's environment the
    /// registry watcher just changed, a profile edit) is another key, so the
    /// next job captures again instead of taking the old environment.
    #[test]
    fn the_jobs_env_key_follows_every_input() {
        let base = env_key("pwsh.exe", "$env:A = 1", b"env-1");
        assert_eq!(base, env_key("pwsh.exe", "$env:A = 1", b"env-1"));
        assert_ne!(base, env_key("pwsh.exe", "$env:A = 1", b"env-2"));
        assert_ne!(base, env_key("pwsh.exe", "$env:A = 2", b"env-1"));
        assert_ne!(base, env_key("powershell.exe", "$env:A = 1", b"env-1"));
        assert!(!base.contains("env-1"), "the inputs go in as a digest");
        // Unix has no inputs: the key is the shell and the prelude.
        assert_eq!(env_key("/bin/zsh", "x", b""), "/bin/zsh\u{0}x");
    }

    /// The key carries the daemon's environment as it is now: a variable
    /// the registry watcher sets changes the key the next job start looks up.
    #[cfg(windows)]
    #[test]
    fn a_changed_daemon_environment_is_another_jobs_key() {
        let shell = crate::launcher::login_shell();
        let before = env_key(&shell, "", &crate::environment::capture_inputs());
        let name = format!(
            "CHIMAERA_TEST_JOBS_ENV_{}",
            &chimaera_core::generate_token()[..8]
        );
        std::env::set_var(&name, "1");
        let after = env_key(&shell, "", &crate::environment::capture_inputs());
        std::env::remove_var(&name);
        assert_ne!(before, after);
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_job_keeps_the_systems_own_names() {
        let launcher = ["CHIMAERA_SESSION".to_string(), "TERM_PROGRAM".to_string()];
        for kept in [
            "ProgramFiles(x86)",
            "CommonProgramFiles(x86)",
            "Path",
            "TEMP",
        ] {
            assert!(windows_job_keeps(kept, &launcher), "{kept}");
        }
        for dropped in ["", "=C:", "CHIMAERA_HOME", "chimaera_x", "term_program"] {
            assert!(!windows_job_keeps(dropped, &launcher), "{dropped}");
        }
    }

    /// Windows: two `also` folders make one `;` list the search splits
    /// again, so the program in the second is found; a `/` folder (no
    /// drive) and a UNC one are never looked at.
    #[cfg(windows)]
    #[test]
    fn a_program_is_found_in_its_second_usual_folder() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-also-{}-{}",
            std::process::id(),
            &chimaera_core::generate_token()[..8]
        ));
        let (first, second) = (dir.join("first"), dir.join("second"));
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        std::fs::write(second.join("prog.exe"), b"MZ").unwrap();
        let also = [
            first.display().to_string(),
            "/opt/nowhere".to_string(),
            second.display().to_string(),
        ];
        let list = also_path(&also).unwrap();
        assert_eq!(std::env::split_paths(&list).count(), 2, "{list}");
        let found = on_path("prog", &list).unwrap();
        assert!(
            found.parent() == Some(second.as_path()) && found.ends_with("prog.exe"),
            "{found:?}"
        );
        assert!(super::super::platform::also_dir(r"/\host\share\bin").is_none());
        assert!(super::super::platform::also_dir("//host/share/bin").is_none());
        assert!(super::super::platform::also_dir("/opt/x").is_none());
        let home = super::super::platform::also_dir("~/AppData/Local/X").unwrap();
        assert!(home.is_absolute(), "{home:?}");
    }

    #[test]
    fn env_names_and_the_hosts_own() {
        assert!(valid_env_name("TEXINPUTS"));
        assert!(valid_env_name("max_print_line"));
        assert!(!valid_env_name("1X"));
        assert!(!valid_env_name("A-B"));
        for owned in [
            "PATH",
            "HOME",
            "LD_PRELOAD",
            "DYLD_INSERT_LIBRARIES",
            "CHIMAERA_X",
            "path",
            "Ld_Preload",
        ] {
            assert!(reserved(owned), "{owned}");
        }
        assert!(!reserved("TEXINPUTS"));
        assert!(!reserved("max_print_line"));
    }

    #[cfg(unix)]
    #[test]
    fn a_relative_path_entry_is_never_searched() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-onpath-{}-{}",
            std::process::id(),
            &chimaera_core::generate_token()[..8]
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("prog");
        std::fs::write(&exe, "#!/bin/sh\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let abs = dir.to_string_lossy().into_owned();
        assert_eq!(on_path("prog", &abs), Some(exe));
        // The same folder named relatively (never chdir in a test: they
        // share the process) is not searched.
        let cwd = std::env::current_dir().unwrap();
        let up = cwd.components().count();
        let relative = format!("{}{}", "../".repeat(up), abs.trim_start_matches('/'));
        assert!(Path::new(&cwd).join(&relative).join("prog").is_file());
        assert_eq!(on_path("prog", &format!(".:{relative}")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_jobs_path_keeps_only_absolute_entries() {
        assert_eq!(
            absolute_path(".:/opt/tex/bin::bin:/usr/bin:"),
            "/opt/tex/bin:/usr/bin"
        );
        assert_eq!(absolute_path(".:"), "/usr/local/bin:/usr/bin:/bin");
    }

    /// A pipe whose writer never closes (a process that left the job's
    /// group still holds it): its drain is aborted after the grace, never
    /// left reading for as long as that process lives.
    #[tokio::test]
    async fn a_drain_held_open_is_aborted_after_the_grace() {
        let (reader, _writer) = tokio::io::duplex(64);
        let file = tempfile_for("drain");
        let task = copy_capped(Some(reader), file);
        let abort = task.abort_handle();
        let started = Instant::now();
        settle(vec![task], Duration::from_millis(200)).await;
        assert!(started.elapsed() < Duration::from_secs(2));
        for _ in 0..50 {
            if abort.is_finished() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(abort.is_finished(), "the drain task outlived its grace");
    }

    /// A program that ignores SIGTERM gets SIGKILL `TERM_GRACE` later.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_job_that_ignores_sigterm_is_killed_after_the_grace() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-jobs-term-{}-{}",
            std::process::id(),
            &chimaera_core::generate_token()[..8]
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let launch = Launch {
            program: PathBuf::from("/bin/sh"),
            args: vec!["-c".into(), "trap '' TERM; sleep 30".into()],
            cwd: dir.clone(),
            env: vec![("PATH".into(), "/usr/bin:/bin".into())],
            stdin: None,
            wall: Duration::from_secs(1),
            output: dir.clone(),
            keep: false,
        };
        let started = Instant::now();
        let outcome = run_process(
            launch,
            None,
            None,
            tempfile_for("term-out"),
            tempfile_for("term-err"),
        )
        .await;
        let took = started.elapsed();
        assert!(outcome.timed_out);
        assert!(
            took >= TERM_GRACE && took < TERM_GRACE + Duration::from_secs(4),
            "stopped after {took:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn tempfile_for(label: &str) -> std::fs::File {
        let path = chimaera_core::test_support::temp_path(format!(
            "chimaera-jobs-{label}-{}-{}",
            std::process::id(),
            &chimaera_core::generate_token()[..8]
        ));
        let file = std::fs::File::create(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        file
    }

    /// Names the file [`job_limits_probe`] writes to; unset, the probe does
    /// nothing.
    #[cfg(windows)]
    const PROBE_OUT: &str = "CHIMAERA_TEST_JOB_PROBE_OUT";

    /// Run inside a job by [`a_windows_job_runs_under_its_limits`]: writes
    /// the limits of the job it is in and its own priority class, as
    /// `flags memory cpu_ticks priority`.
    #[cfg(windows)]
    #[test]
    #[ignore = "a fixture: run as a job's program by a_windows_job_runs_under_its_limits"]
    fn job_limits_probe() {
        use windows_sys::Win32::System::JobObjects::{
            JobObjectExtendedLimitInformation, QueryInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        };
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetPriorityClass};
        let Some(out) = std::env::var_os(PROBE_OUT) else {
            return;
        };
        // SAFETY: a zeroed struct of plain integers is a valid value.
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a null job asks for the calling process's own (innermost)
        // job; `info` is the struct this class fills and outlives the call.
        let ok = unsafe {
            QueryInformationJobObject(
                std::ptr::null_mut(),
                JobObjectExtendedLimitInformation,
                std::ptr::from_mut(&mut info).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                std::ptr::null_mut(),
            )
        };
        let line = if ok == 0 {
            format!("error {}", std::io::Error::last_os_error())
        } else {
            // SAFETY: the pseudo-handle of this process needs no closing.
            let priority = unsafe { GetPriorityClass(GetCurrentProcess()) };
            let basic = &info.BasicLimitInformation;
            format!(
                "{} {} {} {priority}",
                basic.LimitFlags, info.ProcessMemoryLimit, basic.PerJobUserTimeLimit
            )
        };
        std::fs::write(out, line).unwrap();
    }

    /// A Windows job's program runs under the Job Object limits the Unix
    /// preamble's `ulimit`s stand for: the address-space ceiling as a
    /// per-process memory limit, the CPU budget (wall + 30 s) and below
    /// normal priority; a `keep` job only the memory limit, since what it
    /// leaves running would inherit the rest. The program is this test
    /// binary, re-run as [`job_limits_probe`], so it reads the limits from
    /// inside the job.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_windows_job_runs_under_its_limits() {
        use windows_sys::Win32::System::JobObjects::{
            JOB_OBJECT_LIMIT_JOB_TIME, JOB_OBJECT_LIMIT_PRESERVE_JOB_TIME,
            JOB_OBJECT_LIMIT_PRIORITY_CLASS, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
        };
        use windows_sys::Win32::System::Threading::BELOW_NORMAL_PRIORITY_CLASS;
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-jobs-limits-{}-{}",
            std::process::id(),
            &chimaera_core::generate_token()[..8]
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let wall = Duration::from_secs(90);
        for keep in [false, true] {
            let out = dir.join(format!("limits-{keep}.txt"));
            let mut env: HashMap<String, String> = std::env::vars().collect();
            env.insert(PROBE_OUT.into(), out.display().to_string());
            let launch = Launch {
                program: std::env::current_exe().unwrap(),
                args: [
                    "--exact",
                    "plugins::jobs::tests::job_limits_probe",
                    "--ignored",
                    "--test-threads=1",
                ]
                .map(String::from)
                .to_vec(),
                cwd: dir.clone(),
                env: env.into_iter().collect(),
                stdin: None,
                wall,
                output: dir.clone(),
                keep,
            };
            let outcome = run_process(
                launch,
                None,
                None,
                tempfile_for("limits-out"),
                tempfile_for("limits-err"),
            )
            .await;
            assert_eq!(outcome.exit, Some(0), "keep {keep}: {:?}", outcome.error);
            if let Some(tree) = outcome.kept {
                tree.kill();
            }
            let line = std::fs::read_to_string(&out).unwrap();
            let fields: Vec<&str> = line.split(' ').collect();
            assert_eq!(fields.len(), 4, "keep {keep}: {line}");
            let flags: u32 = fields[0].parse().unwrap();
            let memory: u64 = fields[1].parse().unwrap();
            let cpu_ticks: i64 = fields[2].parse().unwrap();
            let priority: u32 = fields[3].parse().unwrap();
            assert_ne!(
                flags & JOB_OBJECT_LIMIT_PROCESS_MEMORY,
                0,
                "keep {keep}: {line}"
            );
            assert_eq!(memory, AS_KB * 1024, "keep {keep}: {line}");
            let timed = JOB_OBJECT_LIMIT_JOB_TIME | JOB_OBJECT_LIMIT_PRESERVE_JOB_TIME;
            if keep {
                assert_eq!(flags & timed, 0, "keep: no CPU budget: {line}");
                assert_eq!(flags & JOB_OBJECT_LIMIT_PRIORITY_CLASS, 0, "keep: {line}");
                // A child of a below-normal process starts below normal by
                // itself (GitHub's runner runs its steps so): the job's
                // flags above are what says the job set none.
                // SAFETY: the pseudo-handle of this process needs no closing.
                let own = unsafe {
                    windows_sys::Win32::System::Threading::GetPriorityClass(
                        windows_sys::Win32::System::Threading::GetCurrentProcess(),
                    )
                };
                if own != BELOW_NORMAL_PRIORITY_CLASS {
                    assert_ne!(priority, BELOW_NORMAL_PRIORITY_CLASS, "keep: {line}");
                }
            } else {
                assert_ne!(flags & timed, 0, "a CPU budget: {line}");
                assert_eq!(
                    cpu_ticks,
                    i64::try_from((wall.as_secs() + 30) * 10_000_000).unwrap(),
                    "{line}"
                );
                assert_ne!(flags & JOB_OBJECT_LIMIT_PRIORITY_CLASS, 0, "{line}");
                assert_eq!(priority, BELOW_NORMAL_PRIORITY_CLASS, "{line}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_jobs_path_keeps_absolute_folders_and_finds_by_pathext() {
        let system = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let system32 = format!(r"{system}\System32");
        let path = format!(r".;bin;;{system32};relative\x");
        assert_eq!(absolute_path(&path), system32);
        assert!(absolute_path(".;bin").contains("System32"));
        let found = on_path("cmd", &path).expect("cmd.exe on the absolute PATH");
        assert!(found
            .to_string_lossy()
            .to_ascii_lowercase()
            .ends_with("cmd.exe"));
        assert_eq!(on_path("cmd", ".;bin"), None);
        assert_eq!(
            prepend_path(Path::new(r"C:\tools"), "C:\\a;C:\\b"),
            r"C:\tools;C:\a;C:\b"
        );
    }

    /// A stop reaches what the program started, not just the program.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_cancelled_windows_job_ends_its_whole_tree() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-jobs-tree-{}-{}",
            std::process::id(),
            &chimaera_core::generate_token()[..8]
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let pid_file = dir.join("grandchild.pid");
        let script = format!(
            "$g = Start-Process -PassThru -NoNewWindow -FilePath ping.exe -ArgumentList '-n','120','127.0.0.1'; \
             Set-Content -Path '{}' -Value $g.Id; Start-Sleep 120",
            pid_file.display()
        );
        let launch = Launch {
            program: PathBuf::from("powershell.exe"),
            args: vec![
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-Command".into(),
                script,
            ],
            cwd: dir.clone(),
            env: std::env::vars().collect(),
            stdin: None,
            wall: Duration::from_secs(600),
            output: dir.clone(),
            keep: false,
        };
        let cancel = tokio::sync::Notify::new();
        let slot: TreeSlot = Mutex::new(None);
        let run = run_process(
            launch,
            Some(&cancel),
            Some(&slot),
            tempfile_for("tree-out"),
            tempfile_for("tree-err"),
        );
        tokio::pin!(run);
        let grandchild = loop {
            tokio::select! {
                _ = &mut run => panic!("the job ended on its own"),
                () = tokio::time::sleep(Duration::from_millis(100)) => {}
            }
            if let Some(pid) = std::fs::read_to_string(&pid_file)
                .ok()
                .and_then(|t| t.trim().parse::<u32>().ok())
            {
                break pid;
            }
        };
        assert!(chimaera_core::proc::pid_alive(grandchild));
        assert!(slot.lock().unwrap().is_some(), "kill_all can reach it");
        let asked = Instant::now();
        cancel.notify_one();
        let outcome = tokio::time::timeout(TERM_GRACE + Duration::from_secs(20), run)
            .await
            .expect("the cancel ends the job");
        assert!(outcome.cancelled);
        // Nothing asks a Windows job to finish, so there is no grace to wait.
        assert!(
            asked.elapsed() < TERM_GRACE,
            "the stop waited {:?}",
            asked.elapsed()
        );
        assert!(
            slot.lock().unwrap().is_none(),
            "the job handle was released"
        );
        let gone = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            !chimaera_core::proc::pid_alive(grandchild)
        });
        assert!(gone, "the grandchild outlived the cancel");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A `keep` job that exits cleanly leaves its Job Object running, kept
    /// for its plugin, and a block ends it.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_windows_keep_job_leaves_its_tree_until_the_plugin_is_blocked() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-jobs-keep-{}-{}",
            std::process::id(),
            &chimaera_core::generate_token()[..8]
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let pid_file = dir.join("left.pid");
        let script = format!(
            "$g = Start-Process -PassThru -NoNewWindow -FilePath ping.exe -ArgumentList '-n','120','127.0.0.1'; \
             Set-Content -Path '{}' -Value $g.Id; exit 0",
            pid_file.display()
        );
        let launch = Launch {
            program: PathBuf::from("powershell.exe"),
            args: vec![
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-Command".into(),
                script,
            ],
            cwd: dir.clone(),
            env: std::env::vars().collect(),
            stdin: None,
            wall: Duration::from_secs(60),
            output: dir.clone(),
            keep: true,
        };
        let outcome = run_process(
            launch,
            None,
            None,
            tempfile_for("keep-out"),
            tempfile_for("keep-err"),
        )
        .await;
        assert_eq!(outcome.exit, Some(0), "{:?}", outcome.error);
        let tree = outcome.kept.expect("a clean keep job leaves its tree");
        let left: u32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(chimaera_core::proc::pid_alive(left));
        let jobs = Jobs::default();
        assert!(jobs.keep_group("p", tree));
        assert_eq!(jobs.kept_count("p"), 1);
        jobs.end_kept("p");
        assert_eq!(jobs.kept_count("p"), 0);
        let gone = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            !chimaera_core::proc::pid_alive(left)
        });
        assert!(gone, "what the job kept outlived the block");
    }

    #[cfg(unix)]
    #[test]
    fn the_preamble_never_interpolates_the_program() {
        let p = preamble(Duration::from_secs(60), false);
        assert!(p.contains("ulimit -t 90"));
        assert!(p.contains(r#""$0" "$@""#));
        assert!(!p.contains("{"));
        // A job that may leave a connection behind: no CPU limit, no nice.
        let k = preamble(Duration::from_secs(60), true);
        assert!(!k.contains("ulimit -t") && !k.contains("nice"), "{k}");
        assert!(k.contains("ulimit -v") && k.contains(r#"exec "$0" "$@""#));
    }
}
