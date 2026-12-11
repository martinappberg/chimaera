//! Idle chats give their agent process back.
//!
//! A chat that has sat idle keeps its row, its journal and its attached
//! windows, and loses only the process (`ChatManager::sleep`). Whatever
//! next speaks to it — the user, another agent, a plugin, the daemon —
//! goes through `ChatManager::command_as`, which holds the command and
//! asks for a process through the wake hook registered here; the wake
//! respawns the chat resuming its native conversation and the held
//! commands reach the new process first. So nothing that can reach a
//! running chat is turned away by a sleeping one.
//!
//! Sleeping is only ever done to a chat nothing waits on. The engine's
//! `busy()` is the one check of what the protocol reports (a turn, a
//! queued message, a pending answer, background or scheduled work, a goal,
//! Remote Control); [`sleep`] adds what only the daemon knows.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

use super::{ChatRecipe, RemoteControlAtStart};
use crate::agent_state::{AgentKind, AgentState};
use crate::state::AppState;

/// How long a wake waits for a view switch, rewind or fork to finish.
const SWITCH_WAIT: Duration = Duration::from_secs(60);
/// How long a wake waits for the sleep's own stop to finish.
const STOP_WAIT: Duration = Duration::from_secs(60);
const STOP_WAIT_POLL: Duration = Duration::from_millis(50);

/// How often idle chats are looked at.
const SWEEP_EVERY: Duration = Duration::from_secs(60);

/// Whether chats of this agent sleep by themselves. Waking has to be
/// unnoticeable for that: measured 2026-12-10, a resumed process is ready
/// in about 0.3 s for Claude, 0.5 s for Codex and 1.4 s for Antigravity
/// (`agy acp`). Cursor took 6.7 s to its first reply and Grok Build is
/// unmeasured, so those sleep only when asked to (`POST …/sleep`).
pub(super) fn sleeps_by_itself(kind: AgentKind) -> bool {
    match kind {
        AgentKind::Claude | AgentKind::Codex => true,
        AgentKind::Antigravity => !ANTIGRAVITY_STARTS_SLOWLY,
        _ => false,
    }
}

/// On Windows `agy` takes about 2 s to start on an idle computer and 29 to
/// 75 s while its CPUs are busy (PROTOCOL.md Pass 76): a wake the user
/// would wait on. There an Antigravity chat sleeps only when asked to.
const ANTIGRAVITY_STARTS_SLOWLY: bool = cfg!(windows);

/// Register the wake hook and start the idle sweep. Once per daemon.
pub(crate) fn start(state: &Arc<AppState>) {
    if state
        .chat_sleep_started
        .swap(true, std::sync::atomic::Ordering::Relaxed)
    {
        return;
    }
    let weak = Arc::downgrade(state);
    state.chat.on_wake(Box::new(move |id| {
        if let Some(state) = weak.upgrade() {
            let id = id.to_string();
            tokio::spawn(async move { wake(&state, &id).await });
        }
    }));
    let weak = Arc::downgrade(state);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(SWEEP_EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            let Some(state) = weak.upgrade() else { return };
            sweep(&state).await;
        }
    });
}

/// Put every chat to sleep that has been idle for the configured time.
async fn sweep(state: &Arc<AppState>) {
    let Some(after) = crate::lock(&state.settings).sleep_after() else {
        return;
    };
    let after_ms = u64::try_from(after.as_millis()).unwrap_or(u64::MAX);
    for info in state.chat.list() {
        if !info.has_process() || state.chat.idle_ms(&info.id).is_none_or(|ms| ms < after_ms) {
            continue;
        }
        let kind = crate::lock(&state.agents).get(&info.id).map(|r| r.kind);
        if !kind.is_some_and(sleeps_by_itself) {
            continue;
        }
        match sleep(state, &info.id).await {
            Ok(()) => tracing::info!(id = %info.id, "idle chat put to sleep"),
            Err(reason) => {
                // Asked again after another idle period, not every tick:
                // the process check below reads the process table.
                state.chat.touch(&info.id);
                tracing::debug!(id = %info.id, %reason, "idle chat stays awake");
            }
        }
    }
}

