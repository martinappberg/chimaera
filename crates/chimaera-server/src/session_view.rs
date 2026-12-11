use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::json;

use crate::agent_state::{AgentKind, AgentState};
use crate::AppState;

/// Quiet window after the last PTY output chunk before a hook-less agent TUI
/// reads as idle. Must sit ABOVE the ~1 Hz repaint cadence of a working TUI
/// (codex/gemini animate a spinner + elapsed counter while a turn runs) so a
/// mid-turn agent never flaps to idle between repaints, and low enough that
/// the dot settles soon after the turn ends. Tuned against a live codex TUI.
const OUTPUT_ACTIVITY_QUIET: Duration = Duration::from_secs(2);

/// Quiet window after which a claude TUI that CLAIMS to be working (hook
/// state Running) reads as stalled instead. A working claude TUI repaints
/// its spinner continuously, so minutes of PTY silence under a Running state
/// contradict the claim — the one dishonest signal the dashboard must
/// surface. Wide enough that a long silent tool never trips it by itself.
const STALL_QUIET: Duration = Duration::from_secs(180);

/// Milliseconds since the Unix epoch (0 if the clock reads before it) —
/// the same clock the PTY reader stamps `last_output_at` with.
pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Serialize a `SessionInfo` with the extra `workspace_id`, `kind`,
/// `agent_kind`, `agent_state`, `agent_title`, `files_touched`,
/// `display_name` and `cwd_current` fields.
/// `agent` is the wrapper record for kind "agent" sessions; `None` means a
/// plain shell. `polled` / `polled_cwd` are the shell naming watcher's
/// latest values, if any; `cwd_current` falls back to the spawn cwd (agents,
/// never-polled shells). `mastermind` is the additive wire flag: `true` only
/// when this session is its workspace's bound Mastermind (a chat session
/// normally, but a degraded/toggled Mastermind can live as a PTY), `null`
/// otherwise — the UI hides flagged rows from the roster/rail.
pub(crate) fn session_json(
    info: &chimaera_pty::SessionInfo,
    workspace_id: Option<String>,
    agent: Option<&crate::agents::AgentRecord>,
    polled: Option<&str>,
    polled_cwd: Option<&std::path::Path>,
    exec_stage: Option<chimaera_pty::ExecStage>,
    mastermind: bool,
) -> serde_json::Value {
    let mut map = match serde_json::to_value(info) {
        Ok(serde_json::Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    };
    map.insert(
        "cwd_current".to_string(),
        json!(chimaera_core::paths::wire_path(
            polled_cwd.unwrap_or(&info.cwd)
        )),
    );
    map.insert(
        "exec_stage".to_string(),
        exec_stage.map_or(serde_json::Value::Null, |s| json!(s)),
    );
    map.insert(
        "workspace_id".to_string(),
        workspace_id.map_or(serde_json::Value::Null, serde_json::Value::String),
    );
    map.insert(
        "kind".to_string(),
        json!(if agent.is_some() { "agent" } else { "shell" }),
    );
    // Which agent CLI the session runs ("claude"/"codex"/"gemini") so the
    // UI can glyph rows per agent; null for shells.
    map.insert(
        "agent_kind".to_string(),
        agent.map_or(serde_json::Value::Null, |a| json!(a.kind.as_str())),
    );
    map.insert(
        "agent_state".to_string(),
        agent.map_or(serde_json::Value::Null, |a| json!(a.state.as_str())),
    );
    map.insert(
        "agent_title".to_string(),
        agent
            .and_then(|a| a.title())
            .map_or(serde_json::Value::Null, |t| json!(t)),
    );
    map.insert(
        "files_touched".to_string(),
        agent.map_or(serde_json::Value::Null, |a| json!(a.files_touched)),
    );
    // Hook-less agent TUIs (codex/gemini/agy) never populate `agent_state` —
    // it stays "unknown" for the session's whole life. Derive a busy signal
    // from PTY output recency instead: a working TUI streams tokens and
    // animates its spinner continuously; one that has gone quiet is waiting.
    // Emitted only while the state is Unknown (a claude row past its first
    // hook carries real state), and as a boolean that flips at busy<->idle
    // boundaries so the events-bus snapshot dedupe stays quiet in between.
    let output_active = agent
        .filter(|a| a.state == AgentState::Unknown && info.alive)
        .map(|_| {
            now_ms().saturating_sub(info.last_output_at) <= OUTPUT_ACTIVITY_QUIET.as_millis() as u64
        });
    map.insert(
        "output_active".to_string(),
        output_active.map_or(serde_json::Value::Null, |b| json!(b)),
    );
    // The inverse liveness check for the HOOKS tier: a live claude TUI whose
    // record says Running but whose PTY has been silent past STALL_QUIET is
    // stalled. Boolean only while the claim is checkable (alive, claude,
    // Running); null elsewhere — chat rows never reach this builder. The
    // boundary crossing flips without any hook arriving because the events
    // bus re-runs this builder on its 1s fallback tick (the same mechanism
    // that lets `output_active` go false when output stops).
    let stalled = agent
        .filter(|a| a.kind == AgentKind::Claude && a.state == AgentState::Running && info.alive)
        .map(|_| now_ms().saturating_sub(info.last_output_at) >= STALL_QUIET.as_millis() as u64);
    map.insert(
        "stalled".to_string(),
        stalled.map_or(serde_json::Value::Null, |b| json!(b)),
    );
    // v0.2 status-feed fields, all from the claude TUI hook/statusline ingest
    // (see agents.rs). Null whenever nothing is known: hook-less TUIs never
    // set them, and chat rows carry explicit nulls (the chat client derives
    // richer versions from its journal).
    map.insert(
        "subagents".to_string(),
        agent
            .filter(|a| !a.subagents.is_empty())
            .map_or(serde_json::Value::Null, |a| json!(a.subagents)),
    );
    map.insert(
        "now_line".to_string(),
        agent
            .and_then(|a| a.now_line.as_deref())
            .map_or(serde_json::Value::Null, |l| json!(l)),
    );
    map.insert(
        "usage".to_string(),
        agent
            .and_then(|a| a.usage.as_ref())
            .map_or(serde_json::Value::Null, |u| u.to_json()),
    );
    // Chat-tier only: background task lanes and cross-turn delegated agents
    // are structured-protocol concepts, and a TUI exposes no complete count.
    // Null is the honest answer for a PTY row — "we don't know", not "none".
    map.insert("background_running".to_string(), serde_json::Value::Null);
    map.insert(
        "mastermind".to_string(),
        if mastermind {
            json!(true)
        } else {
            serde_json::Value::Null
        },
    );
    // Naming rule zero: the most specific thing known about what the session
    // is DOING. A user-pinned name stays authoritative (`renamed` flags the
    // pin for the UI); agents and shells resolve their own chains.
    let display_name = if info.renamed {
        info.name.clone()
    } else {
        match agent {
            Some(agent) => agent.display_name(info.title.as_deref()),
            None => crate::naming::shell_display_name(info, polled),
        }
    };
    map.insert("display_name".to_string(), json!(display_name));
    map.insert("origin".to_string(), origin_json(&info.id, agent));
    map.insert("parent".to_string(), parent_json(agent));
    map.insert("rank".to_string(), rank_json(agent));
    serde_json::Value::Object(map)
}

/// An agent row's `origin`: the id its conversation first ran under, which a
/// Recents reopen keeps (`agent_state::Lineage`). Its own id until then; null
/// for a shell. With `parent` it is how every surface nests threads.
pub(crate) fn origin_json(
    id: &str,
    agent: Option<&crate::agents::AgentRecord>,
) -> serde_json::Value {
    agent.map_or(serde_json::Value::Null, |a| json!(a.lineage.origin_of(id)))
}

/// An agent row's `parent`: the `origin` of the conversation it is a thread
/// of, else null. That conversation may be live, ended or gone; the reader
/// resolves it.
pub(crate) fn parent_json(agent: Option<&crate::agents::AgentRecord>) -> serde_json::Value {
    agent
        .and_then(|a| a.lineage.parent.as_deref())
        .map_or(serde_json::Value::Null, |p| json!(p))
}

/// An agent row's `rank`: its place in the rail once the user has moved rows
/// there (lower is higher up), else null. Rows without one follow the placed
/// ones in the order they were started.
pub(crate) fn rank_json(agent: Option<&crate::agents::AgentRecord>) -> serde_json::Value {
    agent
        .and_then(|a| a.lineage.rank)
        .map_or(serde_json::Value::Null, |r| json!(r))
}

/// The full session list as JSON values (shared by GET /sessions and the
/// /ws/events snapshots): PTY rows plus synthetic rows for structured chat
/// sessions, sorted by creation time so the rail interleaves them honestly.
/// Lock order: workspaces (taken and dropped first, for the mastermind
/// bindings), session_shells (taken and dropped, for the shell flavors)
/// -> session_workspaces -> agents -> display_names ->
/// current_cwds -> exec_status.
pub(crate) fn sessions_json(state: &AppState) -> Vec<serde_json::Value> {
    // The git session tracker's facts, taken (and its lock dropped) before
    // any row lock below.
    let git_rows = state.git.sessions.rows();
    let sessions = state.sessions.list();
    let chats = state.chat.list();
    // Mastermind bindings (workspace id -> session id), taken — and dropped —
    // BEFORE the row locks below so the workspace store never nests inside
    // them. Computed per snapshot, so the flag can't disagree with the store.
    let masterminds = crate::lock(&state.workspaces).mastermind_bindings();
    // Each terminal's shell flavor, also taken and dropped before the row
    // locks.
    let flavors: std::collections::HashMap<String, Option<&'static str>> =
        crate::lock(&state.session_shells)
            .iter()
            .map(|(id, program)| (id.clone(), shell_flavor(program)))
            .collect();
    let workspaces = crate::lock(&state.session_workspaces);
    let agents = crate::lock(&state.agents);
    let names = crate::lock(&state.display_names);
    let cwds = crate::lock(&state.current_cwds);
    let execs = crate::lock(&state.exec_status);
    let is_mastermind = |id: &str| {
        workspaces
            .get(id)
            .is_some_and(|ws| masterminds.get(ws).is_some_and(|sid| sid == id))
    };
    let mut rows: Vec<(u64, serde_json::Value)> = sessions
        .iter()
        .map(|info| {
            (
                info.created_at,
                with_shell_flavor(
                    pty_row(
                        info,
                        workspaces.get(&info.id).cloned(),
                        agents.get(&info.id),
                        names.get(&info.id).map(String::as_str),
                        cwds.get(&info.id).map(PathBuf::as_path),
                        execs.get(&info.id).copied(),
                        is_mastermind(&info.id),
                    ),
                    flavors.get(&info.id).copied().flatten(),
                ),
            )
        })
        .collect();
    rows.extend(chats.iter().map(|info| {
        (
            info.created_at_ms / 1000,
            crate::chat::chat_session_json(
                info,
                workspaces.get(&info.id).cloned(),
                agents.get(&info.id),
                is_mastermind(&info.id),
            ),
        )
    }));
    // Mid view-switch a session lives in NEITHER registry for a moment
    // (old process killed, new one not yet spawned). A vanishing row would
    // make every window prune the session's tabs, so synthesize a
    // placeholder carrying the TARGET surface until the respawn registers.
    for (id, target) in crate::lock(&state.chat_switching).iter() {
        if target == "closed" {
            continue;
        }
        if rows.iter().any(|(_, row)| row["id"] == json!(id)) {
            continue;
        }
        let Some(record) = agents.get(id) else {
            continue;
        };
        rows.push((
            u64::MAX,
            switching_row(
                id,
                record,
                workspaces.get(id).cloned(),
                target,
                is_mastermind(id),
            ),
        ));
    }
    rows.sort_by_key(|(created, _)| *created);
    rows.into_iter()
        .map(|(_, row)| {
            let id = row
                .get("id")
                .and_then(|i| i.as_str())
                .unwrap_or_default()
                .to_string();
            let managed = (row.get("kind").and_then(|k| k.as_str()) == Some("agent"))
                .then(|| row.get("cwd").and_then(|c| c.as_str()))
                .flatten()
                .filter(|c| !c.is_empty())
                .and_then(|c| crate::git::managed_worktree_of(state, &id, std::path::Path::new(c)));
            finish_row(row, git_rows.get(&id), managed)
        })
        .collect()
}

/// One PTY-backed row: [`session_json`] plus the surface fields a terminal
/// row carries — `ui` (always `term` here), `chat_capable` (the agent kind
/// has a chat adapter) and `view_switchable` (`AgentRecord::view_switchable`).
pub(crate) fn pty_row(
    info: &chimaera_pty::SessionInfo,
    workspace_id: Option<String>,
    agent: Option<&crate::agents::AgentRecord>,
    polled: Option<&str>,
    polled_cwd: Option<&std::path::Path>,
    exec_stage: Option<chimaera_pty::ExecStage>,
    mastermind: bool,
) -> serde_json::Value {
    let mut row = session_json(
        info,
        workspace_id,
        agent,
        polled,
        polled_cwd,
        exec_stage,
        mastermind,
    );
    if let serde_json::Value::Object(map) = &mut row {
        map.insert("ui".to_string(), json!("term"));
        map.insert(
            "chat_capable".to_string(),
            json!(agent.is_some_and(|a| a.kind.chat_capable())),
        );
        map.insert(
            "view_switchable".to_string(),
            json!(agent.is_some_and(|a| a.view_switchable(false))),
        );
    }
    row
}

/// The wire name of the shell a terminal runs, from the program the daemon
/// started: `powershell`, `cmd`, `bash` (Git Bash included: a Windows-rooted
/// cwd tells the UI to write forward slashes), `zsh`, `fish` or `sh` (a POSIX
/// `sh` of another name). `None` for any other shell (WSL's `bash.exe`,
/// tcsh, nu): the UI then quotes for no shell at all, since guessing wrong
/// lets a crafted file name run commands on Enter.
pub(crate) fn shell_flavor(program: &str) -> Option<&'static str> {
    use chimaera_core::shellint::Flavor;
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let name = name.to_ascii_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    Some(match Flavor::of(program) {
        Flavor::PowerShell => "powershell",
        Flavor::MsysBash | Flavor::Bash => "bash",
        Flavor::Zsh => "zsh",
        Flavor::Fish => "fish",
        Flavor::Plain if cfg!(windows) => match name {
            "cmd" => "cmd",
            _ => return None,
        },
        Flavor::Plain => match name {
            "sh" | "dash" | "ash" | "ksh" | "mksh" | "yash" => "sh",
            _ => return None,
        },
    })
}

