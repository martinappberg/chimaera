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
    let chats = state.chat.list();
    // Every tick while a command row is open, idle or not, and with sleeping
    // off too (the rail's Sleep asks the same question): a descendant whose
    // age can't be read is aged from when it was first seen (`FirstSeen`), so
    // one that outlived the command it came with is old by the time a sleep
    // asks.
    #[cfg(windows)]
    {
        forget_first_seen_except(|id| chats.iter().any(|c| c.id == id && c.has_process()));
        for info in chats.iter().filter(|c| c.has_process()) {
            let kind = crate::lock(&state.agents).get(&info.id).map(|r| r.kind);
            if kind.is_some_and(|k| k != AgentKind::Claude) {
                leaves_processes(state, &info.id).await;
            }
        }
    }
    let Some(after) = crate::lock(&state.settings).sleep_after() else {
        return;
    };
    let after_ms = u64::try_from(after.as_millis()).unwrap_or(u64::MAX);
    for info in chats {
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
    // Asked before `can_sleep`, whose stopping and still-starting checks
    // come first for the update probe's sake: a sleeping chat being woken is
    // not idle there, while a Sleep asked of it has nothing left to do.
    if state
        .chat
        .get(id)
        .is_some_and(|info| info.alive && info.asleep)
    {
        return Ok(());
    }
    if !can_sleep(state, id).await? {
        return Ok(());
    }
    state
        .chat
        .sleep(id)
        .await
        .map_err(|busy| busy.0.to_string())?;
    state.changes.notify_waiters();
    Ok(())
}

/// Also used by the remote update probe. An already sleeping chat is
/// idle too, but needs no second stop.
pub(crate) async fn can_sleep(state: &Arc<AppState>, id: &str) -> Result<bool, String> {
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
    if info.alive && info.asleep {
        return Ok(false);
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
    Ok(true)
}

/// Whether a command the agent started is still running: Codex and the ACP
/// agents report no background work, and stopping the process ends it. The
/// sign is a command row that started and never settled (the engine's
/// `open_command_since`), confirmed against the process table so a row the
/// agent forgot to close does not keep a chat awake for good: some
/// descendant of the agent must be as young as that row. The agent's own
/// helpers and MCP servers are older than any command still open, except
/// one started with the very command that is, which is busy either way. An
/// unreadable table counts as running. On Windows [`sweep`] also asks every
/// tick while a row is open, so a descendant whose age can't be read has a
/// first sighting to be aged from ([`descendants`]).
async fn leaves_processes(state: &Arc<AppState>, id: &str) -> bool {
    let Some(since_ms) = state.chat.open_command_since(id) else {
        return false;
    };
    let Some(root) = state.chat.process_group(id) else {
        return false;
    };
    #[cfg(unix)]
    let table = process_table(root).await;
    #[cfg(windows)]
    let table = process_table(id, root).await;
    let Some(table) = table else {
        return true;
    };
    let now = crate::session_view::now_ms();
    // Ages are whole seconds: a second of slack, on the careful side.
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
fn parse_process_table(text: &str, root: u32) -> Option<Vec<ProcessRow>> {
    // Missing columns can hide a running child. Only trust a complete
    // snapshot that includes the agent we are about to put to sleep.
    let rows = text
        .lines()
        .map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse().ok()?;
            let ppid = fields.next()?.parse().ok()?;
            let age = parse_etime(fields.next()?)?;
            Some((pid, ppid, age))
        })
        .collect::<Option<Vec<_>>>()?;
    rows.iter().any(|row| row.0 == root).then_some(rows)
}

/// The rows [`started_since`] walks from `root`: every process's pid,
/// parent and age (`ps`). `None` when it cannot be read or did not answer
/// in time.
#[cfg(unix)]
async fn process_table(root: u32) -> Option<Vec<ProcessRow>> {
    let text = crate::compute::process_table(&["pid=", "ppid=", "etime="]).await?;
    parse_process_table(&text, root)
}