/// Stop `id`'s agent process and keep the chat. `Err` says why not, in
/// words that finish "This chat stays awake because …". A chat already
/// asleep, or on its way there, is left as it is: `Ok`.
pub(crate) async fn sleep(state: &Arc<AppState>, id: &str) -> Result<(), String> {
    let Some(info) = state.chat.get(id) else {
        return Err("it is not a chat".into());
    };
    if info.alive && info.asleep {
        return Ok(());
    }
    if state.stopping.load(std::sync::atomic::Ordering::Relaxed) {
        return Err("Chimaera is stopping".into());
    }
    let Some(agent_state) = crate::lock(&state.agents).get(id).map(|r| r.state) else {
        return Err("it is closing".into());
    };
    // Same words as the engine's `busy` for a pending ask, which a turn in
    // flight would otherwise hide behind "it is working".
    if agent_state == AgentState::NeedsPermission || info.pending_permission {
        return Err("it is waiting for an answer".into());
    }
    if agent_state == AgentState::Running {
        return Err("it is working".into());
    }
    if crate::lock(&state.chat_switching).contains_key(id)
        || crate::lock(&state.worktree_setups).contains_key(id)
        || crate::lock(&state.chat_waking).contains(id)
    {
        return Err("it is still starting".into());
    }
    if let Some(busy) = state.chat.busy(id) {
        return Err(busy.0.into());
    }
    // A wake starts from the recipe; without one the chat could not come
    // back.
    if !crate::lock(&state.chat_recipes).contains_key(id) {
        return Err("it could not be started again".into());
    }
    // No agent reports a program it started and left running (a dev server
    // it was asked to leave up, a command it did not wait for), and the
    // stop ends it with the tree: the processes themselves are looked at.
    if info.has_process() && leaves_programs(state, id).await {
        return Err("a program it started is still running".into());
    }
    state
        .chat
        .sleep(id)
        .await
        .map_err(|busy| busy.0.to_string())?;
    state.changes.notify_waiters();
    Ok(())
}

/// Whether a program the agent started for the conversation still runs in
/// the tree the stop would end. The agent's own helpers and MCP servers
/// start with the process, before its first turn; what started since, other
/// than the agent itself, was started for the conversation. Asked only
/// after a turn in this process, and of the processes the stop acts on (the
/// Job Object on Windows, the process group on Unix), not by walking parent
/// pids: a program whose shell exited is an orphan the stop still ends.
async fn leaves_programs(state: &Arc<AppState>, id: &str) -> bool {
    let first_turn_ms = state.chat.first_turn_since_spawn(id);
    let Some(agent) = state.chat.process_group(id) else {
        return false;
    };
    let members = match first_turn_ms {
        Some(_) => stop_would_end(state, id, agent).await,
        None => None,
    };
    keeps_awake(first_turn_ms, agent, members.as_deref())
}

/// One process a stop would end: its pid, and when it started (epoch ms;
/// `None` when it can't be asked, such as another account's).
type Member = (u32, Option<u64>);

/// Start times are read in whole seconds: a second of slack, on the careful
/// side.
const START_SLACK_MS: u64 = 1000;

/// The rule, over what [`stop_would_end`] read: with no turn yet in this
/// process nothing was started for the conversation; an unreadable table
/// (`None`) counts as running; otherwise any member other than the agent
/// that started at or after the first turn, or whose start is unknown.
fn keeps_awake(first_turn_ms: Option<u64>, agent: u32, members: Option<&[Member]>) -> bool {
    let Some(first_turn_ms) = first_turn_ms else {
        return false;
    };
    let Some(members) = members else {
        return true;
    };
    let since = first_turn_ms.saturating_sub(START_SLACK_MS);
    members
        .iter()
        .any(|&(pid, started)| pid != agent && started.is_none_or(|ms| ms >= since))
}

/// Unix: the members of the agent's process group, which the stop signals
/// (the group's id is the agent's pid). An orphan is reparented to pid 1
/// and stays in the group.
#[cfg(unix)]
async fn stop_would_end(_state: &Arc<AppState>, _id: &str, agent: u32) -> Option<Vec<Member>> {
    group_members(agent).await
}

