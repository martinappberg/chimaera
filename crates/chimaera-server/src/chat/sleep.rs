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
    matches!(
        kind,
        AgentKind::Claude | AgentKind::Codex | AgentKind::Antigravity
    )
}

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
                // the process check below runs `ps`.
                state.chat.touch(&info.id);
                tracing::debug!(id = %info.id, %reason, "idle chat stays awake");
            }
        }
    }
}

/// Stop `id`'s agent process and keep the chat. `Err` says why not, in
/// words that finish "This chat stays awake because …".
pub(crate) async fn sleep(state: &Arc<AppState>, id: &str) -> Result<(), String> {
    let Some(info) = state.chat.get(id) else {
        return Err("it is not a chat".into());
    };
    if state.stopping.load(std::sync::atomic::Ordering::Relaxed) {
        return Err("Chimaera is stopping".into());
    }
    let Some((kind, agent_state)) = crate::lock(&state.agents)
        .get(id)
        .map(|r| (r.kind, r.state))
    else {
        return Err("it is closing".into());
    };
    if matches!(
        agent_state,
        AgentState::Running | AgentState::NeedsPermission
    ) {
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
    // Claude reports the work it leaves running (`busy` above). Codex and
    // the ACP agents report none, so the processes themselves are looked
    // at: the stop ends every one of them.
    if kind != AgentKind::Claude && info.has_process() && leaves_processes(state, id).await {
        return Err("a command it started is still running".into());
    }
    state
        .chat
        .sleep(id)
        .await
        .map_err(|busy| busy.0.to_string())?;
    state.changes.notify_waiters();
    Ok(())
}

/// Whether a command the agent started is still running: Codex and the ACP
/// agents report no background work, and stopping the process ends it. The
/// sign is a command row that started and never settled (the engine's
/// `open_command_since`), confirmed against the process table so a row the
/// agent forgot to close does not keep a chat awake for good: some
/// descendant of the agent must be as young as that row. The agent's own
/// helpers and MCP servers are older than any command still open, except
/// one started with the very command that is, which is busy either way. An
/// unreadable table counts as running.
async fn leaves_processes(state: &Arc<AppState>, id: &str) -> bool {
    let Some(since_ms) = state.chat.open_command_since(id) else {
        return false;
    };
    let Some(root) = state.chat.process_group(id) else {
        return false;
    };
    let Some(table) = process_table().await else {
        return true;
    };
    let now = crate::session_view::now_ms();
    // `etime` is whole seconds: a second of slack, on the careful side.
    started_since(&table, root, now, since_ms.saturating_sub(1000))
}

/// One row of the process table: pid, parent pid, seconds since it started.
type ProcessRow = (u32, u32, u64);

/// Whether any descendant of `root` started at or after `since_ms`.
fn started_since(table: &[ProcessRow], root: u32, now_ms: u64, since_ms: u64) -> bool {
    let mut queue = vec![root];
    let mut seen = std::collections::HashSet::from([root]);
    while let Some(parent) = queue.pop() {
        for &(pid, ppid, age_s) in table {
            if ppid != parent || !seen.insert(pid) {
                continue;
            }
            if now_ms.saturating_sub(age_s.saturating_mul(1000)) >= since_ms {
                return true;
            }
            queue.push(pid);
        }
    }
    false
}

/// `ps`'s elapsed time, `[[dd-]hh:]mm:ss`, in seconds.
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

fn parse_process_table(text: &str) -> Vec<ProcessRow> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse().ok()?;
            let ppid = fields.next()?.parse().ok()?;
            let age = parse_etime(fields.next()?)?;
            Some((pid, ppid, age))
        })
        .collect()
}

/// Every process's pid, parent and age; `None` when it cannot be read
/// (a platform without `ps`, or one that did not answer in time).
async fn process_table() -> Option<Vec<ProcessRow>> {
    if !cfg!(unix) {
        return None;
    }
    let mut ps = tokio::process::Command::new("ps");
    ps.args(["-A", "-o", "pid=,ppid=,etime="])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(5), ps.output())
        .await
        .ok()?
        .ok()?;
    out.status
        .success()
        .then(|| parse_process_table(&String::from_utf8_lossy(&out.stdout)))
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

    #[test]
    fn only_a_descendant_started_after_the_first_tool_call_counts() {
        let now = 1_000_000;
        // 10 is the agent; 11 its MCP server (100 s old); 12 a shell a tool
        // started 20 s ago with its child 13; 99 someone else's process.
        let table =
            parse_process_table("10 1 02:00\n11 10 01:40\n12 10 00:20\n13 12 00:20\n99 1 00:01\n");
        assert!(started_since(&table, 10, now, now - 60_000));
        // Nothing of the agent's is younger than 10 s.
        assert!(!started_since(&table, 10, now, now - 10_000));
        // The MCP server alone.
        assert!(!started_since(&table[..2], 10, now, now - 60_000));
    }
}
