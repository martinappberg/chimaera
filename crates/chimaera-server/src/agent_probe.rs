//! Ask the agents themselves: what plugins, skills and hooks does each agent
//! CLI have on this host? Chimaera never re-derives an agent's discovery
//! rules — it asks the agent (plan §6: "always from the agent").
//!
//! - claude: `claude plugin list --json` (a stable, documented JSON) and
//!   `claude plugin details <id>` (human text — only the totals are read,
//!   and an unparseable line is simply omitted).
//! - codex: a SHORT-LIVED `codex app-server` over stdio JSON-RPC
//!   (`skills/list`, `hooks/list`, `config/batchWrite`) — no model call, no
//!   thread. Wire facts live-probed 2026-09-25 on codex 0.153 (PROTOCOL.md).
//!
//! Login-node discipline: every child runs in the environment the TUI sees
//! (one login shell + the Environment prelude, captured once and reused:
//! `probe_env`), time-boxed, output-capped, `kill_on_drop`. Probes share
//! one daemon-wide gate ([`gate`]): ONE at a time on a cluster login node
//! (or while the placement is unknown), up to [`GATE_WIDE`] side by side
//! elsewhere — never one per window: three windows on the Plugins tab join
//! one probe per answer (`answers.rs`).
//!
//! Probes run under the user's Environment prelude, like sessions do — on
//! HPC hosts `module load` is how claude and node reach PATH at all. Both
//! agents are asked in the workspace (claude's `plugin list` reports
//! project and local scopes from its cwd) under host ⊕ workspace, and each
//! answer is cached per workspace.
//!
//! Answers are stale-while-revalidate (`answers.rs`): a route answers at
//! once with what the daemon has, of any age up to [`STALE_MAX`], and an
//! answer older than [`CACHE_TTL`] (or one from before the user's re-check)
//! starts ONE background probe that every reader joins. A real change (an
//! install, a hook trust) drops the answers instead. A route asked with
//! `partial=true` answers as soon as one agent beyond the caller's `have`
//! has something new, marking the rest `pending` / `refreshing`; without
//! it, a route waits for every agent until [`ROUTE_BUDGET`], as before.

use std::collections::{BTreeMap, HashMap};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use crate::agents::AgentKind;
use crate::AppState;

pub(crate) mod actions;
mod answers;
pub(crate) mod connections;
mod extensions;
pub(crate) mod probe_env;
pub(crate) mod sandbox;
pub(crate) mod usage;

pub(crate) use answers::ProbeQuery;

/// How long an answer is fresh: an older one is still served, and starts a
/// background probe (stale-while-revalidate).
const CACHE_TTL: Duration = Duration::from_secs(60);
/// How long an answer is served at all; past it the agent is asked cold.
const STALE_MAX: Duration = Duration::from_secs(6 * 60 * 60);
/// Cached answers, whatever their age: keys are per workspace and agent.
const CACHE_MAX: usize = 128;
/// Probes side by side on a host that isn't a cluster login node.
const GATE_WIDE: u32 = 3;
/// What a route waits for its agents. The client gives up at 65 s
/// (`AGENT_PROBE_TIMEOUT_MS`, `fetchConnections`); the rest of a route is
/// local work.
const ROUTE_BUDGET: Duration = Duration::from_secs(50);
const CLI_TIMEOUT: Duration = Duration::from_secs(20);
const CLI_OUTPUT_CAP: usize = 4 * 1024 * 1024;
const RPC_TIMEOUT: Duration = Duration::from_secs(15);
/// One JSON-RPC response line (skills lists can be large, never unbounded).
const RPC_LINE_CAP: usize = 8 * 1024 * 1024;
/// Plugins whose `details` we ask claude for.
const DETAILS_MAX: usize = 12;
/// The whole `details` batch; sections finished by then still count.
const DETAILS_TIMEOUT: Duration = Duration::from_secs(45);
/// Every `claude plugin details` in one shell. Ids and the binary arrive
/// as positional arguments, never as shell source. Each marker starts its
/// own line (the leading newline) and carries the probe's random nonce, so
/// no text a plugin ships can open, close or re-attribute a section.
#[cfg(unix)]
const DETAILS_SCRIPT: &str = r#"nonce=$1 bin=$2
shift 2
i=0
for id in "$@"; do
    printf '\n\036%s start %d\n' "$nonce" "$i"
    "$bin" plugin details "$id"
    status=$?
    printf '\n\036%s end %d %d\n' "$nonce" "$i" "$status"
    i=$((i + 1))
done
"#;
/// SKILL.md frontmatter read budget.
const SKILL_HEAD: u64 = 8 * 1024;
/// Skills listed per scanned directory.
const SKILLS_PER_DIR: usize = 200;
/// A plugin's hooks.json read for the "what it runs" line.
const HOOKS_JSON_MAX: u64 = 256 * 1024;

/// One cached answer: when it landed, under which generation, and its
/// sequence number (what a partial reader's `have` names).
struct Entry {
    at: Instant,
    generation: u64,
    seq: u64,
    value: Value,
    /// Landed by a probe that isn't done (claude's list ahead of its
    /// details): a partial reader shows it, a full one waits on.
    provisional: bool,
}

#[derive(Default)]
pub(crate) struct ProbeState {
    cache: Mutex<HashMap<String, Entry>>,
    /// The probe running for each key, joined by every reader (answers.rs).
    flights: Mutex<HashMap<String, answers::Flight>>,
    generation: AtomicU64,
    /// Bumped by every landed answer; never reused, so a reader's `have`
    /// names one answer.
    seq: AtomicU64,
    /// Woken when an answer lands or the cache changes: a waiting route
    /// looks again.
    landed: tokio::sync::Notify,
    changed_epoch: AtomicU64,
    connection_auth: connections::AuthState,
    /// Probe environments, captured once and reused (`probe_env`).
    envs: probe_env::Envs,
    gate: Gate,
    /// `claude plugin details` totals per installed copy ([`details_key`]).
    details: Mutex<HashMap<String, (Instant, Totals)>>,
    /// Codex's Windows sandbox reading and setup (`sandbox`).
    pub(crate) sandbox: sandbox::SandboxState,
}

/// Daemon-wide: the agent CLI probes in flight ([`gate`]). Held by the
/// daemon's state, not the process: one daemon, one gate.
pub(crate) struct Gate(tokio::sync::Semaphore);

impl Default for Gate {
    fn default() -> Self {
        Gate(tokio::sync::Semaphore::new(GATE_WIDE as usize))
    }
}

/// A probe's turn at the gate. On a cluster login node — or while the
/// placement isn't known yet — one probe holds the whole gate (shared hosts:
/// no fan-out of CLIs, each of which may start MCP servers or an
/// app-server); in a Slurm job or on a host that isn't a cluster, up to
/// [`GATE_WIDE`] agents' probes run side by side, so one slow agent doesn't
/// queue every other agent's answer behind it.
pub(crate) async fn gate(state: &AppState) -> tokio::sync::SemaphorePermit<'_> {
    let shared_host = shared_host(state);
    let want = if shared_host { GATE_WIDE } else { 1 };
    let started = Instant::now();
    let permit = state
        .probes
        .gate
        .0
        .acquire_many(want)
        .await
        .expect("the probe gate is never closed");
    let waited = started.elapsed();
    if waited > Duration::from_millis(5) {
        tracing::debug!(
            ms = waited.as_millis() as u64,
            shared_host,
            "agent probe waited for the gate"
        );
    }
    permit
}

/// A cluster login node, or a host whose placement isn't known yet: probes
/// keep to one at a time there. Both are false inside a Slurm job.
fn shared_host(state: &AppState) -> bool {
    state.compute.is_login_node() || state.compute.login_node_unknown()
}

/// The claude answer's cache key prefix (`claude:<workspace>`).
const CLAUDE_KEY: &str = "claude:";

/// Whether `kind` was found here, from the last detection only (never a new
/// one): an unanswered probe's row must not invent an agent.
fn maybe_available(state: &AppState, kind: AgentKind) -> bool {
    if let Some(found) = crate::lock(&state.agent_bins).get(&kind) {
        return found.path.is_ok();
    }
    // A recent miss: not installed, so no "still answering" line for it.
    !crate::lock(&state.agent_misses).contains_key(&kind)
}

/// The row text for an agent that hasn't answered by the route's deadline.
fn still_answering(kind: AgentKind) -> String {
    format!(
        "{} is still answering. Its answer appears on the next check.",
        kind.product_name()
    )
}

impl ProbeState {
    /// The answer for `key` while it is fresh and from the current
    /// generation (what `/usage` serves; the routes read [`answers`]).
    fn get(&self, key: &str) -> Option<Value> {
        let current = self.generation.load(Ordering::Relaxed);
        crate::lock(&self.cache)
            .get(key)
            .filter(|e| e.at.elapsed() < CACHE_TTL && e.generation == current)
            .map(|e| e.value.clone())
    }

    /// Keep `value` as `key`'s answer, unless the truth changed since the
    /// probe began (`generation`): an install may finish while a CLI probe
    /// is still in flight, and its old result must not refill the cache.
    fn put(&self, key: &str, value: Value, generation: u64) -> bool {
        self.land(key, value, generation, false)
    }

    fn land(&self, key: &str, value: Value, generation: u64, provisional: bool) -> bool {
        {
            let mut cache = crate::lock(&self.cache);
            if self.generation.load(Ordering::Relaxed) != generation {
                return false;
            }
            if cache.len() > CACHE_MAX / 2 {
                cache.retain(|_, e| e.at.elapsed() < STALE_MAX);
            }
            while cache.len() >= CACHE_MAX && !cache.contains_key(key) {
                let Some(oldest) = cache
                    .iter()
                    .min_by_key(|(_, e)| e.at)
                    .map(|(k, _)| k.clone())
                else {
                    break;
                };
                cache.remove(&oldest);
            }
            let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
            cache.insert(
                key.to_string(),
                Entry {
                    at: Instant::now(),
                    generation,
                    seq,
                    value,
                    provisional,
                },
            );
        }
        self.landed.notify_waiters();
        true
    }

    /// Forget everything (an install or trust write just changed the truth):
    /// no stale answer is served after this.
    pub(crate) fn invalidate(&self) {
        {
            let mut cache = crate::lock(&self.cache);
            self.generation.fetch_add(1, Ordering::Relaxed);
            cache.clear();
        }
        self.landed.notify_waiters();
    }

    /// Tests: every cached answer is `by` older (past [`CACHE_TTL`]: stale).
    #[cfg(test)]
    pub(crate) fn age_for_tests(&self, by: Duration) {
        for entry in crate::lock(&self.cache).values_mut() {
            entry.at = entry.at.checked_sub(by).unwrap_or(entry.at);
        }
    }

    /// Tests: probes running now.
    #[cfg(test)]
    pub(crate) fn flights_for_tests(&self) -> usize {
        crate::lock(&self.flights).len()
    }

    /// Tests: take every gate slot (a probe queued behind it waits).
    #[cfg(test)]
    pub(crate) async fn hold_gate_for_tests(&self) -> tokio::sync::SemaphorePermit<'_> {
        self.gate.0.acquire_many(GATE_WIDE).await.unwrap()
    }

    /// The user's re-check: every answer stays servable but is asked again,
    /// and a probe that began before it can't land.
    pub(crate) fn refresh(&self) {
        {
            let _cache = crate::lock(&self.cache);
            self.generation.fetch_add(1, Ordering::Relaxed);
        }
        self.landed.notify_waiters();
    }

    /// A write changed agent plugins/hooks. Explicit refreshes invalidate
    /// only the cache: broadcasting those would cause a refetch loop.
    pub(crate) fn changed(&self) {
        self.invalidate();
        self.changed_epoch.fetch_add(1, Ordering::Relaxed);
    }

    /// Background agent-plugin jobs started or were acknowledged: advance
    /// the epoch so windows refetch, keeping every cached answer (the jobs
    /// are merged into the report at response time).
    pub(crate) fn announce(&self) {
        self.changed_epoch.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn changed_epoch(&self) -> u64 {
        self.changed_epoch.load(Ordering::Relaxed)
    }

    /// The scope the cached claude answers report for plugin `id`, when it
    /// is one `claude plugin update -s` takes and the only one they report
    /// (in every workspace asked: each is cached under its own key).
    /// Never asks claude: no fresh answer, or copies at several scopes,
    /// leave the choice to claude's own scope detection.
    pub(crate) fn claude_scope(&self, id: &str) -> Option<String> {
        let answers: Vec<Value> = crate::lock(&self.cache)
            .iter()
            .filter(|(key, e)| key.starts_with(CLAUDE_KEY) && e.at.elapsed() < CACHE_TTL)
            .map(|(_, e)| e.value.clone())
            .collect();
        let scopes: std::collections::BTreeSet<&str> = answers
            .iter()
            .filter_map(|probe| probe.get("plugins")?.as_array())
            .flatten()
            .filter(|p| p.get("id").and_then(Value::as_str) == Some(id))
            .filter_map(|p| p.get("scope").and_then(Value::as_str))
            .collect();
        let mut only = scopes.into_iter();
        match (only.next(), only.next()) {
            (Some(scope @ ("user" | "project" | "local")), None) => Some(scope.to_string()),
            _ => None,
        }
    }
}