/// Windows: the processes in the agent's Job Object that the stop ends
/// (`ProcessTree::end_except_windowed`: programs showing windows of their
/// own are let go, and so not counted). `None` when the job can't be asked.
#[cfg(windows)]
async fn stop_would_end(state: &Arc<AppState>, id: &str, _agent: u32) -> Option<Vec<Member>> {
    let view = state.chat.tree_view(id)?;
    let ended = tokio::task::spawn_blocking(move || view.ended_by_stop())
        .await
        .ok()??;
    Some(
        ended
            .into_iter()
            .map(|(pid, started_s)| (pid, started_s.map(|s| s.saturating_mul(1000))))
            .collect(),
    )
}

/// One row of `ps`: pid, process group id, seconds since it started.
#[cfg(any(unix, test))]
type ProcessRow = (u32, u32, u64);

/// The rows of `table` in group `pgid`, each with its start (epoch ms).
#[cfg(any(unix, test))]
fn in_group(table: &[ProcessRow], pgid: u32, now_ms: u64) -> Vec<Member> {
    table
        .iter()
        .filter(|&&(_, group, _)| group == pgid)
        .map(|&(pid, _, age_s)| (pid, Some(now_ms.saturating_sub(age_s.saturating_mul(1000)))))
        .collect()
}

/// `ps`'s elapsed time, `[[dd-]hh:]mm:ss`, in seconds.
#[cfg(any(unix, test))]
fn parse_etime(text: &str) -> Option<u64> {
    let (days, clock) = match text.split_once('-') {
        Some((days, clock)) => (days.parse::<u64>().ok()?, clock),
        None => (0, text),
    };
    let mut seconds = 0u64;
    let mut parts = 0;
    for part in clock.split(':') {
        seconds = seconds.checked_mul(60)?.checked_add(part.parse().ok()?)?;
        parts += 1;
    }
    (2..=3).contains(&parts).then_some(days * 86_400 + seconds)
}

#[cfg(any(unix, test))]
fn parse_process_table(text: &str) -> Vec<ProcessRow> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse().ok()?;
            let pgid = fields.next()?.parse().ok()?;
            let age = parse_etime(fields.next()?)?;
            Some((pid, pgid, age))
        })
        .collect()
}

/// The members of process group `pgid` (`ps`), each with its start. `None`
/// when the table cannot be read or did not answer in time.
#[cfg(unix)]
async fn group_members(pgid: u32) -> Option<Vec<Member>> {
    let mut ps = tokio::process::Command::from(chimaera_core::proc::command("ps"));
    ps.args(["-A", "-o", "pid=,pgid=,etime="])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(5), ps.output())
        .await
        .ok()?
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let table = parse_process_table(&String::from_utf8_lossy(&out.stdout));
    Some(in_group(&table, pgid, crate::session_view::now_ms()))
}

/// Start a sleeping chat's process again. One wake per chat at a time; a
/// failure ends the chat with the reason in its transcript.
pub(crate) async fn wake(state: &Arc<AppState>, id: &str) {
    // A view switch, rewind or fork owns the chat's lifecycle while its
    // guard is held: wait for it, unmarked, so the switch's own exit
    // handling is not refused. `ChatSwitchGuard::acquire` refuses while
    // this wake is marked, and the mark is set before each look, so of a
    // switch and a wake that start together exactly one goes on. A switch
    // that replaced the chat took what it held (`stop_for_respawn`).
    let deadline = tokio::time::Instant::now() + SWITCH_WAIT;
    loop {
        if !crate::lock(&state.chat_waking).insert(id.to_string()) {
            return;
        }
        if !crate::lock(&state.chat_switching).contains_key(id) {
            break;
        }
        crate::lock(&state.chat_waking).remove(id);
        if tokio::time::Instant::now() >= deadline {
            return;
        }
        tokio::time::sleep(STOP_WAIT_POLL).await;
    }
    let result = wake_inner(state, id).await;
    crate::lock(&state.chat_waking).remove(id);
    if let Err(err) = result {
        tracing::warn!(%id, %err, "a sleeping chat could not be started");
        // Only a chat that was ended here is in error: one that is gone, or
        // whose stop outlasted the wait, keeps what it holds for the next
        // command's wake.
        let ended = state
            .chat
            .fail_wake(id, format!("The agent could not be started again: {err}"))
            .await;
        if ended {
            if let Some(record) = crate::lock(&state.agents).get_mut(id) {
                record.state = AgentState::Errored;
            }
        }
    }
    state.changes.notify_waiters();
}