/// The rows [`started_since`] walks from `root`: chat `id`'s agent's
/// descendants from one process snapshot, each aged from its creation time.
/// Asking a process its age opens it, so only the agent's own tree is asked.
/// `None` when no snapshot could be taken.
#[cfg(windows)]
async fn process_table(id: &str, root: u32) -> Option<Vec<ProcessRow>> {
    let id = id.to_string();
    tokio::task::spawn_blocking(move || {
        let table: Vec<(u32, u32)> = chimaera_core::win::processes()
            .into_iter()
            .map(|p| (p.pid, p.parent))
            .collect();
        if table.is_empty() {
            return None;
        }
        let now_s = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_secs();
        let mut first_seen = FIRST_SEEN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Some(descendants(
            &table,
            chimaera_core::proc::pid_started_at,
            root,
            now_s,
            &id,
            &mut first_seen,
        ))
    })
    .await
    .ok()
    .flatten()
}

/// Every chat's [`FirstSeen`]; [`sweep`] drops the chats with no process.
#[cfg(windows)]
static FIRST_SEEN: std::sync::LazyLock<std::sync::Mutex<FirstSeen>> =
    std::sync::LazyLock::new(Default::default);

#[cfg(windows)]
fn forget_first_seen_except(live: impl Fn(&str) -> bool) {
    FIRST_SEEN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .retain_chats(live);
}

/// The most descendants [`FirstSeen`] remembers across every chat. Past it a
/// new one is not remembered and counts as just started at each look, the
/// careful side.
#[cfg(any(windows, test))]
const FIRST_SEEN_MAX: usize = 4096;

/// When the daemon first saw each descendant whose start it cannot read (in
/// seconds since the epoch), which [`descendants`] then ages it from. Keyed
/// by chat, pid, and the parent's pid and start: the parent's start tells a
/// reused pid under another parent apart, as the start does for a readable
/// one. An entry goes when a walk of its chat no longer finds it.
#[cfg(any(windows, test))]
#[derive(Default)]
struct FirstSeen {
    at: std::collections::HashMap<FirstSeenKey, u64>,
}

/// (chat id, pid, parent pid, parent's start).
#[cfg(any(windows, test))]
type FirstSeenKey = (String, u32, u32, u64);

#[cfg(any(windows, test))]
impl FirstSeen {
    /// When `key` was first seen; `now_s` when this is the first time.
    fn see(&mut self, key: FirstSeenKey, now_s: u64) -> u64 {
        if let Some(&first) = self.at.get(&key) {
            return first;
        }
        if self.at.len() < FIRST_SEEN_MAX {
            self.at.insert(key, now_s);
        }
        now_s
    }

    /// Keep chat `id`'s entries that `found` holds, and every other chat's.
    fn keep_found(&mut self, id: &str, found: &std::collections::HashSet<FirstSeenKey>) {
        self.at.retain(|key, _| key.0 != id || found.contains(key));
    }

    #[cfg(windows)]
    fn retain_chats(&mut self, live: impl Fn(&str) -> bool) {
        self.at.retain(|key, _| live(&key.0));
    }
}