/// One probe's Environment prelude file. It lives exactly as long as the
/// probe; removal is best effort and never on the reactor. On Windows it
/// also holds what running the file set, for the probe's commands.
pub(crate) struct ProbePrelude {
    path: Option<PathBuf>,
    /// What the prelude (and the PowerShell profiles before it) set; None
    /// when it did not apply, which is what the probe then gets: it is not
    /// run again under another key.
    #[cfg(windows)]
    applied: Option<Arc<crate::environment::PreludeEnv>>,
}

impl ProbePrelude {
    /// `workspace` None = the host scope alone. A failed write is "no
    /// prelude", never a failed probe — the same degrade sessions get.
    pub(crate) async fn write(state: &Arc<AppState>, workspace: Option<&str>) -> Self {
        let state = Arc::clone(state);
        let workspace = workspace.map(str::to_string);
        // The guard is made where the file is: if this future is dropped
        // before the write lands, the finished task's output (the guard) is
        // dropped with it, and the file goes.
        #[cfg_attr(not(windows), allow(unused_mut))]
        let mut prelude = tokio::task::spawn_blocking(move || {
            ProbePrelude::at(crate::environment::materialize_probe_prelude(
                &state,
                workspace.as_deref(),
            ))
        })
        .await
        .unwrap_or_else(|_| ProbePrelude::none());
        // Windows runs it here, once per prelude text (reused after), for
        // `base_command` to lay over each command. Dropped mid-run, the
        // guard removes the file.
        #[cfg(windows)]
        if let Some(path) = prelude.path() {
            prelude.applied = crate::environment::run_probe_prelude(path).await;
        }
        // Every probe holds one of these before it builds its command, so
        // this is where the login shell's environment is made ready for
        // `base_command`.
        crate::shell_env::ready().await;
        prelude
    }

    fn at(path: Option<PathBuf>) -> Self {
        ProbePrelude {
            path,
            #[cfg(windows)]
            applied: None,
        }
    }

    /// No prelude file: a probe whose environment is reused needs none.
    pub(crate) fn none() -> Self {
        ProbePrelude::at(None)
    }

    pub(crate) fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// What the prelude set (Windows), None when there is no file or it did
    /// not apply.
    #[cfg(windows)]
    pub(crate) fn applied(&self) -> Option<&Arc<crate::environment::PreludeEnv>> {
        self.applied.as_ref()
    }

    /// Lay what the prelude set over a spawn's additions `env`, as
    /// `environment::overlay_prelude` does for a session, without running
    /// the file again (Windows). Unix: nothing to do, the spawn's login
    /// shell sources the file `CHIMAERA_PRELUDE` names.
    pub(crate) fn overlay(&self, env: &mut Vec<(String, String)>) {
        #[cfg(windows)]
        if let Some(applied) = &self.applied {
            applied.overlay(env, &std::env::var("PATH").unwrap_or_default());
        }
        #[cfg(not(windows))]
        let _ = env;
    }
}

impl Drop for ProbePrelude {
    fn drop(&mut self) {
        let Some(path) = self.path.take() else {
            return;
        };
        match tokio::runtime::Handle::try_current() {
            Ok(rt) => {
                rt.spawn_blocking(move || crate::environment::remove_prelude_path(&path));
            }
            Err(_) => crate::environment::remove_prelude_path(&path),
        }
    }
}

pub(crate) fn wrapped(bin: &Path, args: &[&str]) -> Vec<String> {
    let mut argv = vec![bin.to_string_lossy().into_owned()];
    argv.extend(args.iter().map(|a| a.to_string()));
    crate::launcher::wrap_login_shell(&crate::launcher::login_shell(), argv)
}

pub(crate) fn base_command(
    argv: &[String],
    cwd: Option<&Path>,
    prelude: Option<&ProbePrelude>,
) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::from(chimaera_core::proc::command(&argv[0]));
    cmd.args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // Every session spawn's env hygiene (`api::spawn_env_remove`): the
    // daemon's own launcher markers (a daemon started inside Claude Code)
    // must not make the probe a nested child session, and an inherited
    // prelude pair (a daemon started in a chimaera terminal) must neither
    // suppress this probe's prelude nor run another session's.
    // A probe reads; it never updates an install. agy's updater would
    // otherwise spawn from a `/usage` read and overwrite the binary it was
    // started from (a managed activation link included), whoever owns it.
    // Windows: what the prelude set, captured when the `ProbePrelude` was
    // written; nothing there sources the file.
    let mut env: Vec<(String, String)> = prelude
        .and_then(ProbePrelude::path)
        .filter(|_| cfg!(unix))
        .map(|path| ("CHIMAERA_PRELUDE".to_string(), path.display().to_string()))
        .into_iter()
        .chain([crate::runtimes::agy_no_self_update()])
        .collect();
    // The same rc exports a chat gets (`CLAUDE_CONFIG_DIR`, a proxy): a probe
    // that read a different environment would answer for a different install.
    crate::shell_env::overlay_current(&mut env);
    if let Some(prelude) = prelude {
        prelude.overlay(&mut env);
    }
    for name in crate::api::spawn_env_remove(&env) {
        cmd.env_remove(name);
    }
    cmd.envs(env);
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }
    cmd
}

/// Run a CLI to completion: stdout capped (over the cap is an error, never a
/// silently truncated JSON), stderr tail kept for the error message.
async fn run_bounded(mut cmd: tokio::process::Command, name: &str) -> Result<String, String> {
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("could not start {name}: {e}"))?;
    let mut stdout = child.stdout.take().ok_or("no stdout")?;
    let mut stderr = child.stderr.take().ok_or("no stderr")?;
    let work = async {
        // Both pipes at once: a CLI that fills stderr before closing stdout
        // would otherwise block on its write while we wait for stdout's EOF.
        // Past the cap stderr is drained unkept, so it can never block.
        let mut out = Vec::new();
        let mut err = Vec::new();
        let read_out = async {
            (&mut stdout)
                .take(CLI_OUTPUT_CAP as u64 + 1)
                .read_to_end(&mut out)
                .await
                .map_err(|e| e.to_string())
        };
        let read_err = async {
            let _ = (&mut stderr).take(8 * 1024).read_to_end(&mut err).await;
            let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
        };
        let (read, ()) = tokio::join!(read_out, read_err);
        read?;
        let status = child.wait().await.map_err(|e| e.to_string())?;
        Ok::<_, String>((out, err, status))
    };
    let (out, err, status) = tokio::time::timeout(CLI_TIMEOUT, work)
        .await
        .map_err(|_| "timed out".to_string())??;
    if out.len() > CLI_OUTPUT_CAP {
        return Err("output over the size cap".to_string());
    }
    if !status.success() {
        let tail = String::from_utf8_lossy(&err);
        return Err(crate::timeline::cap(tail.trim(), 300));
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// Kills a batch's whole process group (Windows: its Job Object) when
/// dropped: the shell AND the call it has in flight, which `kill_on_drop`
/// (the shell alone) misses — a `claude` hung on a stalled NFS read would
/// outlive the probe on a shared login node. Dropped before the shell is
/// reaped, so the group id can't have been reused.
pub(crate) struct GroupKill(Option<chimaera_core::proc::ProcessTree>);

impl GroupKill {
    /// The tree of `child`, spawned from a command given [`own_tree`].
    pub(crate) fn of(child: &tokio::process::Child) -> Self {
        Self(
            child
                .id()
                .and_then(|pid| chimaera_core::proc::TreePolicy::default().take(pid).ok()),
        )
    }
}

impl Drop for GroupKill {
    fn drop(&mut self) {
        if let Some(tree) = &self.0 {
            tree.kill();
        }
    }
}

/// Make `cmd`'s child lead its own kill tree ([`GroupKill::of`] takes it).
pub(crate) fn own_tree(cmd: &mut tokio::process::Command) -> &mut tokio::process::Command {
    chimaera_core::proc::TreePolicy::default().prepare(cmd.as_std_mut());
    cmd
}

/// Run a batch under one overall deadline and return the stdout that
/// arrived before it (or before the cap) — partial by design: the caller
/// trusts only sections whose end marker made it in. Once reading stops
/// (the shell would block on a full pipe past the cap), or if the probe is
/// abandoned, the batch's process group is ended: killed at once when the
/// batch was exec'd directly, but hung up on first when it runs under a
/// login shell (`login_shell`: the probe environment couldn't be captured),
/// since an rc tool killed mid-work leaves its lock for every later shell
/// start to wait out (`launcher::end_shell_group`).
#[cfg(unix)]
async fn run_until(mut cmd: tokio::process::Command, limit: Duration, login_shell: bool) -> String {
    // Each call's failure is in its end marker's status; nothing reads stderr.
    cmd.stderr(Stdio::null());
    // Its own group: the login shell execs into the batch shell, whose
    // children are the calls (see `GroupKill`).
    own_tree(&mut cmd);
    // A detached daemon's ignored SIGHUP would make the hang-up a no-op.
    if login_shell {
        crate::launcher::default_signals(&mut cmd);
    }
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            tracing::debug!(%err, "agent probe batch did not start");
            return String::new();
        }
    };
    // Declared after `child`, so on an abandoned probe they drop first; only
    // one of them holds the group.
    let (kill, shell) = if login_shell {
        (
            GroupKill(None),
            crate::launcher::ShellProbeGroup::of(&child),
        )
    } else {
        (
            GroupKill::of(&child),
            crate::launcher::ShellProbeGroup(None),
        )
    };
    let Some(mut stdout) = child.stdout.take() else {
        return String::new();
    };
    let deadline = tokio::time::Instant::now() + limit;
    let mut out = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    // `read` is cancel-safe: the deadline never loses bytes already read.
    let mut ended = read_until(&mut stdout, &mut out, &mut chunk, deadline).await;
    let child = if login_shell {
        // Reaped by its own task after the grace; no caller waits on it.
        crate::launcher::end_shell_group(shell, child);
        None
    } else {
        drop(kill);
        let _ = child.start_kill();
        Some(child)
    };
    if !ended {
        // What the batch wrote before it was stopped is still in the pipe:
        // keep it (a section that ended just before the deadline counts).
        // Once every writer is gone EOF follows the last byte; bounded all
        // the same (a hung-up shell may still be cleaning up), by a short
        // grace and the cap.
        let grace = tokio::time::Instant::now() + DRAIN_GRACE;
        ended = read_until(&mut stdout, &mut out, &mut chunk, grace).await;
    }
    if let Some(mut child) = child {
        let _ = child.wait().await;
    }
    tracing::debug!(
        complete = ended,
        bytes = out.len(),
        "agent probe batch read"
    );
    String::from_utf8_lossy(&out).into_owned()
}

/// How long a stopped batch's pipe is drained.
#[cfg(unix)]
const DRAIN_GRACE: Duration = Duration::from_millis(250);

/// Read into `out` until EOF (true), the cap, an error or `until` (false).
#[cfg(unix)]
async fn read_until(
    stdout: &mut tokio::process::ChildStdout,
    out: &mut Vec<u8>,
    chunk: &mut [u8],
    until: tokio::time::Instant,
) -> bool {
    while out.len() < CLI_OUTPUT_CAP {
        match tokio::time::timeout_at(until, stdout.read(chunk)).await {
            Ok(Ok(0)) => return true,
            Ok(Ok(n)) => {
                let keep = n.min(CLI_OUTPUT_CAP - out.len());
                out.extend_from_slice(&chunk[..keep]);
            }
            _ => return false,
        }
    }
    false
}

/// A short-lived codex app-server: initialize once, then requests.
struct CodexRpc {
    // Drop the process group before reaping the leader (PID reuse).
    group: GroupKill,
    child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
    stdout: BufReader<tokio::process::ChildStdout>,
    next_id: u64,
}

impl CodexRpc {
    async fn open(bin: &Path, cwd: &Path, prelude: Option<&ProbePrelude>) -> Result<Self, String> {
        let argv = wrapped(bin, &["app-server"]);
        Self::start(base_command(&argv, Some(cwd), prelude)).await
    }

    /// An app-server from a probe's [`probe_env::Launch`].
    async fn launch(launch: &probe_env::Launch, bin: &Path, cwd: &Path) -> Result<Self, String> {
        Self::start(launch.cli(bin, &["app-server"], Some(cwd))).await
    }

