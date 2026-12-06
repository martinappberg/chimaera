use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::json;

use crate::workspaces::Workspace;
use crate::AppState;

/// A store save that failed: 503 with the plain reason when the saved list
/// can't be read right now (the store already logged that, once), else 500.
fn save_failed(err: anyhow::Error, what: &str) -> Response {
    if err.is::<crate::workspaces::Held>() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": err.to_string()})),
        )
            .into_response();
    }
    tracing::error!(%err, "failed to persist {what}");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({"error": err.to_string()})),
    )
        .into_response()
}

#[derive(Deserialize)]
pub(crate) struct PatchWorkspace {
    /// The launcher's "new agents in a worktree" choice.
    #[serde(default)]
    new_in_worktree: Option<bool>,
}

/// PATCH /api/v1/workspaces/{id} — change a workspace's remembered choices
/// (today: `new_in_worktree`). Answers the updated workspace.
pub(crate) async fn patch_workspace(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<PatchWorkspace>,
) -> Response {
    let not_found = || {
        (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "unknown workspace"})),
        )
            .into_response()
    };
    let Some(on) = body.new_in_worktree else {
        return match crate::lock(&state.workspaces).get(&id) {
            Some(ws) => Json(ws).into_response(),
            None => not_found(),
        };
    };
    // workspaces.json is small; the store writes it atomically, as `touch`
    // does on every open.
    let result = crate::lock(&state.workspaces).set_new_in_worktree(&id, on);
    match result {
        Ok(Some(ws)) => {
            state.changes.notify_waiters();
            Json(ws).into_response()
        }
        Ok(None) => not_found(),
        Err(err) => save_failed(err, "the workspace's worktree choice"),
    }
}

/// GET /api/v1/workspaces — every workspace but the app's hidden ones.
pub(crate) async fn list_workspaces(State(state): State<Arc<AppState>>) -> Json<Vec<Workspace>> {
    // A managed worktree opened as its own window and removed since leaves
    // no dead row behind.
    crate::git::forget_missing_managed_workspaces(&state).await;
    Json(crate::lock(&state.workspaces).listed())
}

#[derive(Deserialize)]
pub(crate) struct CreateWorkspace {
    root: String,
    /// The native app's own internal workspace (`Workspace::hidden`).
    #[serde(default)]
    hidden: bool,
}

/// POST /api/v1/workspaces — register a directory, idempotent per canonical root.
pub(crate) async fn create_workspace(
    State(state): State<Arc<AppState>>,
    Json(body): Json<CreateWorkspace>,
) -> Response {
    // `canonicalize` and `is_dir` are blocking fs syscalls on a user-supplied
    // path — a slow or dead NFS mount would otherwise stall the async reactor.
    // Validate off the reactor; the error strings are unchanged.
    let input = body.root.clone();
    let validated = tokio::task::spawn_blocking(move || {
        let root = chimaera_core::paths::canonicalize(&PathBuf::from(&input))
            .map_err(|err| format!("{input}: {err}"))?;
        if !root.is_dir() {
            return Err(format!("{} is not a directory", root.display()));
        }
        Ok::<PathBuf, String>(root)
    })
    .await;
    let root = match validated {
        Ok(Ok(root)) => root,
        Ok(Err(msg)) => {
            return (StatusCode::BAD_REQUEST, Json(json!({"error": msg}))).into_response();
        }
        Err(join_err) => {
            tracing::error!(%join_err, "workspace validation task failed");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"error": "internal error"})),
            )
                .into_response();
        }
    };
    let added = {
        let mut store = crate::lock(&state.workspaces);
        if body.hidden {
            store.add_hidden(root)
        } else {
            store.add(root)
        }
    };
    match added {
        Ok(workspace) => Json(workspace).into_response(),
        Err(err) => save_failed(err, "workspace"),
    }
}

/// POST /api/v1/workspaces/{id}/open — stamp a workspace as freshly opened
/// (home-screen recency), returning it.
pub(crate) async fn open_workspace(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    match crate::lock(&state.workspaces).touch(&id) {
        Some(workspace) => Json(workspace).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "unknown workspace"})),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
pub(crate) struct PutMastermind {
    agent: String,
    /// "ask" | "auto" — taken as a string (not the enum) so a bad value gets
    /// a clean 400 error body instead of a serde rejection.
    mode: String,
    #[serde(default)]
    model: Option<String>,
    /// The client's current color scheme, like `POST /sessions`; dark when
    /// omitted.
    #[serde(default)]
    theme: Option<String>,
}