/// A terminal row's additive `shell_flavor` ([`shell_flavor`]): null when the
/// daemon started no shell it knows (an agent TUI, a program run in place of
/// the shell, an unknown shell).
pub(crate) fn with_shell_flavor(
    mut row: serde_json::Value,
    flavor: Option<&str>,
) -> serde_json::Value {
    if let serde_json::Value::Object(map) = &mut row {
        map.insert(
            "shell_flavor".to_string(),
            flavor.map_or(serde_json::Value::Null, |f| json!(f)),
        );
    }
    row
}

/// The placeholder row for a session mid view-switch (in neither registry):
/// the same keys as a real row, zeroed, carrying the TARGET surface in `ui`.
pub(crate) fn switching_row(
    id: &str,
    record: &crate::agents::AgentRecord,
    workspace_id: Option<String>,
    target: &str,
    mastermind: bool,
) -> serde_json::Value {
    json!({
        "id": id,
        "name": record.kind.as_str(),
        "cwd": "",
        "cols": 0,
        "rows": 0,
        "created_at": 0,
        "alive": true,
        "exit_status": null,
        "title": null,
        "pid": null,
        "renamed": false,
        "phase": "unknown",
        "cwd_current": "",
        "exec_stage": null,
        "workspace_id": workspace_id,
        "kind": "agent",
        "agent_kind": record.kind.as_str(),
        "agent_state": record.state.as_str(),
        "agent_title": record.title(),
        "files_touched": record.files_touched,
        "output_active": null,
        "stalled": null,
        "subagents": null,
        "now_line": null,
        "usage": null,
        "mastermind": if mastermind { json!(true) } else { json!(null) },
        "display_name": record.display_name(None),
        "origin": origin_json(id, Some(record)),
        "parent": parent_json(Some(record)),
        "rank": rank_json(Some(record)),
        "ui": target,
        "chat_capable": true,
        // A switch in flight already passed the route's check.
        "view_switchable": record.shares_conversations,
    })
}