    async fn start(mut cmd: tokio::process::Command) -> Result<Self, String> {
        let started = Instant::now();
        own_tree(cmd.stdin(Stdio::piped()).stderr(Stdio::null()));
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("could not start codex app-server: {e}"))?;
        let group = GroupKill::of(&child);
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let mut rpc = CodexRpc {
            group,
            child,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 0,
        };
        rpc.request(
            "initialize",
            json!({
                "clientInfo": {"name": "chimaera", "title": "Chimaera",
                    "version": chimaera_core::VERSION},
                "capabilities": {"experimentalApi": true},
            }),
        )
        .await?;
        rpc.send(&json!({"method": "initialized"})).await?;
        tracing::debug!(
            ms = started.elapsed().as_millis() as u64,
            "codex app-server initialized"
        );
        Ok(rpc)
    }

    async fn send(&mut self, msg: &Value) -> Result<(), String> {
        let mut line = msg.to_string();
        line.push('\n');
        self.stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|e| format!("codex app-server write failed: {e}"))
    }

    /// One request → its result (an `error` frame is an Err). Notifications
    /// and non-JSON lines (a chatty login profile) are skipped.
    async fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({"id": id, "method": method, "params": params}))
            .await?;
        let read = async {
            for _ in 0..1024 {
                let Some(line) = read_rpc_line(&mut self.stdout)
                    .await
                    .map_err(|e| format!("codex app-server read failed: {e}"))?
                else {
                    return Err("codex app-server closed".to_string());
                };
                let Ok(msg) = serde_json::from_slice::<Value>(&line) else {
                    continue;
                };
                if msg.get("id").and_then(Value::as_u64) != Some(id) {
                    continue;
                }
                if let Some(err) = msg.get("error") {
                    return Err(format!(
                        "codex {method}: {}",
                        err.get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("error")
                    ));
                }
                return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
            }
            Err("too many codex notifications".to_string())
        };
        tokio::time::timeout(RPC_TIMEOUT, read)
            .await
            .map_err(|_| format!("codex {method} timed out"))?
    }

    async fn close(mut self) {
        drop(self.group);
        let _ = self.child.start_kill();
        let _ = self.child.wait().await;
    }
}

/// Bound the allocation before reading an agent-controlled JSON-RPC frame.
async fn read_rpc_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
) -> std::io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    loop {
        let chunk = reader.fill_buf().await?;
        if chunk.is_empty() {
            return Ok((!line.is_empty()).then_some(line));
        }
        let n = chunk
            .iter()
            .position(|b| *b == b'\n')
            .map_or(chunk.len(), |i| i + 1);
        if line.len() + n > RPC_LINE_CAP {
            return Err(std::io::Error::other("codex answer over the size cap"));
        }
        let end = chunk[n - 1] == b'\n';
        line.extend_from_slice(&chunk[..n]);
        reader.consume(n);
        if end {
            return Ok(Some(line));
        }
    }
}

type Found = (PathBuf, Option<String>, crate::runtime_retention::Usage);

async fn bin_of(state: &AppState, kind: AgentKind) -> Result<Found, String> {
    let det = crate::launcher::detect(state, kind, false).await;
    retain(state, kind, det).await
}

/// [`bin_of`] for the Extensions probes: a recent detection miss is served
/// as the catalog's read serves it (`launcher::detect_for_catalog`), so an
/// agent that isn't installed costs no login shell per read — the user's
/// re-check forgets the misses (`refresh_probes`). Never under the gate.
async fn probe_bin(state: &AppState, kind: AgentKind) -> Result<Found, String> {
    let started = Instant::now();
    let det = crate::launcher::detect_for_catalog(state, kind, false).await;
    tracing::debug!(
        agent = kind.as_str(),
        found = det.path.is_ok(),
        ms = started.elapsed().as_millis() as u64,
        "agent probe detection"
    );
    retain(state, kind, det).await
}

async fn retain(
    state: &AppState,
    kind: AgentKind,
    det: crate::launcher::AgentDetection,
) -> Result<Found, String> {
    match det.path {
        Ok(path) => {
            let (usage, mut bins) =
                crate::runtime_retention::acquire(state, Some(kind), vec![path])
                    .await
                    .map_err(|error| error.to_string())?;
            Ok((bins.remove(0), det.version, usage))
        }
        Err(err) => Err(err),
    }
}

// ---------------------------------------------------------------- claude

/// `claude plugin details` totals: "Skills (10)", "Hooks (3)",
/// "Always-on:   ~1,086 tok". Human text — anything unparseable is None.
fn parse_claude_details(text: &str) -> (Option<u64>, Option<u64>, Option<u64>) {
    let count_after = |label: &str| {
        text.lines().find_map(|l| {
            let l = l.trim_start();
            let rest = l.strip_prefix(label)?.trim_start().strip_prefix('(')?;
            rest.split(')').next()?.trim().parse::<u64>().ok()
        })
    };
    let tokens = text.lines().find_map(|l| {
        let rest = l.trim_start().strip_prefix("Always-on:")?;
        let digits: String = rest
            .chars()
            .skip_while(|c| !c.is_ascii_digit())
            .take_while(|c| c.is_ascii_digit() || *c == ',')
            .filter(char::is_ascii_digit)
            .collect();
        digits.parse::<u64>().ok()
    });
    (count_after("Skills"), count_after("Hooks"), tokens)
}

/// [`DETAILS_SCRIPT`]'s output → each asked id's text, in ask order. Only
/// sections that carry this probe's nonce on both markers and ended with
/// status 0 count; anything else (the login profile's chatter, a forged
/// marker, a section cut off by the deadline) is None or plain text.
#[cfg(any(unix, test))]
fn split_details(out: &str, nonce: &str, count: usize) -> Vec<Option<String>> {
    let start = format!("\u{1e}{nonce} start ");
    let end = format!("\u{1e}{nonce} end ");
    let mut sections = vec![None; count];
    let mut open: Option<(usize, String)> = None;
    for line in out.lines() {
        if let Some(rest) = line.strip_prefix(&start) {
            open = rest
                .parse::<usize>()
                .ok()
                .filter(|&i| i < count)
                .map(|i| (i, String::new()));
        } else if let Some(rest) = line.strip_prefix(&end) {
            let mut fields = rest.split(' ');
            let index = fields.next().and_then(|f| f.parse::<usize>().ok());
            let clean = fields.next() == Some("0") && fields.next().is_none();
            if let Some((i, text)) = open.take() {
                if index == Some(i) && clean {
                    sections[i] = Some(text);
                }
            }
        } else if let Some((_, text)) = open.as_mut() {
            text.push_str(line);
            text.push('\n');
        }
    }
    sections
}

/// `claude plugin details` for every id (in order; None = no clean answer),
/// in `batches` shells side by side (one on a shared host), each under one
/// deadline. Ids and the binary are arguments, never shell source.
async fn claude_details(
    launch: &probe_env::Launch,
    bin: &Path,
    ids: &[&str],
    root: &Path,
    batches: usize,
) -> Vec<Option<String>> {
    if ids.is_empty() {
        return Vec::new();
    }
    #[cfg(windows)]
    {
        use futures::stream::StreamExt as _;
        // No POSIX shell to batch them in: one CLI per id, `batches` of them
        // at a time (as many as Unix runs shells), in ask order, all under
        // the same overall deadline. Each `run_bounded` owns its process
        // (killed on drop), so one past the deadline is ended.
        let deadline = Instant::now() + DETAILS_TIMEOUT;
        // Built up front, not in a `Stream::map` closure: a closure over
        // borrowed ids makes the boxed probe future fail the `Send` check
        // (a higher-ranked lifetime the compiler can't name).
        let asks: Vec<_> = ids
            .iter()
            .map(|&id| async move {
                let left = deadline.saturating_duration_since(Instant::now());
                let cmd = launch.cli(bin, &["plugin", "details", id], Some(root));
                tokio::time::timeout(left, run_bounded(cmd, "claude plugin details"))
                    .await
                    .ok()
                    .and_then(Result::ok)
            })
            .collect();
        futures::stream::iter(asks)
            .buffered(batches.max(1))
            .collect()
            .await
    }
    #[cfg(unix)]
    {
        let per = ids.len().div_ceil(batches.max(1));
        let asks = ids.chunks(per).map(|chunk| async move {
            let nonce = chimaera_core::generate_token();
            let mut argv = vec![
                "/bin/bash".to_string(),
                "-c".to_string(),
                DETAILS_SCRIPT.to_string(),
                "chimaera-probe".to_string(),
                nonce.clone(),
                bin.to_string_lossy().into_owned(),
            ];
            argv.extend(chunk.iter().map(|id| id.to_string()));
            let out = run_until(
                launch.command(argv, Some(root)),
                DETAILS_TIMEOUT,
                launch.via_login_shell(),
            )
            .await;
            split_details(&out, &nonce, chunk.len())
        });
        futures::future::join_all(asks)
            .await
            .into_iter()
            .flatten()
            .collect()
    }
}

/// `claude plugin details` totals (skills, hooks, always-on tokens).
type Totals = (Option<u64>, Option<u64>, Option<u64>);

/// Totals kept per installed copy: a plugin's details change only with its
/// files, which a new version or install path is. A plugin claude reads
/// from a folder (a local marketplace) can change in place: never kept.
const DETAILS_KEPT_MAX: usize = 256;

fn details_key(row: &Value) -> Option<String> {
    if row.get("folder").is_some_and(|f| !f.is_null()) {
        return None;
    }
    let field = |k: &str| row.get(k).and_then(Value::as_str).unwrap_or("");
    Some(format!(
        "{}\u{0}{}\u{0}{}\u{0}{}",
        field("id"),
        field("version"),
        field("scope"),
        field("install_path")
    ))
}

fn kept_totals(state: &AppState, key: &str) -> Option<Totals> {
    crate::lock(&state.probes.details)
        .get(key)
        .filter(|(at, _)| at.elapsed() < STALE_MAX)
        .map(|(_, t)| *t)
}

fn keep_totals(state: &AppState, key: String, totals: Totals) {
    let mut kept = crate::lock(&state.probes.details);
    if kept.len() >= DETAILS_KEPT_MAX && !kept.contains_key(&key) {
        kept.retain(|_, (at, _)| at.elapsed() < STALE_MAX);
        while kept.len() >= DETAILS_KEPT_MAX {
            let Some(oldest) = kept
                .iter()
                .min_by_key(|(_, (at, _))| *at)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            kept.remove(&oldest);
        }
    }
    kept.insert(key, (Instant::now(), totals));
}

fn set_totals(row: &mut Value, (skills, hooks, tokens): Totals) {
    row["skills_n"] = json!(skills);
    row["hooks_n"] = json!(hooks);
    row["always_on_tokens"] = json!(tokens);
}

/// Claude's plugins as `claude plugin list --json` reports them in this
/// workspace: project- and local-scope installs and per-project enablement
/// depend on the cwd, so the answer is the workspace's own. The list lands
/// ahead of the `details` it still has to ask (`land`), so the rows show
/// while their totals are read.
async fn claude_state(
    state: &Arc<AppState>,
    workspace_id: &str,
    root: &Path,
    land: &answers::Lander,
) -> Value {
    let (bin, version, _usage) = match probe_bin(state, AgentKind::Claude).await {
        Ok(found) => found,
        Err(err) => return json!({"agent": "claude", "available": false, "error": err}),
    };
    let _permit = gate(state).await;
    if land.superseded() {
        return land.abandoned();
    }
    // Host ⊕ workspace, as a claude session in this workspace would see.
    let launch = probe_env::Launch::prepare(state, Some(workspace_id), root).await;
    let started = Instant::now();
    let listed = run_bounded(
        launch.cli(&bin, &["plugin", "list", "--json"], Some(root)),
        "claude",
    )
    .await;
    tracing::debug!(
        agent = "claude",
        step = "plugin list",
        ok = listed.is_ok(),
        ms = started.elapsed().as_millis() as u64,
        "agent probe step"
    );
    let plugins: Vec<Value> = match listed.and_then(|out| {
        serde_json::from_str::<Vec<Value>>(out.trim())
            .map_err(|e| format!("unexpected output: {e}"))
    }) {
        Ok(list) => list,
        Err(err) => {
            return json!({"agent": "claude", "available": true, "version": version,
                "plugins": [], "error": err});
        }
    };
    let mut rows = Vec::new();
    // (row index, id, kept-totals key) of every plugin whose details are asked for.
    let mut asked: Vec<(usize, String, Option<String>)> = Vec::new();
    for (i, p) in plugins.iter().enumerate() {
        let id = p
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if id.is_empty() {
            continue;
        }
        let mut row = json!({
            "id": id,
            "version": p.get("version"),
            "scope": p.get("scope"),
            "enabled": p.get("enabled").and_then(Value::as_bool).unwrap_or(true),
            "install_path": p.get("installPath"),
            // A plugin claude reads from a folder (`readFromFolder`, a local
            // marketplace): that copy, not the cache, is what it loads.
            "folder": p.get("readFromFolder").and_then(Value::as_str),
        });
        if i < DETAILS_MAX && crate::launcher::safe_arg(&id.replace(['@', '/'], "-")) {
            let key = details_key(&row);
            match key.as_deref().and_then(|key| kept_totals(state, key)) {
                Some(totals) => set_totals(&mut row, totals),
                None => asked.push((rows.len(), id.clone(), key)),
            }
        }
        rows.push(row);
    }
    if !asked.is_empty() {
        land.put(
            json!({"agent": "claude", "available": true, "version": version,
            "plugins": rows}),
        );
    }
    if land.superseded() {
        return land.abandoned();
    }
    let ids: Vec<&str> = asked.iter().map(|(_, id, _)| id.as_str()).collect();
    let batches = if shared_host(state) {
        1
    } else {
        GATE_WIDE as usize
    };
    let started = Instant::now();
    let details = claude_details(&launch, &bin, &ids, root, batches).await;
    tracing::debug!(
        agent = "claude",
        step = "plugin details",
        asked = ids.len(),
        kept = rows.len().saturating_sub(ids.len()),
        batches,
        ms = started.elapsed().as_millis() as u64,
        "agent probe step"
    );
    for ((row, _, key), text) in asked.iter().zip(details) {
        let Some(text) = text else {
            continue;
        };
        let totals = parse_claude_details(&text);
        set_totals(&mut rows[*row], totals);
        if let Some(key) = key {
            keep_totals(state, key.clone(), totals);
        }
    }
    json!({"agent": "claude", "available": true, "version": version, "plugins": rows})
}