/// PUT /api/v1/workspaces/{id}/mastermind — appoint the workspace's
/// Mastermind: creates the privileged chat session AND binds it in one step
/// (bind-before-spawn, so the generated gating — claude's settings file,
/// codex's argv — carries the mode before the process exists), retiring any
/// previous Mastermind first. Mode changes are a re-PUT — neither agent
/// re-reads its gating after spawn, so there is no in-place mode mutation.
/// Returns the new session row (`mastermind: true`).
pub(crate) async fn put_mastermind(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<PutMastermind>,
) -> Response {
    let err = |code: StatusCode, msg: String| (code, Json(json!({"error": msg}))).into_response();
    // The Mastermind is agent communication's coordinator: with it off,
    // there is nothing for one to see or reach.
    if !crate::comms::enabled(&state) {
        return err(
            StatusCode::CONFLICT,
            "agent communication is off (Settings → Agents) — the Mastermind is part of it"
                .to_string(),
        );
    }
    // Retired unless switched on: a session spawned now would hold the
    // Mastermind's role while nothing agent-facing knows of it, hidden and
    // never parked. Refused before anything is touched; DELETE stays open.
    if !crate::workspaces::mastermind_enabled(&state) {
        return err(
            StatusCode::CONFLICT,
            "the Mastermind is switched off (mastermind.enabled) — turn it on in Settings first"
                .to_string(),
        );
    }
    let Some(_guard) = MastermindSwitchGuard::acquire(&state, &id) else {
        return err(
            StatusCode::CONFLICT,
            "a Mastermind change is already in flight for this workspace — try again".to_string(),
        );
    };
    let Some(workspace) = crate::lock(&state.workspaces).get(&id) else {
        return err(StatusCode::NOT_FOUND, format!("unknown workspace {id}"));
    };
    let mode = match body.mode.as_str() {
        "ask" => crate::workspaces::MastermindMode::Ask,
        "auto" => crate::workspaces::MastermindMode::Auto,
        other => {
            return err(
                StatusCode::BAD_REQUEST,
                format!("invalid mode {other:?} (expected ask or auto)"),
            );
        }
    };
    let kind = match crate::agents::AgentKind::parse(&body.agent) {
        Some(kind) => kind,
        None => {
            return err(
                StatusCode::BAD_REQUEST,
                format!("unknown agent {:?}", body.agent),
            );
        }
    };
    // Claude and codex both enforce the mode through their own harness:
    // claude via the generated settings' `permissions.allow`, codex via the
    // driver answering its per-tool MCP elicitations from the recorded mode
    // (`SpawnSpec.mcp_auto_approve` — codex's approval-mode config is
    // parsed but ignored on the app-server surface; the original v1 refusal
    // predated that finding, PROTOCOL.md Pass 19). Other agents have no
    // chat driver and are refused with an honest message.
    if !matches!(
        kind,
        crate::agents::AgentKind::Claude | crate::agents::AgentKind::Codex
    ) {
        return err(
            StatusCode::BAD_REQUEST,
            format!(
                "the Mastermind needs a structured chat driver; {} has none",
                body.agent
            ),
        );
    }
    if let Some(model) = &body.model {
        if !crate::launcher::safe_model_arg(model) {
            return err(StatusCode::BAD_REQUEST, format!("invalid model {model:?}"));
        }
    }
    let theme = match body.theme.as_deref() {
        None => "dark".to_string(),
        Some(t @ ("light" | "dark")) => t.to_string(),
        Some(other) => {
            return err(
                StatusCode::BAD_REQUEST,
                format!("invalid theme {other:?} (expected light or dark)"),
            );
        }
    };

    // Resolve the binary precondition up front so a missing agent is a clean
    // 409 before any state moves. (The positive result is cached, so
    // spawn_fresh_chat's own detect below is nearly free.)
    let detection = crate::launcher::detect(&state, kind, false).await;
    if let Err(msg) = detection.path {
        return err(StatusCode::CONFLICT, msg);
    }

    // Spawn-then-retire (kill-then-respawn is destructive): the OLD Mastermind
    // — its session, binding, and conversation — stays fully intact until the
    // successor is confirmed live. A re-PUT that fails AFTER detection (an
    // unwritable settings dir, a lost spawn slot, a spawn error) must roll
    // back to the old Mastermind, not destroy it and leave the workspace
    // unbound.
    let old = workspace.mastermind.clone();

    // Bind BEFORE spawning: the settings-ordering trap — the permission
    // pre-allows must exist in the generated settings (and the roster flag
    // must resolve true) before the process spawns. The binding change must
    // also be DURABLE: a privilege grant the disk never recorded would be
    // forgotten (or the wrong one resurrected) on the next restart, so a
    // persist failure refuses rather than reporting success.
    let session_id = crate::agents::fresh_session_id();
    match crate::lock(&state.workspaces).set_mastermind(
        &id,
        Some(crate::workspaces::MastermindCfg {
            session_id: session_id.clone(),
            mode,
            agent: kind.as_str().to_string(),
        }),
    ) {
        Ok(Some(_)) => {}
        Ok(None) => return err(StatusCode::NOT_FOUND, format!("unknown workspace {id}")),
        Err(e) => {
            // The in-memory binding moved but didn't reach disk. Nothing was
            // spawned and the old session is untouched (its on-disk binding is
            // unchanged) — restore memory to it and refuse.
            let _ = crate::lock(&state.workspaces).set_mastermind(&id, old);
            tracing::error!(%e, "failed to persist mastermind binding");
            return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
        }
    }
    match crate::chat::spawn_fresh_chat(
        &state,
        workspace,
        crate::chat::FreshChat {
            id: Some(session_id),
            kind,
            model: body.model,
            name: None,
            title_hint: None,
            theme,
            prelude: None,
            mastermind: Some(mode),
            fork: None,
            started_by: crate::history::StartedBy::You,
            lineage: crate::agent_state::Lineage::default(),
        },
    )
    .await
    {
        Ok(row) => {
            // The successor is live and bound — NOW retire the old one. Its
            // identity is pre-removed so its exit can't push it into Recents
            // (the Mastermind is never a roster session).
            if let Some(old) = &old {
                retire_mastermind_session(&state, &old.session_id).await;
            }
            // Only now, with the successor bound for good, may a dormant
            // record of the previous binding go: a failed spawn rolls the
            // binding back to it, and its record must still be there.
            crate::ledger::forget_unbound_dormant(&state, Some(&id));
            Json(row).into_response()
        }
        Err(failure) => {
            // The successor never started (spawn_fresh_chat already dropped
            // the new id from the registries) and the OLD Mastermind was never
            // touched — roll the binding back to it so the survivor stays
            // bound.
            let _ = crate::lock(&state.workspaces).set_mastermind(&id, old);
            state.changes.notify_waiters();
            match failure {
                crate::chat::ChatSpawnFailure::AgentUnavailable(msg) => {
                    err(StatusCode::CONFLICT, msg)
                }
                crate::chat::ChatSpawnFailure::Internal(e) => {
                    tracing::error!(%e, "failed to spawn mastermind session");
                    err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
                }
            }
        }
    }
}