/// The additive tail every row carries, from facts the git tracker already
/// resolved: `git` ({repo, worktree, branch, detached, head}, or null outside
/// a repository); an agent's hook-reported cwd as its `cwd_current` (a shell's
/// polled cwd is already there); and `managed_worktree`, the Chimaera-managed
/// worktree an agent was started in (so the UI can label it and offer
/// removal once it ends), else null.
pub(crate) fn finish_row(
    mut row: serde_json::Value,
    facts: Option<&crate::git::SessionRow>,
    managed_worktree: Option<PathBuf>,
) -> serde_json::Value {
    if let serde_json::Value::Object(map) = &mut row {
        if let Some(cwd) = facts.and_then(|f| f.hook_cwd.as_ref()) {
            if map.get("kind").and_then(|k| k.as_str()) == Some("agent") {
                map.insert(
                    "cwd_current".to_string(),
                    json!(chimaera_core::paths::wire_path(cwd)),
                );
            }
        }
        map.insert(
            "git".to_string(),
            facts.map_or(serde_json::Value::Null, |f| f.git.clone()),
        );
        map.insert(
            "managed_worktree".to_string(),
            json!(managed_worktree
                .as_deref()
                .map(chimaera_core::paths::wire_path)),
        );
    }
    row
}

/// How long a built events-bus sessions frame stays reusable within one
/// change generation. Time-derived fields (`stalled`, `output_active`) flip
/// without any generation bump, so the cache must expire on its own. Tied to
/// `ws::EVENTS_THROTTLE`: a boundary flip's worst-case latency is one
/// fallback tick + one throttle sleep + this reuse window (~1.5s with the
/// current constants, vs ~1.25s before the cache existed).
const EVENTS_SNAPSHOT_REUSE: Duration = crate::ws::EVENTS_THROTTLE;