// ---------------------------------------------------------------- codex

/// Account voice settings require a signed-in provider. The static list of
/// voices alone is available even before login.
async fn codex_voice(state: &Arc<AppState>, id: &str) -> Result<bool, String> {
    let root = workspace_root(state, id).ok_or("unknown workspace")?;
    let key = format!("kai-voice:{id}");
    if let Some(answer) = state.probes.get(&key) {
        return Ok(answer == true);
    }
    let generation = state.probes.generation.load(Ordering::Relaxed);
    let (bin, _, _usage) = probe_bin(state, AgentKind::Codex).await?;
    let _permit = gate(state).await;
    let launch = probe_env::Launch::prepare(state, Some(id), &root).await;
    let mut rpc = CodexRpc::launch(&launch, &bin, &root).await?;
    let available = async {
        let account = rpc
            .request("account/read", json!({"refreshToken": false}))
            .await?;
        if account["account"]["type"] != "chatgpt" {
            return Ok::<_, String>(false);
        }
        let list = rpc.request("thread/realtime/listVoices", json!({})).await?;
        let settings = rpc.request("account/voiceSettings/read", json!({})).await?;
        Ok(supports_voice(&list, &settings))
    }
    .await;
    rpc.close().await;
    let available = available.unwrap_or(false);
    Ok(state.probes.put(&key, json!(available), generation) && available)
}

fn supports_voice(list: &Value, settings: &Value) -> bool {
    let Some(names) = list["voices"]["v3"].as_array() else {
        return false;
    };
    settings["voices"].as_array().is_some_and(|options| {
        options.iter().any(|o| {
            o["voice"].as_str().is_some_and(|s| !s.is_empty()) && names.contains(&o["voice"])
        })
    })
}

pub(crate) async fn kai_voice(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> axum::Json<Value> {
    let available = crate::workspaces::mastermind_enabled(&state)
        && crate::comms::enabled(&state)
        && matches!(
            tokio::time::timeout(Duration::from_secs(15), codex_voice(&state, &id)).await,
            Ok(Ok(true))
        );
    axum::Json(json!({"available":available}))
}

/// The raw `skills/list` + `hooks/list` answers for one workspace's cwd.
async fn codex_raw(
    state: &Arc<AppState>,
    workspace_id: &str,
    root: &Path,
    land: &answers::Lander,
) -> Value {
    let (bin, version, _usage) = match probe_bin(state, AgentKind::Codex).await {
        Ok(found) => found,
        Err(err) => return json!({"available": false, "error": err}),
    };
    let _permit = gate(state).await;
    if land.superseded() {
        return land.abandoned();
    }
    // Host ⊕ workspace, as a codex session in this workspace would see.
    let launch = probe_env::Launch::prepare(state, Some(workspace_id), root).await;
    let started = Instant::now();
    let result = async {
        let mut rpc = CodexRpc::launch(&launch, &bin, root).await?;
        let cwd = root.to_string_lossy().into_owned();
        let skills = rpc
            .request("skills/list", json!({"cwds": [cwd], "forceReload": false}))
            .await;
        let hooks = rpc.request("hooks/list", json!({"cwds": [cwd]})).await;
        // Installed versions, for the card's update offer. An older codex
        // without the method (or any failure) only means no versions: it is
        // not an error the card shows.
        let installed = rpc
            .request("plugin/installed", json!({"cwds": [cwd]}))
            .await
            .map(|r| codex_installed_versions(&r))
            .unwrap_or_default();
        rpc.close().await;
        Ok::<_, String>((skills, hooks, installed))
    }
    .await;
    tracing::debug!(
        agent = "codex",
        step = "app-server skills/hooks/plugins",
        ok = result.is_ok(),
        ms = started.elapsed().as_millis() as u64,
        "agent probe step"
    );
    match result {
        Ok((skills, hooks, installed)) => {
            let first = |v: &Result<Value, String>| {
                v.as_ref()
                    .ok()
                    .and_then(|r| r.get("data"))
                    .and_then(Value::as_array)
                    .and_then(|a| a.first())
                    .cloned()
                    .unwrap_or(Value::Null)
            };
            let mut errors: Vec<String> = Vec::new();
            if let Err(e) = &skills {
                errors.push(e.clone());
            }
            if let Err(e) = &hooks {
                errors.push(e.clone());
            }
            json!({"available": true, "version": version,
                "skills": first(&skills), "hooks": first(&hooks),
                "installed": installed, "errors": errors})
        }
        Err(err) => json!({"available": true, "version": version, "error": err}),
    }
}

/// Installed plugins kept from one `plugin/installed` answer (its response
/// carries each plugin's whole interface; only the version is kept).
const CODEX_INSTALLED_MAX: usize = 256;

/// `plugin/installed` → `{pluginId: localVersion}` for the installed copies
/// (codex 0.164: `marketplaces[].plugins[].{id, installed, localVersion}`;
/// `localVersion` is the copy on disk, which `marketplace upgrade` moves).
fn codex_installed_versions(result: &Value) -> serde_json::Map<String, Value> {
    let mut out = serde_json::Map::new();
    let plugins = result
        .get("marketplaces")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|m| m.get("plugins").and_then(Value::as_array))
        .flatten();
    for p in plugins {
        if out.len() >= CODEX_INSTALLED_MAX {
            break;
        }
        let id = p.get("id").and_then(Value::as_str);
        let version = p.get("localVersion").and_then(Value::as_str);
        if let (Some(id), Some(version), Some(true)) =
            (id, version, p.get("installed").and_then(Value::as_bool))
        {
            if id.len() <= 200 && version.len() <= 64 {
                out.insert(id.to_string(), json!(version));
            }
        }
    }
    out
}

/// snake_case hook event (from a codex hook key) → the hooks.json section
/// name (PascalCase).
fn pascal(snake: &str) -> String {
    snake
        .split('_')
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
        })
        .collect()
}

/// "What it runs", in a line: the script (+ its first argument) a hook
/// command invokes, found in the plugin's own hooks.json by the key's
/// `<event>:<group>:<hook>` suffix. Best-effort — None hides the line.
fn hook_command(source_path: &str, key: &str) -> Option<String> {
    let mut parts = key.rsplitn(4, ':');
    let hook_idx: usize = parts.next()?.parse().ok()?;
    let group_idx: usize = parts.next()?.parse().ok()?;
    let event = pascal(parts.next()?);
    let path = Path::new(source_path);
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > HOOKS_JSON_MAX {
        return None;
    }
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    let command = doc
        .get("hooks")?
        .get(&event)?
        .get(group_idx)?
        .get("hooks")?
        .get(hook_idx)?
        .get("command")?
        .as_str()?;
    Some(command_summary(command))
}

/// A codex hook's "what it runs" line: the hook list's own `command` (on
/// `handlerType: "command"` rows since 0.164.0, and the only source for a
/// hook declared in a `plugin.json` or inline in `config.toml`, which have no
/// hooks.json to read), else the hooks.json read. Bounded either way: the
/// list is the agent's output.
fn codex_hook_command(hook: &Value, source_path: &str, key: &str) -> Option<String> {
    let summary = match hook
        .get("command")
        .and_then(Value::as_str)
        .filter(|c| !c.trim().is_empty())
    {
        Some(command) => command_summary(command),
        None => hook_command(source_path, key)?,
    };
    Some(crate::timeline::cap(&summary, 80))
}

fn command_summary(command: &str) -> String {
    let words: Vec<&str> = command
        .split(|c: char| c.is_whitespace() || c == ';')
        .map(|w| w.trim_matches(['"', '\'']))
        .filter(|w| !w.is_empty())
        .collect();
    // A Windows hook runs a `.ps1`, `.cmd` or `.bat` the same way, its path
    // written with either slash and its extension in any case.
    let is_script = |w: &str| {
        let lower = w.to_ascii_lowercase();
        [".sh", ".py", ".ps1", ".cmd", ".bat"]
            .iter()
            .any(|ext| lower.ends_with(ext))
    };
    let base = |w: &'_ str| w.rsplit(['/', '\\']).next().unwrap_or(w).to_string();
    if let Some(i) = words.iter().position(|w| is_script(w)) {
        return match words.get(i + 1) {
            // A dispatcher handing off to the real handler: name the handler.
            Some(next) if is_script(next) => base(next),
            Some(arg)
                if !may_be_secret(arg)
                    && arg.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') =>
            {
                format!("{} {arg}", base(words[i]))
            }
            _ => base(words[i]),
        };
    }
    // Not a script: the program and its arguments up to the first one that
    // may carry a credential, without leading `KEY=value` assignments (a hook
    // inline in config.toml is often `TOKEN=… curl -H "Authorization: …"`).
    // The program word itself is always shown: a name such as
    // `update-token` is what runs, not a credential.
    let mut rest = words.iter().peekable();
    // PowerShell's `$env:NAME = value` is three words.
    while let Some(word) = rest.peek() {
        if is_assignment(word) {
            rest.next();
        } else if env_name(word).is_some() {
            rest.next();
            if rest.next_if(|w| **w == "=").is_some() {
                rest.next();
            }
        } else {
            break;
        }
    }
    let Some(program) = rest.next() else {
        return "command".into();
    };
    let mut shown = vec![*program];
    for word in rest {
        if may_be_secret(word) {
            break;
        }
        shown.push(word);
    }
    crate::timeline::cap(&shown.join(" "), 80)
}

/// A key-shaped stretch: 20 or more letters and digits in a row, with
/// both, and no separator inside (hex digests, base64 and `sk_live_…`
/// bodies have one; hyphenated names and dates do not).
fn has_opaque_run(word: &str) -> bool {
    word.split(|c: char| !c.is_ascii_alphanumeric()).any(|run| {
        run.len() >= 20
            && run.chars().any(|c| c.is_ascii_digit())
            && run.chars().any(|c| c.is_ascii_alphabetic())
    })
}

/// A shell `NAME=value` word (an environment assignment before a command),
/// or PowerShell's `$env:NAME=value`.
fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        let name = env_name(name).unwrap_or(name);
        !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// The `NAME` of a PowerShell `$env:NAME` word, its prefix in any case.
fn env_name(word: &str) -> Option<&str> {
    word.get(..5)
        .filter(|prefix| prefix.eq_ignore_ascii_case("$env:"))
        .map(|_| &word[5..])
}

/// A word a hook's summary must not show, nor anything after it: a flag that
/// takes credentials, a word naming one, a URL with a user part, an
/// assignment, or a long opaque string (a key or token pasted inline).
fn may_be_secret(word: &str) -> bool {
    const FLAGS: [&str; 7] = [
        "-H",
        "--header",
        "-u",
        "--user",
        "--password",
        "--token",
        "--auth",
    ];
    const NAMES: [&str; 8] = [
        "token",
        "secret",
        "passw",
        "authorization",
        "bearer",
        "apikey",
        "api_key",
        "api-key",
    ];
    // PowerShell parameters, which match in any case: a header table, a
    // credential object, and an encoded command (base64 of a script that may
    // hold anything).
    const POWERSHELL_FLAGS: [&str; 4] = ["-headers", "-credential", "-encodedcommand", "-enc"];
    let lower = word.to_ascii_lowercase();
    let flag = word.split('=').next().unwrap_or(word);
    FLAGS.contains(&flag)
        || POWERSHELL_FLAGS.contains(&lower.as_str())
        || NAMES.iter().any(|n| lower.contains(n))
        || (word.contains("://") && word.contains('@'))
        || is_assignment(word)
        || (!word.starts_with(['/', '.', '~', '$']) && has_opaque_run(word))
}