/// DELETE /api/v1/workspaces/{id}/mastermind — unbind the workspace's
/// Mastermind and retire its session. 404 when none is configured.
pub(crate) async fn delete_mastermind(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    let Some(_guard) = MastermindSwitchGuard::acquire(&state, &id) else {
        return (
            StatusCode::CONFLICT,
            Json(json!({"error": "a Mastermind change is already in flight for this workspace — try again"})),
        )
            .into_response();
    };
    let Some(workspace) = crate::lock(&state.workspaces).get(&id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": format!("unknown workspace {id}")})),
        )
            .into_response();
    };
    let Some(cfg) = workspace.mastermind else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "no mastermind configured for this workspace"})),
        )
            .into_response();
    };
    if let Err(e) = crate::lock(&state.workspaces).set_mastermind(&id, None) {
        // The unbind didn't persist — restore memory so it agrees with disk
        // (the session is still alive and bound) and refuse, rather than
        // retiring a session whose binding the next restart would resurrect.
        let _ = crate::lock(&state.workspaces).set_mastermind(&id, Some(cfg));
        tracing::error!(%e, "failed to persist mastermind unbind");
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": e.to_string()})),
        )
            .into_response();
    }
    crate::ledger::forget_unbound_dormant(&state, Some(&id));
    retire_mastermind_session(&state, &cfg.session_id).await;
    StatusCode::NO_CONTENT.into_response()
}

/// One Mastermind change per workspace at a time (the `chat_switching`
/// idiom): the PUT/DELETE flows are multi-step with rollback, and two racing
/// callers would leak the loser's spawned session — worse, the loser's
/// rollback could clobber the winner's fresh binding. RAII so every early
/// return releases.
struct MastermindSwitchGuard {
    state: Arc<AppState>,
    workspace_id: String,
}