/// The `/ws/events` sessions-frame cache. Every connected window's events
/// loop wakes on the same change notify (plus its own 1s tick) and used to
/// rebuild + serialize the full snapshot itself — N windows, N identical
/// builds per change. This caches one serialized frame keyed by the change
/// generation (see `ChangeBus`), so a wake burst costs one build; each
/// client still keeps its own last-sent compare, and per-client state
/// (fs_watch, git epochs, settings sends) stays per-client. No wire change:
/// the frame bytes are exactly what each client built before.
pub(crate) struct SnapshotCache {
    /// Serializes builds — the single-flight. Async, so a client waiting on
    /// an in-progress build YIELDS its reactor worker instead of parking it
    /// (with clients ≥ workers, sync waiting on one change could park every
    /// worker and stall PTY pumps for the build duration).
    build: tokio::sync::Mutex<()>,
    /// The last built frame; sync-guarded, never held across an `.await`.
    cached: Mutex<Option<CachedSnapshot>>,
}

struct CachedSnapshot {
    generation: u64,
    built_at: Instant,
    payload: Arc<String>,
}

impl SnapshotCache {
    pub(crate) fn new() -> Self {
        SnapshotCache {
            build: tokio::sync::Mutex::new(()),
            cached: Mutex::new(None),
        }
    }

    fn lookup(&self, generation: u64, reuse: Duration) -> Option<Arc<String>> {
        let cached = crate::lock(&self.cached);
        cached
            .as_ref()
            .filter(|c| c.generation == generation && c.built_at.elapsed() < reuse)
            .map(|c| c.payload.clone())
    }

    /// Return the cached payload when it was built for `generation` less
    /// than `reuse` ago; otherwise build (at most one build at a time — a
    /// waiter re-checks after the build it queued behind, which is usually
    /// exactly the one it needed) and cache. The build itself stays fully
    /// synchronous; only the waiting is async.
    pub(crate) async fn get_or_build(
        &self,
        generation: u64,
        reuse: Duration,
        build: impl FnOnce() -> String,
    ) -> Arc<String> {
        if let Some(hit) = self.lookup(generation, reuse) {
            return hit;
        }
        let _guard = self.build.lock().await;
        if let Some(hit) = self.lookup(generation, reuse) {
            return hit;
        }
        let payload = Arc::new(build());
        let mut cached = crate::lock(&self.cached);
        // Generation-keyed store: a straggler that read an OLD generation
        // before queueing must not overwrite a newer build (that would make
        // the next current-generation reader rebuild again). Its own payload
        // is still returned — it was built from live state.
        if cached.as_ref().is_none_or(|c| c.generation <= generation) {
            *cached = Some(CachedSnapshot {
                generation,
                built_at: Instant::now(),
                payload: payload.clone(),
            });
        }
        payload
    }
}

/// The serialized `{"type":"sessions",...}` events frame, shared across every
/// connected `/ws/events` client via [`SnapshotCache`]. The generation is
/// read BEFORE the build: a change landing mid-build then stamps a newer
/// generation, so the next reader rebuilds rather than trusting a snapshot
/// that may have missed it (a spare build, never staleness past the reuse
/// window).
pub(crate) async fn shared_sessions_snapshot(state: &AppState) -> Arc<String> {
    let generation = state.changes.generation();
    state
        .sessions_snapshot
        .get_or_build(generation, EVENTS_SNAPSHOT_REUSE, || {
            crate::ws::frames::sessions(
                sessions_json(state),
                crate::links::links_json(state),
                crate::links::browser_links_json(state),
            )
            .to_string()
        })
        .await
}