fn codex_hooks(raw: &Value) -> Vec<Value> {
    raw.get("hooks")
        .and_then(|h| h.get("hooks"))
        .and_then(Value::as_array)
        .map(|hooks| {
            hooks
                .iter()
                .map(|h| {
                    let key = h.get("key").and_then(Value::as_str).unwrap_or("");
                    let source = h.get("sourcePath").and_then(Value::as_str).unwrap_or("");
                    // Event names in the hooks.json vocabulary (codex reports
                    // camelCase — `postToolUse`; the section is `PostToolUse`),
                    // so both agents' hooks read the same.
                    let event = h.get("eventName").and_then(Value::as_str).map(|e| {
                        let mut c = e.chars();
                        c.next()
                            .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                            .unwrap_or_default()
                    });
                    let mut row = json!({
                        "key": key,
                        "event": event,
                        "plugin_id": h.get("pluginId"),
                        "source": h.get("source"),
                        "trust": h.get("trustStatus"),
                        "hash": h.get("currentHash"),
                        "command": codex_hook_command(h, source, key),
                    });
                    // No matcher = fires always; absent, never a JSON null.
                    if let Some(m) = h.get("matcher").and_then(Value::as_str) {
                        row["matcher"] = json!(m);
                    }
                    row
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Codex's section of the agent-plugins report, from its raw answer.
async fn codex_state(raw: &Value) -> Value {
    if raw.get("available") == Some(&json!(false)) {
        return json!({"agent": "codex", "available": false, "error": raw.get("error")});
    }
    let hooks = {
        let raw = raw.clone();
        tokio::task::spawn_blocking(move || codex_hooks(&raw))
            .await
            .unwrap_or_default()
    };
    // Codex plugins, as codex itself attributes skills and hooks to them.
    let mut plugins: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    if let Some(skills) = raw
        .get("skills")
        .and_then(|s| s.get("skills"))
        .and_then(Value::as_array)
    {
        for skill in skills {
            if let Some(pid) = skill.get("pluginId").and_then(Value::as_str) {
                plugins.entry(pid.to_string()).or_default().0 += 1;
            }
        }
    }
    for hook in &hooks {
        if let Some(pid) = hook.get("plugin_id").and_then(Value::as_str) {
            plugins.entry(pid.to_string()).or_default().1 += 1;
        }
    }
    let plugins: Vec<Value> = plugins
        .into_iter()
        .map(|(id, (skills, hooks))| {
            // Null when codex didn't say (older codex): no update is offered.
            let version = raw.get("installed").and_then(|v| v.get(&id)).cloned();
            json!({"id": id, "enabled": true, "skills_n": skills, "hooks_n": hooks,
                "version": version})
        })
        .collect();
    json!({
        "agent": "codex",
        "available": true,
        "version": raw.get("version"),
        "plugins": plugins,
        "hooks": hooks,
        "error": raw.get("error"),
    })
}

// ---------------------------------------------------------------- routes

/// The section of an agent with no answer yet: available as last detected
/// (never a new detection: it must not invent an agent), and — for a reader
/// that doesn't follow `pending` — the still-answering line.
fn pending_section(state: &AppState, kind: AgentKind, partial: bool) -> Value {
    let mut section = json!({"agent": kind.as_str(),
        "available": maybe_available(state, kind),
        "plugins": [], "skills": [], "connections": []});
    if !partial {
        section["error"] = json!(still_answering(kind));
    }
    section
}

/// The agent-plugins report's agents, in their order.
const PLUGINS_PLAN: [(AgentKind, &[answers::Part]); 5] = [
    (AgentKind::Claude, &[answers::Part::Claude]),
    (AgentKind::Codex, &[answers::Part::CodexRaw]),
    (
        AgentKind::Antigravity,
        &[answers::Part::Inventory(AgentKind::Antigravity)],
    ),
    (
        AgentKind::Grok,
        &[answers::Part::Inventory(AgentKind::Grok)],
    ),
    (
        AgentKind::Cursor,
        &[answers::Part::Inventory(AgentKind::Cursor)],
    ),
];

/// The skills report's agents.
const SKILLS_PLAN: [(AgentKind, &[answers::Part]); 4] = [
    (AgentKind::Claude, &[answers::Part::Claude]),
    (AgentKind::Codex, &[answers::Part::CodexRaw]),
    (
        AgentKind::Antigravity,
        &[answers::Part::Inventory(AgentKind::Antigravity)],
    ),
    (
        AgentKind::Grok,
        &[answers::Part::Inventory(AgentKind::Grok)],
    ),
];

fn workspace_root(state: &AppState, id: &str) -> Option<PathBuf> {
    crate::lock(&state.workspaces).get(id).map(|w| w.root)
}

fn not_found() -> axum::response::Response {
    use axum::response::IntoResponse;
    (
        axum::http::StatusCode::NOT_FOUND,
        axum::Json(json!({"error": "unknown workspace"})),
    )
        .into_response()
}

/// The user's re-check: every answer is asked again (and stays on screen
/// meanwhile), with fresh eyes on the environment and the agents.
pub(crate) async fn refresh_probes(state: &AppState) {
    state.probes.refresh();
    // `plugin details` totals stay: they are kept per installed copy (id,
    // version, scope and path), which the re-check's new list names afresh.
    state.probes.envs.invalidate();
    // "Check again" covers what the user's rc files export too.
    crate::shell_env::invalidate();
    // And, on Windows, what the PowerShell prelude sets (it may compute it).
    #[cfg(windows)]
    {
        crate::environment::forget_captures();
        crate::plugins::jobs::forget_envs(state).await;
    }
    // "Check again" means the agents too: a cached detection miss must not
    // outlive the user's explicit ask.
    crate::launcher::forget_misses(state);
    // A transient version timeout must not disable inventory until a daemon
    // restart. Explicit retries reuse the resolved binary, preserving the
    // configured installation and avoiding expensive PATH probes for others.
    let missing: Vec<_> = crate::lock(&state.agent_bins)
        .iter()
        .filter(|(_, detection)| detection.version.is_none())
        .filter_map(|(kind, detection)| {
            detection
                .path
                .as_ref()
                .ok()
                .map(|path| (*kind, path.clone()))
        })
        .collect();
    for (kind, path) in missing {
        let version = crate::launcher::probe_version(&path).await;
        if let Some(current) = crate::lock(&state.agent_bins).get_mut(&kind) {
            if current.path.as_ref().ok() == Some(&path) && current.version.is_none() {
                current.version = version;
            }
        }
    }
}

/// GET /workspaces/{id}/agent-plugins — each agent's plugins (and codex's
/// hooks with their trust state), asked of the agents themselves.
pub(crate) async fn agent_plugins(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<String>,
    axum::extract::Query(query): axum::extract::Query<ProbeQuery>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let Some(root) = workspace_root(&state, &id) else {
        return not_found();
    };
    if query.refresh {
        refresh_probes(&state).await;
    }
    // Background agent-plugin installs, from memory (never part of a cached
    // probe answer), read BEFORE the agents are asked: a job that ends while
    // they answer must not read "done" beside an answer from before it ended
    // (the row would offer Install again until the next report).
    let installs = crate::plugins::agent_install::report(&state);
    let views = answers::settle(&state, &id, &root, &PLUGINS_PLAN, &query).await;
    axum::Json(plugins_report(&state, &views, query.partial, installs).await).into_response()
}

/// The agent-plugins report from each agent's answer (`pending` where there
/// is none yet) and the background installs.
async fn plugins_report(
    state: &AppState,
    views: &[answers::AgentView],
    partial: bool,
    installs: Vec<Value>,
) -> Value {
    let mut agents = Vec::with_capacity(views.len());
    for view in views {
        let mut section = match view.value(0) {
            None => pending_section(state, view.kind, partial),
            Some(raw) if view.kind == AgentKind::Codex => codex_state(raw).await,
            Some(answer) => answer.clone(),
        };
        view.mark(&mut section);
        agents.push(section);
    }
    json!({
        "schema": 1,
        "host": state.hostname,
        "agents": agents,
        "installs": installs,
    })
}

/// GET /workspaces/{id}/agent-plugins/cached — the agent-plugins report
/// from what the daemon already holds (any cached answer up to `STALE_MAX`,
/// a missing one as `pending`), with the background installs. It never
/// asks an agent: no probe starts, no revalidation, no gate, no CLI — the
/// rail's update mark reads it on its own, and only a view the user opened
/// asks the agents.
pub(crate) async fn agent_plugins_cached(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let Some(root) = workspace_root(&state, &id) else {
        return not_found();
    };
    let installs = crate::plugins::agent_install::report(&state);
    let views = answers::cached(&state, &id, &root, &PLUGINS_PLAN);
    axum::Json(plugins_report(&state, &views, true, installs).await).into_response()
}

#[derive(serde::Deserialize)]
pub(crate) struct TrustBody {
    hooks: Vec<TrustHook>,
}

#[derive(serde::Deserialize)]
pub(crate) struct TrustHook {
    key: String,
    hash: String,
}

/// POST /workspaces/{id}/plugins/{pid}/trust-hooks {hooks:[{key,hash}]} —
/// the user's click, written as codex's own trust record. Re-lists first and
/// writes ONLY hooks that belong to a codex plugin this plugin names (required
/// or recommended), are untrusted or modified, and still hash to exactly what
/// the user was shown.
pub(crate) async fn trust_hooks(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
    axum::extract::Path((id, pid)): axum::extract::Path<(String, String)>,
    axum::Json(body): axum::Json<TrustBody>,
) -> axum::response::Response {
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    let Some(root) = workspace_root(&state, &id) else {
        return not_found();
    };
    let codex_plugins: Vec<String> = crate::plugins::manifest(&state, &pid)
        .map(|m| {
            m.agent_plugin_ids("codex")
                .into_iter()
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if codex_plugins.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error": "this plugin has no codex hooks to trust"})),
        )
            .into_response();
    }
    let (bin, _, _usage) = match bin_of(&state, AgentKind::Codex).await {
        Ok(found) => found,
        Err(err) => {
            return (StatusCode::CONFLICT, axum::Json(json!({"error": err}))).into_response()
        }
    };
    let _permit = gate(&state).await;
    let prelude = ProbePrelude::write(&state, Some(&id)).await;
    let result = async {
        let mut rpc = CodexRpc::open(&bin, &root, Some(&prelude)).await?;
        let cwd = root.to_string_lossy().into_owned();
        let listed = rpc.request("hooks/list", json!({"cwds": [cwd]})).await?;
        let current: Vec<Value> = listed
            .get("data")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(|e| e.get("hooks"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut trusted = Vec::new();
        let mut skipped = Vec::new();
        let mut state_table = serde_json::Map::new();
        for want in &body.hooks {
            let Some(hook) = current
                .iter()
                .find(|h| h.get("key").and_then(Value::as_str) == Some(want.key.as_str()))
            else {
                skipped.push(json!({"key": want.key, "reason": "no longer listed"}));
                continue;
            };
            let belongs = hook
                .get("pluginId")
                .and_then(Value::as_str)
                .is_some_and(|id| codex_plugins.iter().any(|p| p == id));
            let status = hook
                .get("trustStatus")
                .and_then(Value::as_str)
                .unwrap_or("");
            let hash = hook
                .get("currentHash")
                .and_then(Value::as_str)
                .unwrap_or("");
            let reason = if !belongs {
                Some("not this plugin's hook")
            } else if !matches!(status, "untrusted" | "modified") {
                Some("already trusted or managed")
            } else if hash != want.hash {
                Some("changed since you reviewed it")
            } else {
                None
            };
            match reason {
                Some(reason) => skipped.push(json!({"key": want.key, "reason": reason})),
                None => {
                    state_table.insert(want.key.clone(), json!({"trusted_hash": hash}));
                    trusted.push(want.key.clone());
                }
            }
        }
        if !state_table.is_empty() {
            // `upsert` on the table MERGES (live-verified: other trust
            // records survive) — never `replace`, which would untrust
            // everything else.
            rpc.request(
                "config/batchWrite",
                json!({
                    "edits": [{"keyPath": "hooks.state", "mergeStrategy": "upsert",
                        "value": Value::Object(state_table)}],
                    "reloadUserConfig": true,
                }),
            )
            .await?;
        }
        rpc.close().await;
        Ok::<_, String>((trusted, skipped))
    }
    .await;
    drop(_permit);
    state.probes.changed();
    state.changes.notify_waiters();
    match result {
        Ok((trusted, skipped)) => {
            tracing::info!(workspace = %id, plugin = %pid, trusted = trusted.len(),
                "codex hooks trusted by the user");
            axum::Json(json!({"trusted": trusted, "skipped": skipped})).into_response()
        }
        Err(err) => (StatusCode::BAD_GATEWAY, axum::Json(json!({"error": err}))).into_response(),
    }
}

// ---------------------------------------------------------------- skills

/// `name:` / `description:` from a SKILL.md frontmatter (hand-parsed; the
/// single-line and quoted forms, plus a `>`/`|` folded description).
fn skill_frontmatter(text: &str) -> Option<(String, String)> {
    let body = text.strip_prefix("---")?;
    let end = body.find("\n---")?;
    let mut name = None;
    let mut description = String::new();
    let mut folding = false;
    for line in body[..end].lines() {
        if folding {
            if line.starts_with(' ') || line.starts_with('\t') {
                if !description.is_empty() {
                    description.push(' ');
                }
                description.push_str(line.trim());
                continue;
            }
            folding = false;
        }
        if let Some(v) = line.strip_prefix("name:") {
            name = Some(unquote(v));
        } else if let Some(v) = line.strip_prefix("description:") {
            let v = v.trim();
            if v == ">" || v == "|" || v == ">-" || v == "|-" {
                folding = true;
            } else {
                description = unquote(v);
            }
        }
    }
    Some((name?, crate::timeline::cap(&description, 400)))
}

fn unquote(v: &str) -> String {
    let v = v.trim();
    v.strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| v.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or(v)
        .replace("\\\"", "\"")
}

/// Every `<dir>/*/SKILL.md` (bounded reads).
fn scan_skills(dir: &Path) -> Vec<(String, String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten().take(SKILLS_PER_DIR) {
        let path = entry.path().join("SKILL.md");
        let Ok(file) = std::fs::File::open(&path) else {
            continue;
        };
        let mut head = String::new();
        if std::io::Read::take(file, SKILL_HEAD)
            .read_to_string(&mut head)
            .is_err()
        {
            continue;
        }
        if let Some((name, description)) = skill_frontmatter(&head) {
            out.push((name, description, path));
        }
    }
    out
}

/// The namespace claude gives a skill synced from the claude.ai account when
/// its plain name is taken (live 2.1.331 catalog: `docx` beside
/// `anthropic-skills:deep-research`, whose plain name is a built-in).
const ACCOUNT_NAMESPACE: &str = "anthropic-skills";
/// `.claude.json` read for the signed-in account (it also holds history).
const ACCOUNT_FILE_MAX: u64 = 8 * 1024 * 1024;

/// claude's config dir (`CLAUDE_CONFIG_DIR`, as a chat gets it, else
/// `~/.claude`) and the file naming its signed-in account (`.claude.json`
/// inside that dir, else `~/.claude.json`).
fn claude_config(home: &Path) -> (PathBuf, PathBuf) {
    let mut env = Vec::new();
    crate::shell_env::overlay_current(&mut env);
    let configured = env
        .into_iter()
        .find(|(k, _)| k == "CLAUDE_CONFIG_DIR")
        .map(|(_, v)| v)
        .or_else(|| std::env::var("CLAUDE_CONFIG_DIR").ok())
        .filter(|v| !v.is_empty());
    match configured {
        Some(dir) => {
            let dir = PathBuf::from(dir);
            let account = dir.join(".claude.json");
            (dir, account)
        }
        None => (home.join(".claude"), home.join(".claude.json")),
    }
}

/// The folder of skills claude syncs from the signed-in claude.ai account:
/// `<config>/skills/synced/<organizationUuid>_<accountUuid>` (live 2.1.332:
/// one folder per account ever signed in, the CLI loads the current one).
/// Without a readable account, a lone folder is the one. Blocking.
fn synced_skills_dir(config: &Path, account_file: &Path) -> Option<PathBuf> {
    let root = config.join("skills/synced");
    let uuid = |v: &Value, key: &str| {
        v.get(key)
            .and_then(Value::as_str)
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 64
                    && s.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
            })
            .map(str::to_string)
    };
    let account = std::fs::File::open(account_file).ok().and_then(|file| {
        let mut text = String::new();
        std::io::Read::take(file, ACCOUNT_FILE_MAX + 1)
            .read_to_string(&mut text)
            .ok()?;
        if text.len() as u64 > ACCOUNT_FILE_MAX {
            return None;
        }
        let doc: Value = serde_json::from_str(&text).ok()?;
        let oauth = doc.get("oauthAccount")?;
        Some(format!(
            "{}_{}",
            uuid(oauth, "organizationUuid")?,
            uuid(oauth, "accountUuid")?
        ))
    });
    if let Some(bucket) = account {
        let dir = root.join(bucket);
        return dir.is_dir().then_some(dir);
    }
    let mut dirs = std::fs::read_dir(&root)
        .ok()?
        .flatten()
        .take(16)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path());
    match (dirs.next(), dirs.next()) {
        (Some(only), None) => Some(only),
        _ => None,
    }
}

/// One skill file claude loads: where it comes from (`project`, `user`,
/// `account` or `plugin`, with the plugin's full id), its name as claude
/// invokes it, its description and file.
struct ClaudeSkill {
    source: &'static str,
    plugin_id: Option<String>,
    name: String,
    description: String,
    path: PathBuf,
}

/// An agent's hold on a skill: state, why not, and its own file.
type Slot = Option<(String, Option<String>, Option<PathBuf>)>;

#[derive(Default)]
struct SkillRow {
    name: String,
    description: String,
    source: &'static str,
    /// What makes two agents' skills one: the same name from the same place
    /// (`project`, `user`, `account`, `plugin:<id>`, `builtin`, `system`).
    group: String,
    plugin: Option<String>,
    claude: Slot,
    codex: Slot,
}

fn plugin_name(id: &str) -> String {
    id.split('@').next().unwrap_or(id).to_string()
}

fn skill_group(source: &str, plugin_id: Option<&str>) -> String {
    match plugin_id {
        Some(id) => format!("plugin:{id}"),
        None => source.to_string(),
    }
}

/// The row a skill of `name` from `group` joins: one with the same name and
/// place that this agent hasn't filled yet (two of one agent's skills are
/// never one row), else a new one.
fn row_for(
    rows: &mut Vec<SkillRow>,
    name: &str,
    group: &str,
    filled: fn(&SkillRow) -> bool,
) -> usize {
    if let Some(i) = rows
        .iter()
        .position(|r| r.name == name && r.group == group && !filled(r))
    {
        return i;
    }
    rows.push(SkillRow {
        name: name.to_string(),
        group: group.to_string(),
        ..SkillRow::default()
    });
    rows.len() - 1
}

/// Claude's skill files, codex's `skills/list` entry and a live claude
/// session's catalog, as one row per skill: a skill both agents load from
/// the same place (a project skill in `.claude/skills` and `.agents/skills`,
/// a user skill in `~/.claude/skills` and `~/.agents/skills`, one plugin's
/// skill from each agent's cache) is one row carrying each agent's own path.
/// Same-named skills from different places stay apart. A catalog name that
/// a file already gives claude adds nothing; the rest are built in.
fn merge_skills(
    found: Vec<ClaudeSkill>,
    codex: Option<&Value>,
    catalog: &[(String, String)],
) -> Vec<SkillRow> {
    let mut rows: Vec<SkillRow> = Vec::new();
    let in_catalog = |n: &str| catalog.iter().any(|(name, _)| name == n);
    let (synced, files): (Vec<_>, Vec<_>) = found.into_iter().partition(|s| s.source == "account");
    for skill in files.into_iter().chain(synced) {
        let mut name = skill.name;
        if skill.source == "account" {
            let spaced = format!("{ACCOUNT_NAMESPACE}:{name}");
            if in_catalog(&spaced) || rows.iter().any(|r| r.name == name) {
                name = spaced;
            }
        }
        let group = skill_group(skill.source, skill.plugin_id.as_deref());
        let i = row_for(&mut rows, &name, &group, |r| r.claude.is_some());
        let row = &mut rows[i];
        row.source = skill.source;
        row.plugin = skill.plugin_id.as_deref().map(plugin_name);
        if row.description.is_empty() {
            row.description = skill.description;
        }
        row.claude = Some(("available".into(), None, Some(skill.path)));
    }
    for skill in codex
        .and_then(|entry| entry.get("skills"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(name) = skill.get("name").and_then(Value::as_str) else {
            continue;
        };
        let enabled = skill
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let scope = skill.get("scope").and_then(Value::as_str).unwrap_or("");
        let plugin_id = skill.get("pluginId").and_then(Value::as_str);
        let source = match (scope, plugin_id) {
            (_, Some(_)) => "plugin",
            ("repo", _) => "project",
            ("user", _) => "user",
            _ => "system",
        };
        let group = skill_group(source, plugin_id);
        let i = row_for(&mut rows, name, &group, |r| r.codex.is_some());
        let row = &mut rows[i];
        if row.source.is_empty() {
            row.source = source;
            row.plugin = plugin_id.map(plugin_name);
        }
        if row.description.is_empty() {
            row.description = crate::timeline::cap(
                skill
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                400,
            );
        }
        let path = skill.get("path").and_then(Value::as_str).map(PathBuf::from);
        row.codex = Some(if enabled {
            ("available".into(), None, path)
        } else {
            (
                "off".into(),
                Some("disabled in codex's config".into()),
                path,
            )
        });
    }
    // `_`-prefixed entries are the CLI's internal commands and ` (MCP)` ones
    // a connector's prompts: neither is a skill.
    for (name, description) in catalog
        .iter()
        .filter(|(name, _)| !name.starts_with('_') && !name.ends_with(" (MCP)"))
    {
        if rows.iter().any(|r| &r.name == name && r.claude.is_some()) {
            continue;
        }
        rows.push(SkillRow {
            name: name.clone(),
            description: description.clone(),
            source: "builtin",
            group: "builtin".into(),
            claude: Some(("available".into(), None, None)),
            ..SkillRow::default()
        });
    }
    rows.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.group.cmp(&b.group)));
    rows
}

/// GET /workspaces/{id}/skills — every skill each agent can use here.
pub(crate) async fn skills(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<String>,
    axum::extract::Query(query): axum::extract::Query<ProbeQuery>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let Some(root) = workspace_root(&state, &id) else {
        return not_found();
    };
    if query.refresh {
        refresh_probes(&state).await;
    }
    let views = answers::settle(&state, &id, &root, &SKILLS_PLAN, &query).await;
    let answer = |i: usize| {
        let view = &views[i];
        view.value(0)
            .cloned()
            .unwrap_or_else(|| pending_section(&state, view.kind, query.partial))
    };
    let (claude, codex, agy, grok) = (answer(0), answer(1), answer(2), answer(3));
    let codex_pending = views[1].value(0).is_none();
    let home = chimaera_core::paths::home_dir();
    // (full id, the folder claude loads it from) of each enabled plugin.
    let plugin_dirs: Vec<(String, PathBuf)> = claude
        .get("plugins")
        .and_then(Value::as_array)
        .map(|ps| {
            ps.iter()
                .filter(|p| p.get("enabled").and_then(Value::as_bool).unwrap_or(false))
                .filter_map(|p| {
                    let id = p.get("id")?.as_str()?.to_string();
                    let dir = p
                        .get("folder")
                        .and_then(Value::as_str)
                        .or_else(|| p.get("install_path")?.as_str())?;
                    Some((id, PathBuf::from(dir)))
                })
                .collect()
        })
        .unwrap_or_default();
    let scan_root = root.clone();
    let scanned = tokio::task::spawn_blocking(move || {
        let mut found: Vec<ClaudeSkill> = Vec::new();
        let mut add = |source, plugin_id: Option<&str>, dir: &Path, prefix: Option<&str>| {
            for (name, description, path) in scan_skills(dir) {
                found.push(ClaudeSkill {
                    source,
                    plugin_id: plugin_id.map(str::to_string),
                    name: prefix.map_or_else(|| name.clone(), |p| format!("{p}:{name}")),
                    description,
                    path,
                });
            }
        };
        add("project", None, &scan_root.join(".claude/skills"), None);
        if let Some(home) = &home {
            let (config, account_file) = claude_config(home);
            add("user", None, &config.join("skills"), None);
            if let Some(dir) = synced_skills_dir(&config, &account_file) {
                add("account", None, &dir, None);
            }
        }
        for (id, dir) in &plugin_dirs {
            let name = plugin_name(id);
            add("plugin", Some(id), &dir.join("skills"), Some(&name));
        }
        found
    })
    .await
    .unwrap_or_default();

    // A live claude chat session's catalog: the only source for skills with
    // no file, and the names claude gives the synced ones.
    let live_catalog = crate::chat::claude_catalog_in_workspace(&state, &id);
    let live = live_catalog.is_some();
    let codex_entry = codex.get("skills").filter(|v| !v.is_null());
    let rows = merge_skills(scanned, codex_entry, &live_catalog.unwrap_or_default());

    let mut errors: Vec<Value> = Vec::new();
    for err in codex_entry
        .and_then(|entry| entry.get("errors"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        errors.push(json!({"agent": "codex", "path": err.get("path"),
            "message": err.get("message")}));
    }
    let claude_available = claude.get("available") == Some(&json!(true));
    let codex_available = codex.get("available") == Some(&json!(true));
    // A probe that failed is said, never an empty list read as "no skills".
    // Fixed words: the CLIs' own error text stays out of the report.
    let unanswered = |v: &Value, kind: AgentKind| {
        v.get("error").and_then(Value::as_str) == Some(still_answering(kind).as_str())
    };
    if claude_available && claude.get("error").is_some_and(|e| !e.is_null()) {
        errors.push(
            json!({"agent": "claude", "message": if unanswered(&claude, AgentKind::Claude) {
                "Claude is still answering. Its plugins' skills appear on the next check."
            } else {
                "Claude couldn't list its plugins, so their skills aren't shown. Check again."
            }}),
        );
    }
    // A partial reader shows a pending agent as pending: no error for it.
    if codex_available && codex_entry.is_none() && !(query.partial && codex_pending) {
        errors.push(
            json!({"agent": "codex", "message": if unanswered(&codex, AgentKind::Codex) {
                "Codex is still answering. Its skills appear on the next check."
            } else {
                "Codex couldn't list its skills. Check again."
            }}),
        );
    }
    let mut skills: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            let name = &row.name;
            let side = |slot: &Slot, prefix: char, available: bool, agent: &str| match slot {
                Some((state, reason, _)) => json!({
                    "state": state,
                    "reason": reason,
                    "invoke": format!("{prefix}{name}"),
                }),
                None => json!({
                    "state": "absent",
                    "reason": if !available {
                        Some(format!("{agent} is not installed here"))
                    } else if row.source == "plugin" {
                        Some(format!("the plugin is not installed for {agent}"))
                    } else {
                        None
                    },
                }),
            };
            json!({
                "name": name,
                "description": row.description,
                "source": if row.source.is_empty() { "system" } else { row.source },
                "plugin": row.plugin,
                "paths": {
                    "claude": row.claude.as_ref().and_then(|c| c.2.as_deref()).map(chimaera_core::paths::wire_path),
                    "codex": row.codex.as_ref().and_then(|c| c.2.as_deref()).map(chimaera_core::paths::wire_path),
                },
                "agents": {
                    "claude": side(&row.claude, '/', claude_available, "claude"),
                    "codex": side(&row.codex, '$', codex_available, "codex"),
                },
            })
        })
        .collect();
    for inventory in [&agy, &grok] {
        extensions::append_skills(&mut skills, inventory);
        for key in ["error", "skills_error"] {
            if let Some(message) = inventory[key].as_str() {
                errors.push(json!({"agent":inventory["agent"],"message":message}));
            }
        }
    }
    for skill in &mut skills {
        use sha2::Digest;
        // A refreshed inventory can insert/remove earlier rows. Never transfer
        // an expanded row to another skill just because its position changed.
        let identity = json!({"name":skill["name"],"paths":skill["paths"]}).to_string();
        let digest = sha2::Sha256::digest(identity.as_bytes());
        let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        skill["id"] = json!(format!("skill-{hex}"));
    }
    let mut agents = json!({
        "claude": {"available": claude_available, "version": claude.get("version"), "live": live},
        "codex": {"available": codex_available, "version": codex.get("version")},
        "agy": {"available":agy["available"],"version":agy["version"]},
        "grok": {"available":grok["available"],"version":grok["version"]},
    });
    for view in &views {
        view.mark(&mut agents[view.kind.as_str()]);
    }
    axum::Json(json!({
        "schema": 1,
        "host": state.hostname,
        "agents": agents,
        "skills": skills,
        "errors": errors,
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A probe prelude that did not apply (a sign-in's) adds nothing to a
    /// spawn and is never run again from another folder: the overlay only
    /// reads what the probe already holds.
    #[cfg(windows)]
    #[test]
    fn a_probe_prelude_that_did_not_apply_overlays_nothing() {
        let probe = ProbePrelude {
            path: Some(PathBuf::from("chimaera-no-such-probe-prelude.ps1")),
            applied: None,
        };
        let mut env = vec![("A".to_string(), "1".to_string())];
        probe.overlay(&mut env);
        assert_eq!(env, [("A".to_string(), "1".to_string())]);
        // An inherited `CHIMAERA_PRELUDE` is removed (`get_envs` lists that
        // as `None`); nothing may set one.
        let cmd = base_command(&["agy".into()], None, Some(&probe));
        assert!(cmd
            .as_std()
            .get_envs()
            .all(|(k, v)| k != "CHIMAERA_PRELUDE" || v.is_none()));
    }

    #[test]
    fn kai_voice_requires_a_v3_voice_on_this_account() {
        let list = json!({"voices":{"v3":["marin"]}});
        let account = json!({"voices":[{"voice":"marin"}]});
        assert!(supports_voice(&list, &account));
        assert!(!supports_voice(
            &json!({"voices":{"v2":["marin"]}}),
            &account
        ));
        assert!(!supports_voice(&list, &json!({"voices":[]})));
        assert!(!supports_voice(
            &list,
            &json!({"voices":[{"voice":"unknown"}]})
        ));
        assert!(!supports_voice(&list, &Value::Null));
    }

    /// codex 0.164's `plugin/installed`, trimmed to what is read: only an
    /// installed copy's `localVersion` counts.
    #[test]
    fn codex_installed_versions_keeps_installed_copies_only() {
        let answer = json!({"marketplaces": [
            {"name": "m", "plugins": [
                {"id": "demo@m", "localVersion": "0.2.0", "version": null, "installed": true},
                {"id": "other@m", "localVersion": "1.0.0", "installed": false},
                {"id": "bare@m", "localVersion": null, "installed": true},
            ]},
            {"name": "n"},
        ], "marketplaceLoadErrors": []});
        let got = codex_installed_versions(&answer);
        assert_eq!(Value::Object(got), json!({"demo@m": "0.2.0"}));
        assert!(codex_installed_versions(&json!(null)).is_empty());
    }

    /// The update route's `-s` comes only from one fresh, unambiguous answer.
    #[test]
    fn claude_scope_is_the_only_reported_scope() {
        let probes = ProbeState::default();
        assert_eq!(probes.claude_scope("a@m"), None);
        let gen = probes.generation.load(Ordering::Relaxed);
        probes.put(
            "claude:w1",
            json!({"plugins": [
                {"id": "a@m", "scope": "project"},
                {"id": "b@m", "scope": "user"},
                {"id": "b@m", "scope": "project"},
                {"id": "c@m", "scope": "managed"},
                {"id": "d@m", "scope": "user"},
            ]}),
            gen,
        );
        // Another workspace's answer: the same scope agrees, another differs.
        probes.put(
            "claude:w2",
            json!({"plugins": [{"id": "a@m", "scope": "project"}, {"id": "d@m", "scope": "local"}]}),
            gen,
        );
        probes.put(
            "connections:claude:w3",
            json!({"plugins": [{"id": "a@m", "scope": "user"}]}),
            gen,
        );
        assert_eq!(probes.claude_scope("a@m").as_deref(), Some("project"));
        assert_eq!(probes.claude_scope("b@m"), None);
        assert_eq!(probes.claude_scope("c@m"), None);
        assert_eq!(
            probes.claude_scope("d@m"),
            None,
            "scopes differ by workspace"
        );
        assert_eq!(probes.claude_scope("z@m"), None);
    }

    /// Per-workspace keys must not grow the cache without bound.
    #[test]
    fn the_probe_cache_is_capped() {
        let probes = ProbeState::default();
        for i in 0..CACHE_MAX * 2 {
            probes.put(&format!("claude:w{i}"), json!(i), 0);
        }
        let cache = crate::lock(&probes.cache);
        assert_eq!(cache.len(), CACHE_MAX);
        assert!(cache.contains_key(&format!("claude:w{}", CACHE_MAX * 2 - 1)));
    }

    fn found(source: &'static str, plugin: Option<&str>, name: &str, path: &str) -> ClaudeSkill {
        ClaudeSkill {
            source,
            plugin_id: plugin.map(str::to_string),
            name: name.into(),
            description: format!("claude's {name}"),
            path: PathBuf::from(path),
        }
    }

    /// Shapes from this host (claude 2.1.332, codex 0.164.0 `skills/list`,
    /// paths made generic): the same project, user and plugin skills both
    /// agents load are one row each; same names from different places, and
    /// two of one agent's own, are not.
    #[test]
    fn one_skill_both_agents_load_is_one_row() {
        let claude = vec![
            found(
                "project",
                None,
                "develop",
                "/w/.claude/skills/develop/SKILL.md",
            ),
            found(
                "user",
                None,
                "goldfish",
                "/h/.claude/skills/goldfish/SKILL.md",
            ),
            found("user", None, "review", "/h/.claude/skills/review/SKILL.md"),
            found(
                "project",
                None,
                "review",
                "/w/.claude/skills/review/SKILL.md",
            ),
            found(
                "plugin",
                Some("mycelium@mycelium"),
                "mycelium:analyze",
                "/h/.mycelium/skills/analyze/SKILL.md",
            ),
        ];
        let codex = json!({"skills": [
            {"name": "develop", "scope": "repo", "pluginId": null, "enabled": true,
             "description": "codex bridge", "path": "/w/.agents/skills/develop/SKILL.md"},
            {"name": "goldfish", "scope": "user", "pluginId": null, "enabled": true,
             "description": "x", "path": "/h/.agents/skills/goldfish/SKILL.md"},
            {"name": "mycelium:analyze", "scope": "user", "pluginId": "mycelium@mycelium",
             "enabled": false, "description": "x",
             "path": "/h/.codex/plugins/cache/mycelium/mycelium/0.7.2/skills/analyze/SKILL.md"},
            {"name": "mycelium:analyze", "scope": "user", "pluginId": "mycelium@other",
             "enabled": true, "description": "another market's",
             "path": "/h/.codex/plugins/cache/other/mycelium/1/skills/analyze/SKILL.md"},
            {"name": "skill-creator", "scope": "system", "enabled": true,
             "description": "codex's own", "path": "/h/.codex/skills/.system/skill-creator/SKILL.md"},
        ]});
        let rows = merge_skills(claude, Some(&codex), &[]);
        let named = |name: &str| rows.iter().filter(|r| r.name == name).collect::<Vec<_>>();
        let develop = named("develop");
        assert_eq!(develop.len(), 1);
        assert_eq!(develop[0].source, "project");
        assert_eq!(
            develop[0].description, "claude's develop",
            "claude's words kept"
        );
        assert_eq!(
            develop[0].codex.as_ref().unwrap().2.as_deref(),
            Some(Path::new("/w/.agents/skills/develop/SKILL.md")),
            "each agent keeps its own path"
        );
        assert!(develop[0].claude.is_some());
        assert_eq!(named("goldfish").len(), 1);
        assert!(named("goldfish")[0].codex.is_some());
        let review = named("review");
        assert_eq!(review.len(), 2, "a project and a user skill sharing a name");
        let analyze = named("mycelium:analyze");
        assert_eq!(analyze.len(), 2, "a different plugin id is another skill");
        let ours = analyze
            .iter()
            .find(|r| r.group == "plugin:mycelium@mycelium")
            .unwrap();
        assert_eq!(ours.plugin.as_deref(), Some("mycelium"));
        assert_eq!(ours.codex.as_ref().unwrap().0, "off");
        assert!(ours.claude.is_some());
        assert_eq!(named("skill-creator")[0].source, "system");
        assert_eq!(rows.len(), 7);
    }

    /// The live catalog (claude 2.1.331's own names) adds only what no file
    /// gives claude; MCP prompts are not skills; synced account skills take
    /// the name claude gives them.
    #[test]
    fn the_live_catalog_folds_into_file_rows() {
        let claude =
            vec![
            found("user", None, "goldfish", "/h/.claude/skills/goldfish/SKILL.md"),
            found(
                "plugin",
                Some("decks@chimaera-plugin-pptx"),
                "decks:decks",
                "/h/.claude/plugins/cache/chimaera-plugin-pptx/decks/0.3.0/skills/decks/SKILL.md",
            ),
            found("account", None, "docx", "/h/.claude/skills/synced/o_a/docx/SKILL.md"),
            found(
                "account",
                None,
                "deep-research",
                "/h/.claude/skills/synced/o_a/deep-research/SKILL.md",
            ),
            found("account", None, "goldfish", "/h/.claude/skills/synced/o_a/goldfish/SKILL.md"),
        ];
        let catalog: Vec<(String, String)> = [
            "goldfish",
            "decks:decks",
            "deep-research",
            "compact",
            "__remote-workflow",
            "docx",
            "anthropic-skills:deep-research",
            "claude.ai bioRxiv:analyze_preprint (MCP)",
        ]
        .iter()
        .map(|n| (n.to_string(), format!("catalog {n}")))
        .collect();
        let rows = merge_skills(claude, None, &catalog);
        let names: Vec<(&str, &str)> = rows.iter().map(|r| (r.name.as_str(), r.source)).collect();
        assert_eq!(
            names,
            vec![
                ("anthropic-skills:deep-research", "account"),
                ("anthropic-skills:goldfish", "account"),
                ("compact", "builtin"),
                ("decks:decks", "plugin"),
                ("deep-research", "builtin"),
                ("docx", "account"),
                ("goldfish", "user"),
            ]
        );
        assert_eq!(
            rows.iter()
                .find(|r| r.name == "goldfish")
                .unwrap()
                .description,
            "claude's goldfish",
            "the file's words, not the catalog's"
        );
    }

    #[test]
    fn synced_skills_come_from_the_signed_in_accounts_folder() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-synced-{}-{}",
            std::process::id(),
            chimaera_core::generate_token()
        ));
        let config = dir.join(".claude");
        let account = dir.join(".claude.json");
        let mine = config.join("skills/synced/0a-1b_2c-3d");
        let other = config.join("skills/synced/9f_8e");
        for d in [&mine, &other] {
            std::fs::create_dir_all(d.join("docx")).unwrap();
            std::fs::write(
                d.join("docx/SKILL.md"),
                "---\nname: docx\ndescription: d\n---\n",
            )
            .unwrap();
        }
        // Two accounts' folders and no account: neither is guessed.
        assert_eq!(synced_skills_dir(&config, &account), None);
        std::fs::write(
            &account,
            r#"{"numStartups":3,"oauthAccount":{"organizationUuid":"0a-1b","accountUuid":"2c-3d","emailAddress":"x"}}"#,
        )
        .unwrap();
        assert_eq!(synced_skills_dir(&config, &account), Some(mine.clone()));
        let skills = scan_skills(&mine);
        assert_eq!(skills.len(), 1);
        // An account that names a path is not an account.
        std::fs::write(
            &account,
            r#"{"oauthAccount":{"organizationUuid":"../x","accountUuid":"2c"}}"#,
        )
        .unwrap();
        std::fs::remove_dir_all(&other).unwrap();
        assert_eq!(
            synced_skills_dir(&config, &account),
            Some(mine),
            "a lone folder is the one"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A probe reads: agy's updater (spawned by `agy -p /usage`) must not
    /// rewrite whichever agy it ran, managed or the user's own.
    #[test]
    fn probes_never_start_an_agent_self_update() {
        let cmd = base_command(&["agy".into()], None, None);
        let (name, value) = crate::runtimes::AGY_NO_SELF_UPDATE;
        assert!(cmd
            .as_std()
            .get_envs()
            .any(|(k, v)| k == name && v == Some(std::ffi::OsStr::new(value))));
    }

    #[test]
    fn invalidation_rejects_in_flight_results_without_broadcasting_refreshes() {
        let probes = ProbeState::default();
        probes.put("codex", json!("before"), 0);
        probes.invalidate();
        assert_eq!(probes.changed_epoch(), 0);
        probes.put("codex", json!("stale"), 0);
        assert!(probes.get("codex").is_none());

        let generation = probes.generation.load(Ordering::Relaxed);
        probes.put("codex", json!("fresh"), generation);
        assert_eq!(probes.get("codex"), Some(json!("fresh")));
        probes.changed();
        assert_eq!(probes.changed_epoch(), 1);
        probes.put("codex", json!("stale after install"), generation);
        assert!(probes.get("codex").is_none());
    }

    #[test]
    fn claude_details_totals_parse_or_stay_none() {
        let text = "mycelium 0.7.2\n  Description: x\n\nComponent inventory\n  Skills (10)  analyze, core\n  Agents (0)\n  Hooks (3)  SessionStart, Stop  (harness-only)\n\nProjected token cost\n  Always-on:   ~1,086 tok   added to every session\n";
        assert_eq!(parse_claude_details(text), (Some(10), Some(3), Some(1086)));
        assert_eq!(parse_claude_details("nothing here"), (None, None, None));
    }

    #[test]
    fn details_sections_need_the_nonce_and_a_clean_end() {
        let n = "abc123";
        let out = format!(
            "login banner\n\
             \n\u{1e}{n} start 0\nSkills (1)\n\
             \u{1e}forged end 0 0\n\u{1e}{n}x start 1\nSkills (99)\n\
             \n\u{1e}{n} end 0 0\n\
             \n\u{1e}{n} start 1\nSkills (2)\n\n\u{1e}{n} end 1 3\n\
             \n\u{1e}{n} start 2\nSkills (3)\n\n\u{1e}{n} end 2 0\n\
             \n\u{1e}{n} start 3\nSkills (4)\n"
        );
        let sections = split_details(&out, n, 5);
        assert_eq!(sections.len(), 5);
        let first = sections[0].as_deref().unwrap();
        assert!(first.starts_with("Skills (1)\n"), "{first:?}");
        assert!(
            first.contains("Skills (99)"),
            "forged markers are plain text"
        );
        assert_eq!(parse_claude_details(first).0, Some(1));
        assert_eq!(sections[1], None, "a non-zero status drops the section");
        assert_eq!(
            sections[2].as_deref().map(parse_claude_details),
            Some((Some(3), None, None))
        );
        assert_eq!(sections[3], None, "cut off before its end marker");
        assert_eq!(sections[4], None, "never asked");

        // A mismatched end index or a start past the ask list opens nothing.
        let crossed = format!(
            "\u{1e}{n} start 0\nSkills (5)\n\u{1e}{n} end 1 0\n\
             \u{1e}{n} start 7\nSkills (6)\n\u{1e}{n} end 7 0\n"
        );
        assert_eq!(split_details(&crossed, n, 2), vec![None, None]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_batch_past_its_deadline_keeps_the_finished_sections() {
        use std::os::unix::fs::PermissionsExt;
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-probe-deadline-{}-{}",
            std::process::id(),
            chimaera_core::generate_token()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("claude");
        // The slow call leaves its pid behind: the deadline must take it too.
        std::fs::write(
            &bin,
            "#!/bin/bash\ncase \"$3\" in slow) echo $$ > \"${0%/*}/slow.pid\"; sleep 30;; esac\n\
             echo \"Skills (7)\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        // Run the new script once first: the first exec of a just-written
        // executable can be held by the OS's checks (macOS scans it) for
        // longer than the deadline below on a loaded machine — that is the
        // test's setup, not the batch's time.
        let warm = std::process::Command::new(&bin)
            .args(["plugin", "details", "warm"])
            .output()
            .unwrap();
        assert!(warm.status.success());
        let nonce = "n0nce";
        let argv: Vec<String> = [
            "/bin/bash",
            "-c",
            DETAILS_SCRIPT,
            "chimaera-probe",
            nonce,
            bin.to_str().unwrap(),
            "fast",
            "slow",
        ]
        .map(str::to_string)
        .to_vec();
        let started = Instant::now();
        let out = run_until(
            base_command(&argv, None, None),
            Duration::from_secs(3),
            false,
        )
        .await;
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the deadline held"
        );
        let sections = split_details(&out, nonce, 2);
        assert_eq!(
            sections[0].as_deref().map(parse_claude_details),
            Some((Some(7), None, None)),
            "{out:?}"
        );
        assert_eq!(sections[1], None);
        let slow: i32 = std::fs::read_to_string(dir.join("slow.pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let gone = (0..50).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            nix::sys::signal::kill(nix::unistd::Pid::from_raw(slow), None).is_err()
        });
        assert!(gone, "the call in flight at the deadline was killed too");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A batch under a login shell that runs out of time is hung up on (its
    /// HUP trap runs), never killed first; what it wrote still comes back.
    // A bash batch hung up on: Unix's login-shell path.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_login_shell_batch_past_its_deadline_is_hung_up_on() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-probe-hup-{}-{}",
            std::process::id(),
            chimaera_core::generate_token()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let sig = dir.join("signal");
        let script = format!(
            "trap 'echo hup > \"{}\"; exit 0' HUP; echo partial; sleep 30 & wait",
            sig.display()
        );
        let argv: Vec<String> = ["/bin/bash", "-c", &script].map(str::to_string).to_vec();
        let started = Instant::now();
        let out = run_until(
            base_command(&argv, None, None),
            Duration::from_millis(500),
            true,
        )
        .await;
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "the deadline held"
        );
        assert_eq!(out.trim(), "partial");
        let hung_up = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            std::fs::read_to_string(&sig).is_ok_and(|s| s.trim() == "hup")
        });
        assert!(hung_up, "the shell got SIGHUP before any SIGKILL");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hook_commands_summarize_to_the_script_and_its_verb() {
        assert_eq!(
            command_summary(
                r#"if [ -n "${PLUGIN_ROOT:-}" ]; then "$PLUGIN_ROOT/hooks/mycelium-codex-dispatch.sh" health; fi"#
            ),
            "mycelium-codex-dispatch.sh health"
        );
        assert_eq!(
            command_summary(
                r#"if [ -n "${PLUGIN_ROOT:-}" ]; then "${PLUGIN_ROOT}/hooks/mycelium-codex-dispatch.sh" mycelium-stop-check.sh; fi"#
            ),
            "mycelium-stop-check.sh",
            "a dispatcher names its handler"
        );
        assert_eq!(command_summary("echo hi"), "echo hi");
    }

    /// A hook's line never shows what may be a credential (from a
    /// hooks.json or inline in config.toml alike): leading assignments go,
    /// and the words stop at a credential flag, name, user URL or opaque
    /// key; with nothing left, only "command".
    #[test]
    fn hook_commands_never_show_credentials() {
        let cases = [
            (
                r#"TOKEN=abc123 curl -H "Authorization: Bearer x" https://h/x"#,
                "curl",
            ),
            (
                "curl -s https://example.org/hook -u alice:pw",
                "curl -s https://example.org/hook",
            ),
            ("curl https://bob:pw@example.org/x", "curl"),
            ("notify --token=abc", "notify"),
            ("send sk_live_1234567890abcdefGHIJ now", "send"),
            ("A=1 B=2 logger done", "logger done"),
            ("SECRET=x", "command"),
            ("run.sh 0123456789abcdef0123456789abcdef", "run.sh"),
            // The forms a Windows hook takes: PowerShell's environment
            // assignments, its parameters in any case, cmd, backslash paths.
            (
                "$env:API_TOKEN='abc123'; Invoke-RestMethod https://h/x",
                "Invoke-RestMethod https://h/x",
            ),
            ("$Env:KEY = 'v'; notify done", "notify done"),
            (
                "powershell -NoProfile -EncodedCommand SQBFAFgAIAAoAGkAdwByACkA",
                "powershell -NoProfile",
            ),
            ("pwsh -enc SQBFAFgA", "pwsh"),
            (
                "Invoke-WebRequest -Uri https://h/x -Headers @{a=1}",
                "Invoke-WebRequest -Uri https://h/x",
            ),
            ("Send-Alert -Credential $c", "Send-Alert"),
            ("notify -Token abc", "notify"),
            (
                r#""C:/Program Files/Tool/tool.exe" --token=abc"#,
                "C:/Program Files/Tool/tool.exe",
            ),
            (
                r"pwsh -NoProfile -File C:\hooks\guard.PS1 check",
                "guard.PS1 check",
            ),
            (r"cmd /d /c C:\hooks\notify.cmd", "notify.cmd"),
        ];
        for (command, shown) in cases {
            assert_eq!(command_summary(command), shown, "{command}");
        }
        assert_eq!(command_summary("make lint"), "make lint");
        // Ordinary commands keep their words: a program named after a
        // credential word is still the program, `-p` is not a credential
        // flag, and hyphenated names and dates are not keys.
        for shown in [
            "mkdir -p dir",
            "update-token --check",
            "~/bin/tokenizer run",
            "apikey-check",
            "deploy release-2024-12-10-build",
        ] {
            assert_eq!(command_summary(shown), shown);
        }
        assert_eq!(
            command_summary("deploy https://h/x?key=0123456789abcdefABCDEF01"),
            "deploy",
            "a key in a URL is still hidden"
        );
        assert_eq!(
            command_summary("/usr/local/bin/python3.12 -m tool2024x"),
            "/usr/local/bin/python3.12 -m tool2024x",
            "a path is not a key"
        );
        assert_eq!(pascal("post_tool_use"), "PostToolUse");
    }

    /// A hook declared inline in config.toml (or in a plugin.json) has no
    /// hooks.json behind its key; the list's own `command` names it (codex
    /// 0.176.0, `handlerType: "command"`). Without one, the file read stays.
    #[test]
    fn codex_hooks_take_the_listed_command_first() {
        let raw = json!({"hooks": {"hooks": [
            {
                "key": "/nowhere/config.toml:user_prompt_submit:0:0",
                "eventName": "userPromptSubmit",
                "handlerType": "command",
                "command": "\"$HOME/hooks/guard.sh\" check",
                "sourcePath": "/nowhere/config.toml",
                "source": "user",
            },
            {
                "key": "/nowhere/hooks.json:stop:0:0",
                "eventName": "stop",
                "handlerType": "mcpTool",
                "sourcePath": "/nowhere/hooks.json",
            },
            {
                "key": "/nowhere/config.toml:stop:0:1",
                "eventName": "stop",
                "handlerType": "command",
                "command": "x".repeat(4096),
                "sourcePath": "/nowhere/config.toml",
            },
        ]}});
        let hooks = codex_hooks(&raw);
        assert_eq!(hooks[0]["command"], "guard.sh check");
        assert_eq!(hooks[0]["event"], "UserPromptSubmit");
        assert_eq!(hooks[1]["command"], Value::Null, "no command, no file");
        assert!(hooks[2]["command"].as_str().unwrap().len() <= 80);
    }

    #[test]
    fn skill_frontmatter_handles_quotes_and_folding() {
        let md = "---\nname: develop\ndescription: \"Run it \\\"locally\\\"\"\n---\nbody";
        assert_eq!(
            skill_frontmatter(md),
            Some(("develop".into(), "Run it \"locally\"".into()))
        );
        let folded = "---\nname: x\ndescription: >\n  one\n  two\n---\n";
        assert_eq!(
            skill_frontmatter(folded),
            Some(("x".into(), "one two".into()))
        );
        assert_eq!(skill_frontmatter("no frontmatter"), None);
    }
}