async fn wake_inner(state: &Arc<AppState>, id: &str) -> Result<(), String> {
    let Some(info) = state.chat.get(id) else {
        return Ok(());
    };
    if !info.asleep || state.stopping.load(std::sync::atomic::Ordering::Relaxed) {
        return Ok(());
    }
    // The sleep's stop may still be running: the session takes a new
    // process only once the old one is gone. The driver bounds its own stop
    // (SIGKILL after its grace), then the journal is flushed, which a slow
    // filesystem can stretch.
    let deadline = tokio::time::Instant::now() + STOP_WAIT;
    while state.chat.is_stopping(id) {
        if tokio::time::Instant::now() >= deadline {
            return Err("the agent did not stop in time".into());
        }
        tokio::time::sleep(STOP_WAIT_POLL).await;
    }
    if !state.chat.is_asleep(id) {
        return Ok(());
    }
    let Some(stored) = crate::lock(&state.chat_recipes).get(id).cloned() else {
        return Err("its launch settings are gone".into());
    };
    let kind = stored.kind;
    let recorded: Vec<std::path::PathBuf> = crate::lock(&state.agents)
        .get(id)
        .and_then(|r| r.transcript_path.clone())
        .into_iter()
        .collect();
    // Only a handle the agent can reopen: Claude needs its transcript on
    // disk (see `resurrect_chat`). Without one the chat starts fresh and
    // the journal still shows what was said.
    let resume = match info.native_session_id.clone() {
        Some(native) if kind == AgentKind::Claude => crate::claude_store::find(
            state.claude_projects_dir.clone(),
            native.clone(),
            recorded,
            vec![stored.workspace_root.clone()],
        )
        .await
        .map(|_| native),
        other => other,
    };
    let (settings, mcp_config, bin, version) = super::resolve_respawn_inputs(
        state,
        id,
        kind,
        &stored.workspace_root,
        &stored.workspace_id,
        &stored.theme,
        resume.as_deref(),
    )
    .await?;
    let carry = state.chat.slept_carryover(id).unwrap_or_default();
    let recipe = ChatRecipe {
        bin,
        version,
        settings,
        mcp_config,
        // The conversation's own model, effort and mode come back from its
        // record (`spawn_chat_session`); the launch pick is history.
        model: None,
        resume,
        fork_at: None,
        rollback_turns: None,
        revert_before_turn: None,
        // A chat with the bridge on never sleeps.
        remote_control: RemoteControlAtStart::No,
        carry_ultracode: carry.ultracode,
        carried: Default::default(),
        mastermind: crate::workspaces::workspace_mastermind_mode(state, &stored.workspace_id, id),
        created_at_ms: Some(info.created_at_ms),
        auto_compact: None,
        mode_override: None,
        ..stored
    };
    super::spawn_chat_session(state, id.to_string(), recipe, None)
        .await
        .map(|_| ())
        .map_err(|err| format!("{err:#}"))
}