/// `root`'s descendants in `table` (pid, recorded parent pid) as
/// [`ProcessRow`]s, `started` giving a process's creation time in seconds
/// since the epoch. Windows never re-parents: an entry keeps the pid of a
/// parent that has exited, and that pid can name a newer process since, so
/// a process created before the one now holding its parent's pid is not its
/// child. One whose age can't be read (another account's, such as a sandbox
/// user's) is aged from when chat `id`'s walks first found it (`first_seen`):
/// just started then, the careful side, and older at each later look, so it
/// keeps the chat awake only as a readable one would. It is not walked into.
/// An agent that has exited leaves nothing.
#[cfg(any(windows, test))]
fn descendants(
    table: &[(u32, u32)],
    started: impl Fn(u32) -> Option<u64>,
    root: u32,
    now_s: u64,
    id: &str,
    first_seen: &mut FirstSeen,
) -> Vec<ProcessRow> {
    let mut found = std::collections::HashSet::new();
    let mut rows = Vec::new();
    if let Some(root_start) = started(root) {
        let mut queue = vec![(root, root_start)];
        let mut seen = std::collections::HashSet::from([root]);
        while let Some((parent, parent_start)) = queue.pop() {
            for &(pid, ppid) in table {
                if ppid != parent || !seen.insert(pid) {
                    continue;
                }
                match started(pid) {
                    Some(start) if start < parent_start => {}
                    Some(start) => {
                        rows.push((pid, parent, now_s.saturating_sub(start)));
                        queue.push((pid, start));
                    }
                    None => {
                        let key = (id.to_string(), pid, parent, parent_start);
                        let first = first_seen.see(key.clone(), now_s);
                        found.insert(key);
                        rows.push((pid, parent, now_s.saturating_sub(first)));
                    }
                }
            }
        }
    }
    first_seen.keep_found(id, &found);
    rows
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
    fn a_partial_process_table_cannot_prove_the_chat_is_idle() {
        for table in ["", "10\n11\n", "10 1 02:00\n11\n", "11 10 00:05\n"] {
            assert!(parse_process_table(table, 10).is_none());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn process_snapshot_includes_its_caller() {
        let pid = std::process::id();
        assert!(process_table(pid).await.is_some());
    }

    #[test]
    fn only_a_descendant_started_after_the_first_tool_call_counts() {
        let now = 1_000_000;
        // 10 is the agent; 11 its MCP server (100 s old); 12 a shell a tool
        // started 20 s ago with its child 13; 99 someone else's process.
        let table = parse_process_table(
            "10 1 02:00\n11 10 01:40\n12 10 00:20\n13 12 00:20\n99 1 00:01\n",
            10,
        )
        .unwrap();
        assert!(started_since(&table, 10, now, now - 60_000));
        // Nothing of the agent's is younger than 10 s.
        assert!(!started_since(&table, 10, now, now - 10_000));
        // The MCP server alone.
        assert!(!started_since(&table[..2], 10, now, now - 60_000));
    }

    #[test]
    fn descendants_skip_a_reused_parent_pid_and_count_an_unreadable_one_as_new() {
        let now = 10_000;
        // 10 is the agent (started at 1000); 11 its helper; 12 a command the
        // helper started; 20 names 11 as its parent but is older than 11, so
        // 11 took a pid 20's real parent once held; 30 can't be opened; 99
        // is outside the tree.
        let started = |pid| match pid {
            10 => Some(1_000),
            11 => Some(2_000),
            12 => Some(9_990),
            20 => Some(1_500),
            99 => Some(9_999),
            _ => None,
        };
        let table = [(10, 1), (11, 10), (12, 11), (20, 11), (30, 10), (99, 1)];
        let mut first_seen = FirstSeen::default();
        let mut rows = descendants(&table, started, 10, now, "c", &mut first_seen);
        rows.sort_unstable();
        assert_eq!(rows, vec![(11, 10, 8_000), (12, 11, 10), (30, 10, 0)]);
        // An agent that has exited leaves nothing, and forgets its chat's
        // first sightings.
        assert!(descendants(&table, |_| None, 10, now, "c", &mut first_seen).is_empty());
        assert!(first_seen.at.is_empty());
        // The command (10 s old) is what makes the tree younger than a row
        // opened 60 s ago; the helper alone is not.
        let now_ms = now * 1000;
        assert!(started_since(&rows, 10, now_ms, now_ms - 60_000));
        assert!(!started_since(&rows[..1], 10, now_ms, now_ms - 60_000));
    }

    /// A descendant whose start can't be read (30, a sandbox user's) is
    /// just started when first found and ages from then: it keeps the chat
    /// awake for a command row opened before it was found, not for one opened
    /// after. It is forgotten once a walk no longer finds it, so a pid reused
    /// later starts over; another chat, or another parent, is its own entry.
    #[test]
    fn an_unreadable_descendant_ages_from_when_it_was_first_found() {
        let started = |pid| match pid {
            10 => Some(1_000),
            40 => Some(1_200),
            _ => None,
        };
        let table = [(10, 1), (30, 10)];
        let mut first_seen = FirstSeen::default();
        let rows = descendants(&table, started, 10, 2_000, "c", &mut first_seen);
        assert_eq!(rows, vec![(30, 10, 0)]);
        let rows = descendants(&table, started, 10, 2_600, "c", &mut first_seen);
        assert_eq!(rows, vec![(30, 10, 600)]);
        let now_ms = 2_600 * 1000;
        // A row opened before 30 was found: 30 may be its command.
        assert!(started_since(&rows, 10, now_ms, 1_900 * 1000));
        // A row opened after it: 30 is older, the chat may sleep.
        assert!(!started_since(&rows, 10, now_ms, 2_100 * 1000));
        // Another chat's walk neither shares nor drops chat c's entry.
        let rows = descendants(&table, started, 10, 2_700, "d", &mut first_seen);
        assert_eq!(rows, vec![(30, 10, 0)]);
        assert_eq!(first_seen.at.len(), 2);
        // Gone from chat c's tree: forgotten; the pid back again is new.
        descendants(&table[..1], started, 10, 2_800, "c", &mut first_seen);
        assert_eq!(first_seen.at.len(), 1);
        let rows = descendants(&table, started, 10, 2_900, "c", &mut first_seen);
        assert_eq!(rows, vec![(30, 10, 0)]);
        // The same pid under another parent is another process.
        let moved = [(10, 1), (40, 10), (30, 40)];
        let rows = descendants(&moved, started, 10, 3_000, "c", &mut first_seen);
        assert!(rows.contains(&(30, 40, 0)), "{rows:?}");
        // Past the cap nothing more is remembered: each look is a first.
        let mut full = FirstSeen::default();
        for pid in 0..FIRST_SEEN_MAX as u32 {
            full.see(("x".into(), pid, 1, 1), 5);
        }
        let rows = descendants(&table, started, 10, 2_000, "c", &mut full);
        assert_eq!(rows, vec![(30, 10, 0)]);
        let rows = descendants(&table, started, 10, 2_500, "c", &mut full);
        assert_eq!(rows, vec![(30, 10, 0)]);
        assert_eq!(full.at.len(), FIRST_SEEN_MAX);
    }

    #[test]
    fn antigravity_sleeps_by_itself_except_on_windows() {
        assert!(sleeps_by_itself(AgentKind::Claude));
        assert!(sleeps_by_itself(AgentKind::Codex));
        assert_eq!(sleeps_by_itself(AgentKind::Antigravity), !cfg!(windows));
        assert!(!sleeps_by_itself(AgentKind::Cursor));
    }

    /// The Windows table: a command a child started shows up under this
    /// process, young, with its parent.
    #[cfg(windows)]
    #[tokio::test]
    async fn the_windows_table_finds_a_command_a_child_started() {
        let mut child = chimaera_core::proc::command("cmd")
            .args(["/d", "/c", "ping -n 30 127.0.0.1 >nul"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("start cmd");
        let shell = child.id();
        let me = std::process::id();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let rows = loop {
            let rows = process_table("sleep-test", me).await.expect("a snapshot");
            if rows.iter().any(|&(_, parent, _)| parent == shell) {
                break rows;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "no ping under cmd: {rows:?}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        let ping: Vec<u32> = rows
            .iter()
            .filter(|&&(_, parent, _)| parent == shell)
            .map(|&(pid, _, _)| pid)
            .collect();
        for pid in &ping {
            chimaera_core::proc::kill_pid(*pid);
        }
        let _ = child.kill();
        let _ = child.wait();
        assert!(
            rows.iter()
                .any(|&(pid, parent, age)| pid == shell && parent == me && age <= 5),
            "cmd under this process: {rows:?}"
        );
        assert!(!ping.is_empty());
        let now = crate::session_view::now_ms();
        assert!(started_since(&rows, me, now, now - 10_000));
    }
}