/// The name the rail shows for any session (PTY or chat), resolved NOW —
/// the Timeline stamps it on entries so history reads the way the rail did.
pub(crate) fn display_name_now(state: &AppState, id: &str) -> Option<String> {
    if let Some(info) = state.sessions.get(id) {
        if info.renamed {
            return Some(info.name);
        }
        let agent = crate::lock(&state.agents).get(id).cloned();
        return Some(match agent {
            Some(agent) => agent.display_name(info.title.as_deref()),
            None => {
                let polled = crate::lock(&state.display_names).get(id).cloned();
                crate::naming::shell_display_name(&info, polled.as_deref())
            }
        });
    }
    crate::lock(&state.agents)
        .get(id)
        .map(|record| record.display_name(None))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_state::{AgentKind, AgentRecord};

    fn info(alive: bool, last_output_at: u64) -> chimaera_pty::SessionInfo {
        chimaera_pty::SessionInfo {
            id: "s1".to_string(),
            name: "codex".to_string(),
            cwd: PathBuf::from("/tmp"),
            cols: 80,
            rows: 24,
            created_at: 0,
            alive,
            exit_status: None,
            title: None,
            pid: None,
            renamed: false,
            phase: chimaera_pty::ShellPhase::Unknown,
            last_output_at,
        }
    }

    /// `output_active` is part of the wire contract: a boolean only for a
    /// LIVE agent row still in state Unknown (the hook-less TUIs), null
    /// everywhere a better signal exists. The UI has no tests of its own —
    /// keep the key name and gating pinned here.
    #[test]
    fn output_active_gates_on_unknown_live_agent_rows() {
        let active = |info: chimaera_pty::SessionInfo, agent: Option<&AgentRecord>| {
            session_json(&info, None, agent, None, None, None, false)["output_active"].clone()
        };

        // Shell rows (no agent record): null.
        assert_eq!(active(info(true, now_ms()), None), json!(null));

        // Unknown-state agent, fresh output: true. Long quiet: false.
        let unknown = AgentRecord::new("k".into(), AgentKind::Codex);
        assert_eq!(active(info(true, now_ms()), Some(&unknown)), json!(true));
        assert_eq!(
            active(info(true, now_ms() - 60_000), Some(&unknown)),
            json!(false)
        );

        // A dead session is never "active", whatever it last wrote.
        assert_eq!(active(info(false, now_ms()), Some(&unknown)), json!(null));

        // A row with real hook/protocol state carries null (the state wins).
        let mut running = AgentRecord::new("k".into(), AgentKind::Claude);
        running.state = AgentState::Running;
        assert_eq!(active(info(true, now_ms()), Some(&running)), json!(null));
    }

    /// `stalled` is part of the wire contract: a boolean only for a LIVE
    /// claude row (the hooks tier) whose state claims Running — true once
    /// the PTY has been silent past the stall window, null everywhere the
    /// claim isn't checkable. Pinned here; the UI has no tests of its own.
    #[test]
    fn stalled_gates_on_running_live_claude_rows() {
        let stalled = |info: chimaera_pty::SessionInfo, agent: Option<&AgentRecord>| {
            session_json(&info, None, agent, None, None, None, false)["stalled"].clone()
        };
        let quiet_ms = now_ms() - STALL_QUIET.as_millis() as u64 - 1_000;

        let mut running = AgentRecord::new("k".into(), AgentKind::Claude);
        running.state = AgentState::Running;
        // Running claude TUI: false while output flows, true once silent
        // past the window.
        assert_eq!(stalled(info(true, now_ms()), Some(&running)), json!(false));
        assert_eq!(stalled(info(true, quiet_ms), Some(&running)), json!(true));
        // Not checkable: shells, dead sessions, non-Running states, and
        // hook-less kinds (whose Running could only be a stale carry-over).
        assert_eq!(stalled(info(true, quiet_ms), None), json!(null));
        assert_eq!(stalled(info(false, quiet_ms), Some(&running)), json!(null));
        let unknown = AgentRecord::new("k".into(), AgentKind::Claude);
        assert_eq!(stalled(info(true, quiet_ms), Some(&unknown)), json!(null));
        let mut codex = AgentRecord::new("k".into(), AgentKind::Codex);
        codex.state = AgentState::Running;
        assert_eq!(stalled(info(true, quiet_ms), Some(&codex)), json!(null));
    }

    /// The v0.2 status-feed fields are part of the wire contract: null when
    /// nothing is known, and exactly these key names/shapes when the claude
    /// TUI ingest populated the record.
    #[test]
    fn status_feed_fields_ride_agent_rows() {
        let row = |agent: Option<&AgentRecord>| {
            session_json(&info(true, now_ms()), None, agent, None, None, None, false)
        };

        // Nothing known: all three are null (shells and fresh agents alike).
        // `background_running` is null on EVERY PTY row, populated or not — it
        // is chat-tier truth, and a TUI's Ctrl-B raises no hook, so null means
        // "unknown" here rather than "none running".
        let fresh = AgentRecord::new("k".into(), AgentKind::Claude);
        for key in ["subagents", "now_line", "usage", "background_running"] {
            assert_eq!(row(None)[key], json!(null), "{key}");
            assert_eq!(row(Some(&fresh))[key], json!(null), "{key}");
        }

        let mut record = AgentRecord::new("k".into(), AgentKind::Claude);
        record.subagent_started("a1", "Explore", 42);
        record.now_line = Some("ran Bash".into());
        record.usage = Some(crate::agent_state::AgentUsage {
            model: Some("Opus".into()),
            context_pct: Some(42),
            cost_cents: Some(12),
        });
        let row = row(Some(&record));
        assert_eq!(
            row["subagents"],
            json!([{"id": "a1", "label": "Explore", "started_at": 42}])
        );
        assert_eq!(row["now_line"], json!("ran Bash"));
        assert_eq!(
            row["usage"],
            json!({"model": "Opus", "context_pct": 42, "cost_usd": 0.12})
        );
    }

    /// `mastermind` is part of the wire contract: `true` only for the
    /// workspace's bound Mastermind (the UI hides flagged rows from the
    /// roster/rail), null on every other row — shells included. Pinned here;
    /// the UI has no tests of its own.
    #[test]
    fn mastermind_flag_rides_session_rows() {
        let record = AgentRecord::new("k".into(), AgentKind::Claude);
        let row = |agent: Option<&AgentRecord>, mastermind: bool| {
            session_json(
                &info(true, now_ms()),
                None,
                agent,
                None,
                None,
                None,
                mastermind,
            )["mastermind"]
                .clone()
        };
        assert_eq!(row(Some(&record), true), json!(true));
        assert_eq!(row(Some(&record), false), json!(null));
        assert_eq!(row(None, false), json!(null));
    }

    /// The shared-snapshot contract: one build per change generation. A
    /// second reader on the same generation must get the SAME allocation
    /// (Arc identity, not just equal bytes) without its build running.
    #[tokio::test]
    async fn snapshot_cache_builds_once_per_generation() {
        let cache = SnapshotCache::new();
        let reuse = Duration::from_secs(60);
        let mut builds = 0;
        let first = cache
            .get_or_build(1, reuse, || {
                builds += 1;
                "snapshot".to_string()
            })
            .await;
        let second = cache
            .get_or_build(1, reuse, || {
                builds += 1;
                unreachable!("a fresh same-generation entry must be reused")
            })
            .await;
        assert_eq!(builds, 1);
        assert!(Arc::ptr_eq(&first, &second));

        // A new generation invalidates regardless of age.
        let third = cache
            .get_or_build(2, reuse, || {
                builds += 1;
                "snapshot".to_string()
            })
            .await;
        assert_eq!(builds, 2);
        assert!(!Arc::ptr_eq(&first, &third));
    }

    /// Time-derived fields (`stalled`, `output_active`) flip with no
    /// generation bump, so a cached frame must expire on its own: past the
    /// reuse window the same generation rebuilds.
    #[tokio::test]
    async fn snapshot_cache_expires_within_a_generation() {
        let cache = SnapshotCache::new();
        let mut builds = 0;
        for _ in 0..2 {
            cache
                .get_or_build(7, Duration::ZERO, || {
                    builds += 1;
                    "snapshot".to_string()
                })
                .await;
        }
        assert_eq!(builds, 2);
    }

    /// A straggler holding an OLD generation must not clobber a newer cached
    /// build (that would force the next current-generation reader to rebuild
    /// yet again); it still gets its own freshly built payload back.
    #[tokio::test]
    async fn snapshot_cache_old_generation_never_overwrites_newer() {
        let cache = SnapshotCache::new();
        let reuse = Duration::from_secs(60);
        let builds = std::sync::atomic::AtomicU64::new(0);
        let build = || {
            builds.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            "snapshot".to_string()
        };
        let newer = cache.get_or_build(2, reuse, build).await;
        let stale = cache.get_or_build(1, reuse, build).await;
        assert!(!Arc::ptr_eq(&newer, &stale));
        // The gen-2 entry survived the straggler's store attempt.
        let again = cache.get_or_build(2, reuse, build).await;
        assert_eq!(builds.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(Arc::ptr_eq(&newer, &again));
    }

    /// The reactor-safety contract behind fix "events-side single-flight":
    /// a client waiting on an in-progress build must YIELD its worker, not
    /// park it. With two workers, a leader whose build occupies one worker
    /// synchronously must not stop (a) a canary task from running on the
    /// other worker while a follower waits, and (b) the follower from then
    /// sharing the leader's build. Under the old std-mutex wait, the
    /// follower parked the second worker and the canary starved until the
    /// build finished.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn snapshot_cache_waiters_yield_instead_of_parking_workers() {
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
        let cache = Arc::new(SnapshotCache::new());
        let builds = Arc::new(AtomicU64::new(0));
        let build_done = Arc::new(AtomicBool::new(false));
        let canary_ran_during_build = Arc::new(AtomicBool::new(false));
        let reuse = Duration::from_secs(60);

        let leader = {
            let (cache, builds, build_done) = (cache.clone(), builds.clone(), build_done.clone());
            tokio::spawn(async move {
                cache
                    .get_or_build(1, reuse, || {
                        builds.fetch_add(1, Ordering::SeqCst);
                        // A deliberately slow, fully synchronous build.
                        std::thread::sleep(Duration::from_millis(150));
                        build_done.store(true, Ordering::SeqCst);
                        "snapshot".to_string()
                    })
                    .await
            })
        };
        // Give the leader a head start into its build.
        tokio::time::sleep(Duration::from_millis(30)).await;
        let follower = {
            let (cache, builds) = (cache.clone(), builds.clone());
            tokio::spawn(async move {
                cache
                    .get_or_build(1, reuse, || {
                        builds.fetch_add(1, Ordering::SeqCst);
                        "snapshot".to_string()
                    })
                    .await
            })
        };
        let canary = {
            let (build_done, canary_ran_during_build) =
                (build_done.clone(), canary_ran_during_build.clone());
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(30)).await;
                if !build_done.load(Ordering::SeqCst) {
                    canary_ran_during_build.store(true, Ordering::SeqCst);
                }
            })
        };

        let (leader, follower, _) = tokio::join!(leader, follower, canary);
        let (leader, follower) = (leader.unwrap(), follower.unwrap());
        assert_eq!(
            builds.load(Ordering::SeqCst),
            1,
            "follower must join, not rebuild"
        );
        assert!(Arc::ptr_eq(&leader, &follower));
        assert!(
            canary_ran_during_build.load(Ordering::SeqCst),
            "the second worker was parked during the build — waiters must yield"
        );
    }

    /// `shell_flavor` decides how the UI quotes a dropped path and clears a
    /// prompt, so a shell it can't name must stay null rather than guessed.
    #[cfg(windows)]
    #[test]
    fn shell_flavor_names_windows_shells() {
        let cases = [
            (r"C:\Windows\System32\cmd.exe", Some("cmd")),
            (r"C:\WINDOWS\system32\CMD.EXE", Some("cmd")),
            (
                r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
                Some("powershell"),
            ),
            (
                r"C:\Program Files\PowerShell\7\pwsh.exe",
                Some("powershell"),
            ),
            (r"C:\Program Files\Git\bin\bash.exe", Some("bash")),
            (r"C:\Windows\System32\bash.exe", None),
            (r"C:\Windows\System32\wsl.exe", None),
        ];
        for (program, want) in cases {
            assert_eq!(shell_flavor(program), want, "{program}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn shell_flavor_names_unix_shells() {
        let cases = [
            ("/bin/zsh", Some("zsh")),
            ("/bin/bash", Some("bash")),
            ("/opt/homebrew/bin/fish", Some("fish")),
            ("/bin/sh", Some("sh")),
            ("/bin/dash", Some("sh")),
            ("/bin/tcsh", None),
            ("/usr/bin/nu", None),
        ];
        for (program, want) in cases {
            assert_eq!(shell_flavor(program), want, "{program}");
        }
    }

    #[test]
    fn shell_flavor_rides_terminal_rows_as_null_when_unknown() {
        let row = |flavor: Option<&'static str>| {
            with_shell_flavor(json!({"id": "s1"}), flavor)["shell_flavor"].clone()
        };
        assert_eq!(row(Some("cmd")), json!("cmd"));
        assert_eq!(row(None), json!(null));
    }

    /// Every session-row shape the rail can receive, written to
    /// `web-ui/src/lib/net/fixtures/wire/session-rows.json` for the web UI's
    /// consumer tests: PTY rows (shells, claude/codex TUIs with every
    /// status-feed field), chat rows (every additive field), the Mastermind
    /// flag, and the mid-switch placeholder — each finished with the git tail.
    #[test]
    fn session_rows_fixture() {
        use crate::agent_state::AgentUsage;
        use crate::ws::frames::samples;
        use chimaera_wire_fixtures::{case, pin};

        let git_facts = |hook_cwd: Option<&str>| crate::git::SessionRow {
            hook_cwd: hook_cwd.map(PathBuf::from),
            git: json!({
                "repo": "/home/u/proj",
                "worktree": "/home/u/proj",
                "branch": "main",
                "detached": false,
                "head": null,
            }),
        };
        let no_repo = crate::git::SessionRow {
            hook_cwd: None,
            git: serde_json::Value::Null,
        };
        let shell = |id: &str, alive: bool, last_output_at: u64| chimaera_pty::SessionInfo {
            last_output_at,
            ..samples::session_info(id, alive)
        };
        let fresh = now_ms();
        let quiet = now_ms() - STALL_QUIET.as_millis() as u64 - 1_000;

        let mut claude_running = AgentRecord::new("k".into(), AgentKind::Claude);
        claude_running.state = AgentState::Running;
        claude_running.custom_title = Some("Fix the build".into());
        claude_running.files_touched = vec!["/home/u/proj/src/lib.rs".into()];
        claude_running.subagent_started("a1", "Explore", 1_700_000_000_000);
        claude_running.now_line = Some("ran Bash".into());
        claude_running.usage = Some(AgentUsage {
            model: Some("Opus".into()),
            context_pct: Some(42),
            cost_cents: Some(12),
        });
        let mut claude_waiting = AgentRecord::new("k".into(), AgentKind::Claude);
        claude_waiting.state = AgentState::NeedsPermission;
        let codex_fresh = AgentRecord::new("k".into(), AgentKind::Codex);
        let mut grok_finished = AgentRecord::new("k".into(), AgentKind::Grok);
        grok_finished.state = AgentState::Finished;
        // A thread of s-claude1, itself reopened from Recents: `origin` is
        // the id it first ran under, `parent` its parent's origin.
        let mut thread_reopened = AgentRecord::new("k".into(), AgentKind::Claude);
        thread_reopened.state = AgentState::Finished;
        thread_reopened.lineage = crate::agent_state::Lineage {
            origin: Some("s-thread0".into()),
            parent: Some("s-claude1".into()),
            rank: Some(2),
            proposed: false,
        };

        let pty = |info: &chimaera_pty::SessionInfo,
                   agent: Option<&AgentRecord>,
                   polled: Option<&str>,
                   exec: Option<chimaera_pty::ExecStage>,
                   mastermind: bool| {
            with_shell_flavor(
                pty_row(
                    info,
                    Some("w1".into()),
                    agent,
                    polled,
                    Some(std::path::Path::new("/home/u/proj/src")),
                    exec,
                    mastermind,
                ),
                None,
            )
        };
        let chat =
            |info: &chimaera_agent::ChatInfo, agent: Option<&AgentRecord>, mastermind: bool| {
                crate::chat::chat_session_json(info, Some("w1".into()), agent, mastermind)
            };

        pin(
            "session-rows",
            "crates/chimaera-server/src/session_view.rs",
            "Session rows as GET /api/v1/sessions and the /ws/events `sessions` frame carry them: PTY rows (session_view::pty_row), chat rows (chat::chat_session_json), the mid-switch placeholder, each finished with the git tail (finish_row).",
            vec![
                case(
                    "shell_at_prompt",
                    "a live zsh at its prompt in a repository, polled name + cwd, no agent",
                    finish_row(
                        with_shell_flavor(
                            pty(&shell("s-shell1", true, fresh), None, Some("zsh"), None, false),
                            Some("zsh"),
                        ),
                        Some(&git_facts(None)),
                        None,
                    ),
                ),
                case(
                    "shell_exec_queued",
                    "a bash with an agent exec waiting for its prompt, outside any repository",
                    finish_row(
                        with_shell_flavor(
                            pty(
                                &shell("s-shell2", true, fresh),
                                None,
                                None,
                                Some(chimaera_pty::ExecStage::Queued),
                                false,
                            ),
                            Some("bash"),
                        ),
                        Some(&no_repo),
                        None,
                    ),
                ),
                case(
                    "shell_exited",
                    "a shell that exited 1 (pid gone), renamed by the user",
                    finish_row(
                        pty(
                            &chimaera_pty::SessionInfo {
                                renamed: true,
                                name: "builds".into(),
                                ..shell("s-shell3", false, quiet)
                            },
                            None,
                            None,
                            None,
                            false,
                        ),
                        None,
                        None,
                    ),
                ),
                case(
                    "claude_tui_running",
                    "a live claude TUI mid-turn: every status-feed field, a hook cwd, a managed worktree",
                    finish_row(
                        pty(&shell("s-claude1", true, fresh), Some(&claude_running), None, None, false),
                        Some(&git_facts(Some("/home/u/.chimaera/worktrees/proj/fix-build"))),
                        Some(PathBuf::from("/home/u/.chimaera/worktrees/proj/fix-build")),
                    ),
                ),
                case(
                    "claude_tui_stalled",
                    "a claude TUI whose Running claim went silent past the stall window",
                    finish_row(
                        pty(&shell("s-claude2", true, quiet), Some(&claude_running), None, None, false),
                        Some(&git_facts(None)),
                        None,
                    ),
                ),
                case(
                    "claude_tui_needs_permission",
                    "a claude TUI blocked on a permission (hooks tier)",
                    finish_row(
                        pty(&shell("s-claude3", true, fresh), Some(&claude_waiting), None, None, false),
                        Some(&git_facts(None)),
                        None,
                    ),
                ),
                case(
                    "codex_tui_active",
                    "a hook-less codex TUI streaming output (output_active true, state unknown)",
                    finish_row(
                        pty(&shell("s-codex1", true, fresh), Some(&codex_fresh), None, None, false),
                        Some(&git_facts(None)),
                        None,
                    ),
                ),
                case(
                    "codex_tui_quiet",
                    "the same codex TUI gone quiet (output_active false)",
                    finish_row(
                        pty(&shell("s-codex2", true, quiet), Some(&codex_fresh), None, None, false),
                        None,
                        None,
                    ),
                ),
                case(
                    "grok_tui_finished",
                    "an ACP-adapter agent (grok) whose turn finished",
                    finish_row(
                        pty(&shell("s-grok1", true, quiet), Some(&grok_finished), None, None, false),
                        None,
                        None,
                    ),
                ),
                case(
                    "chat_claude_rich",
                    "a running claude chat: status line, pending permission, a wakeup, a goal, Remote Control, background work",
                    finish_row(
                        chat(&samples::chat_info("s-chat1", true), Some(&claude_waiting), false),
                        Some(&git_facts(Some("/home/u/proj"))),
                        None,
                    ),
                ),
                case(
                    "chat_claude_plain",
                    "an idle claude chat with nothing optional set",
                    finish_row(
                        chat(&samples::chat_info("s-chat2", false), Some(&codex_fresh), false),
                        None,
                        None,
                    ),
                ),
                case(
                    "chat_asleep",
                    "a chat whose agent process was stopped while idle: alive, with asleep true (absent on every other row)",
                    finish_row(
                        chat(
                            &chimaera_agent::ChatInfo {
                                asleep: true,
                                ..samples::chat_info("s-chat5", false)
                            },
                            Some(&codex_fresh),
                            false,
                        ),
                        None,
                        None,
                    ),
                ),
                case(
                    "chat_mastermind",
                    "kai's chat (mastermind true; the UI keeps it off the rail)",
                    finish_row(
                        chat(&samples::chat_info("s-mm", false), Some(&claude_running), true),
                        Some(&git_facts(None)),
                        None,
                    ),
                ),
                case(
                    "chat_thread",
                    "a chat that is a thread of s-claude1 and was reopened from Recents (origin is its first session id)",
                    finish_row(
                        chat(&samples::chat_info("s-chat4", false), Some(&thread_reopened), false),
                        Some(&git_facts(None)),
                        None,
                    ),
                ),
                case(
                    "chat_no_record",
                    "a chat row whose agent record is gone (every agent field null)",
                    finish_row(chat(&samples::chat_info("s-chat3", false), None, false), None, None),
                ),
                case(
                    "switching_placeholder",
                    "a session mid view-switch toward chat: zeroed row carrying the target surface",
                    finish_row(
                        switching_row("s-sw1", &claude_running, Some("w1".into()), "chat", false),
                        None,
                        None,
                    ),
                ),
            ],
        );
    }
}