impl MastermindSwitchGuard {
    fn acquire(state: &Arc<AppState>, workspace_id: &str) -> Option<Self> {
        if !crate::lock(&state.mastermind_switching).insert(workspace_id.to_string()) {
            return None;
        }
        Some(Self {
            state: state.clone(),
            workspace_id: workspace_id.to_string(),
        })
    }
}

impl Drop for MastermindSwitchGuard {
    fn drop(&mut self) {
        crate::lock(&self.state.mastermind_switching).remove(&self.workspace_id);
    }
}

/// Tear down a Mastermind session deterministically: identity first (so the
/// driver's async exit path finds no record and cannot retire it into
/// Recents — the Mastermind is never a roster conversation), then the
/// process in whichever registry holds it.
async fn retire_mastermind_session(state: &Arc<AppState>, session_id: &str) {
    // Its history record closes while the identity it reads still exists.
    crate::history::close_by_id(state, session_id, crate::history::Outcome::Exited);
    crate::lock(&state.agents).remove(session_id);
    crate::lock(&state.session_workspaces).remove(session_id);
    crate::lock(&state.chat_recipes).remove(session_id);
    if let Some(info) = state.chat.get(session_id) {
        if info.alive {
            state.chat.kill(session_id);
        } else {
            state.chat.remove(session_id);
        }
    }
    // A degraded/toggled Mastermind can live as a PTY under the same id.
    let _ = state.sessions.kill(session_id);
    // Session-lifetime state goes with the identity (the same cleanup
    // recents::retire would have done).
    crate::upload::prune_session_uploads(state, session_id);
    crate::environment::remove_prelude_file(&state.runtime_dir(), session_id);
    // Its files go once the killed process is reaped (bounded), so a dying
    // agent's statusline wrapper can't write a stamp file back after them.
    let (reaped, id) = (state.clone(), session_id.to_string());
    tokio::spawn(async move {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        while (reaped.chat.get(&id).is_some() || reaped.sessions.get(&id).is_some())
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        crate::agents::remove_session_files_later(reaped.runtime_dir_later(), &id);
    });
    state.changes.notify_waiters();
}

/// DELETE /api/v1/workspaces/{id} — unregister a workspace (files untouched).
/// Takes the Mastermind guard: removing the record deletes the binding, so a
/// bound Mastermind must be retired WITH it — otherwise the privileged,
/// role-prompted session keeps running and billing while its flag flips to
/// null and no surface tracks it — and an unguarded delete could interleave
/// a PUT's bind→spawn window, minting a Mastermind orphaned from birth.
pub(crate) async fn delete_workspace(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    let Some(_guard) = MastermindSwitchGuard::acquire(&state, &id) else {
        return (
            StatusCode::CONFLICT,
            Json(
                json!({"error": "a Mastermind change is in flight for this workspace — try again"}),
            ),
        )
            .into_response();
    };
    let mastermind = crate::lock(&state.workspaces)
        .get(&id)
        .and_then(|w| w.mastermind);
    // Bind before matching: a lock guard in the scrutinee would live across
    // the retire await below and un-Send the handler.
    let removed = crate::lock(&state.workspaces).remove(&id);
    match removed {
        Ok(true) => {
            crate::ledger::forget_unbound_dormant(&state, Some(&id));
            if let Some(cfg) = mastermind {
                retire_mastermind_session(&state, &cfg.session_id).await;
            }
            // Its environment prelude goes with it. Explicit-delete only —
            // no boot sweep (see `environment::EnvPreludes`).
            crate::environment::remove_workspace(&state, &id).await;
            // And the git service's per-workspace state — notably the status
            // share's slot, which pins a parsed status until evicted — plus
            // the quick-open index, tens of MB nothing could query again.
            state.git.forget_workspace(&id);
            crate::lock(&state.quickopen).forget_workspace(&id);
            // Its Timeline too (memory now, the directory behind any queued
            // appends).
            state.timeline.remove_workspace(&id);
            state.comms.forget_workspace(&id);
            state.history.remove_workspace(&id);
            if crate::lock(&state.recents_archive).forget_workspace(&id) {
                crate::recents_archive::persist(&state).await;
            }
            crate::lock(&state.plugin_detect).forget_workspace(&id);
            state.plugin_runtime.forget_workspace(&id);
            crate::lock(&state.plugin_state).forget_workspace(&id);
            crate::plugins::platform::forget_workspace(&state, &id);
            crate::lock(&state.knowledge).forget_workspace(&id);
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(false) => (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "unknown workspace"})),
        )
            .into_response(),
        Err(err) => save_failed(err, "workspace removal"),
    }
}