/// POST /api/v1/sessions/{id}/sleep — the rail's "Sleep". 204, or
/// 409 with why the chat stays awake.
pub(crate) async fn sleep_route(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    if state.chat.get(&id).is_none() {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": format!("unknown chat session {id}")})),
        )
            .into_response();
    }
    match sleep(&state, &id).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(reason) => (
            StatusCode::CONFLICT,
            Json(json!({"error": format!("This chat stays awake because {reason}.")})),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn etime_reads_every_ps_shape() {
        assert_eq!(parse_etime("00:07"), Some(7));
        assert_eq!(parse_etime("12:07"), Some(727));
        assert_eq!(parse_etime("01:00:00"), Some(3600));
        assert_eq!(parse_etime("2-01:00:05"), Some(2 * 86_400 + 3605));
        assert_eq!(parse_etime("7"), None);
        assert_eq!(parse_etime("a:b"), None);
    }

    /// The agent is 10, started at 1 000 s; its first turn began at
    /// 2 000 s.
    const AGENT: u32 = 10;
    const FIRST_TURN: u64 = 2_000_000;

    #[test]
    fn a_program_whose_shell_exited_keeps_the_chat_awake() {
        // 12 was started by a shell during the turn; the shell has exited,
        // so nothing names 12's parent, but it is in the tree the stop ends.
        let members = [(AGENT, Some(1_000_000)), (12, Some(2_050_000))];
        assert!(keeps_awake(Some(FIRST_TURN), AGENT, Some(&members)));
    }

    #[test]
    fn a_helper_older_than_the_first_turn_does_not() {
        // 11 is an MCP server the agent started with itself.
        let members = [(AGENT, Some(1_000_000)), (11, Some(1_001_000))];
        assert!(!keeps_awake(Some(FIRST_TURN), AGENT, Some(&members)));
        // One that started within the second before the turn is counted:
        // starts are read in whole seconds.
        let members = [(AGENT, Some(1_000_000)), (11, Some(FIRST_TURN - 500))];
        assert!(keeps_awake(Some(FIRST_TURN), AGENT, Some(&members)));
    }

    #[test]
    fn nothing_running_but_the_agent_sleeps() {
        let members = [(AGENT, Some(1_000_000))];
        assert!(!keeps_awake(Some(FIRST_TURN), AGENT, Some(&members)));
        assert!(!keeps_awake(Some(FIRST_TURN), AGENT, Some(&[])));
    }

    #[test]
    fn no_turn_yet_sleeps_whatever_runs() {
        let members = [(AGENT, Some(1_000_000)), (12, Some(2_050_000))];
        assert!(!keeps_awake(None, AGENT, Some(&members)));
        assert!(!keeps_awake(None, AGENT, None));
    }

    #[test]
    fn an_unreadable_table_or_start_stays_awake() {
        assert!(keeps_awake(Some(FIRST_TURN), AGENT, None));
        // A process this daemon may not ask (another account's).
        let members = [(AGENT, Some(1_000_000)), (30, None)];
        assert!(keeps_awake(Some(FIRST_TURN), AGENT, Some(&members)));
    }

    #[test]
    fn the_group_is_read_from_ps() {
        let now = 1_000_000;
        // 10 leads the group; 11 its MCP server; 13 an orphan of the group
        // (its parent is 1); 99 is another group's.
        let table = parse_process_table("10 10 02:00\n11 10 01:40\n13 10 00:20\n99 99 00:01\n");
        let mut members = in_group(&table, 10, now);
        members.sort_unstable();
        assert_eq!(
            members,
            vec![
                (10, Some(now - 120_000)),
                (11, Some(now - 100_000)),
                (13, Some(now - 20_000)),
            ]
        );
        assert!(keeps_awake(Some(now - 60_000), 10, Some(&members)));
        assert!(!keeps_awake(Some(now - 10_000), 10, Some(&members)));
    }

    #[test]
    fn antigravity_sleeps_by_itself_except_on_windows() {
        assert!(sleeps_by_itself(AgentKind::Claude));
        assert!(sleeps_by_itself(AgentKind::Codex));
        assert_eq!(sleeps_by_itself(AgentKind::Antigravity), !cfg!(windows));
        assert!(!sleeps_by_itself(AgentKind::Cursor));
    }

    /// Unix: a program a shell left running (`&`) is still in the group
    /// after the shell has exited, and the group is what is read. No wait on
    /// time: the shell has started the program before it exits.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_group_holds_a_program_whose_shell_exited() {
        let before = crate::session_view::now_ms();
        let mut cmd = chimaera_core::proc::command("sh");
        cmd.args(["-c", "sleep 600 >/dev/null 2>&1 & exit 0"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let (mut shell, tree) =
            chimaera_core::proc::spawn_tree(&mut cmd, chimaera_core::proc::TreePolicy::default())
                .expect("start sh");
        let leader = shell.id();
        let status = shell.wait().expect("sh exits");
        let members = group_members(leader).await;
        tree.kill();
        assert!(status.success());
        let members = members.expect("ps answers");
        assert!(
            members.iter().any(|&(pid, _)| pid != leader),
            "the orphan is in the group: {members:?}"
        );
        assert!(keeps_awake(Some(before), leader, Some(&members)));
    }
}
