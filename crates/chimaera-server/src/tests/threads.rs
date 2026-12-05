//! Threads end to end: an agent session started from another one carries its
//! parent on the wire, keeps it when it ends (Recents) and tells its agent.

use super::support::*;
use crate::*;

/// A scripted claude chat in `ws`, started with `extra` merged into the
/// create body; the answer's status and row.
async fn start_chat(
    state: &Arc<AppState>,
    ws: &str,
    extra: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let mut body = serde_json::json!({"workspace_id": ws, "kind": "agent", "ui": "chat"});
    for (key, value) in extra.as_object().unwrap() {
        body[key] = value.clone();
    }
    request(state, Method::POST, "/api/v1/sessions", Some(body)).await
}

fn key_of(state: &Arc<AppState>, sid: &str) -> String {
    lock(&state.agents).get(sid).unwrap().key.clone()
}

async fn instructions(state: &Arc<AppState>, sid: &str) -> String {
    let (status, out) = mcp_post(
        state,
        sid,
        &key_of(state, sid),
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-06-18"}}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    out["result"]["instructions"].as_str().unwrap().to_string()
}

/// "New thread": the row names its parent by origin, a thread's own thread
/// lands beside it (one level), and the agents are told who is whose.
#[tokio::test]
async fn a_thread_starts_under_its_parent_and_is_told_so() {
    let state = test_state();
    let ws = make_workspace(&state, "threads-start").await;
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(write_fake_claude("threads-start-bin")),
        Some("9.9.9-fake"),
    );

    let (status, parent) = start_chat(&state, &ws, serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK, "{parent}");
    let p = parent["id"].as_str().unwrap().to_string();
    assert_eq!(parent["origin"], p.as_str(), "its own id until reopened");
    assert!(parent["parent"].is_null(), "{parent}");

    let (status, thread) = start_chat(&state, &ws, serde_json::json!({"parent": p})).await;
    assert_eq!(status, StatusCode::OK, "{thread}");
    let t = thread["id"].as_str().unwrap().to_string();
    assert_eq!(thread["parent"], p.as_str(), "{thread}");
    assert_eq!(thread["origin"], t.as_str());
    assert_eq!(
        thread["cwd"], parent["cwd"],
        "it works where its parent does"
    );

    // One level: a thread's thread is its sibling.
    let (status, sibling) = start_chat(&state, &ws, serde_json::json!({"parent": t})).await;
    assert_eq!(status, StatusCode::OK, "{sibling}");
    assert_eq!(sibling["parent"], p.as_str(), "{sibling}");
    let s = sibling["id"].as_str().unwrap().to_string();

    // The roster carries the same facts.
    let listed = session_entry(&state, &t).await;
    assert_eq!(listed["parent"], p.as_str(), "{listed}");

    // A parent that is not running here is refused, not ignored.
    let (status, body) = start_chat(&state, &ws, serde_json::json!({"parent": "s-nowhere"})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let other = make_workspace(&state, "threads-start-other").await;
    let (status, body) = start_chat(&state, &other, serde_json::json!({"parent": p})).await;
    assert_eq!(status, StatusCode::CONFLICT, "another workspace's: {body}");
    let (status, body) = request(
        &state,
        Method::POST,
        "/api/v1/sessions",
        Some(serde_json::json!({"workspace_id": ws, "kind": "shell", "parent": p})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // What the agents are told.
    let told = instructions(&state, &t).await;
    assert!(
        told.contains(&format!("You are a thread of {p} (")),
        "{told}"
    );
    assert!(
        !instructions(&state, &p)
            .await
            .contains("You are a thread of"),
        "the parent is nobody's thread"
    );
    let (is_err, mine) = mcp_tool_call(
        &state,
        &p,
        &key_of(&state, &p),
        "workspace_agents",
        serde_json::json!({}),
    )
    .await;
    assert!(!is_err, "{mine}");
    let line = mine
        .lines()
        .find(|l| l.starts_with(&format!("- {t} ")))
        .unwrap_or_else(|| panic!("{mine}"));
    assert!(line.contains(" · your thread · "), "{line}");
    let (_, theirs) = mcp_tool_call(
        &state,
        &t,
        &key_of(&state, &t),
        "workspace_agents",
        serde_json::json!({}),
    )
    .await;
    assert!(
        theirs.starts_with(&format!("You are {t} ("))
            && theirs.contains(&format!(", a thread of {p})")),
        "{theirs}"
    );
    let line = theirs
        .lines()
        .find(|l| l.starts_with(&format!("- {s} ")))
        .unwrap_or_else(|| panic!("{theirs}"));
    assert!(line.contains(&format!(" · a thread of {p} · ")), "{line}");

    for sid in [p, t, s] {
        state.chat.kill(&sid);
    }
}

/// A thread that ends stays with its parent in Recents: under it while the
/// parent runs, kept with the parent's row once that ends too, back under
/// the parent's origin when it is reopened, and a conversation of its own
/// once the parent is archived away.
#[tokio::test]
async fn an_ended_thread_stays_with_its_parent() {
    use chimaera_agent::model::SessionUi;
    let state = test_state();
    let ws = make_workspace(&state, "threads-recents").await;
    // Codex: no transcript file to find, so the handles pass straight through.
    plant_agent_record(
        &state,
        "s-par",
        &ws,
        agents::AgentKind::Codex,
        Some("dock the ligands"),
        None,
    );
    plant_agent_record(
        &state,
        "s-thr",
        &ws,
        agents::AgentKind::Codex,
        Some("why did job 7 fail"),
        None,
    );
    lock(&state.agents).get_mut("s-thr").unwrap().lineage =
        agent_state::Lineage::under("s-par", &agent_state::Lineage::default(), false);

    recents::retire_with_resume(
        &state,
        "s-thr",
        None,
        None,
        SessionUi::Chat,
        Some("thr-t".into()),
    );
    let rows = recents_of(&state, &ws).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["origin"], "s-thr");
    assert_eq!(
        rows[0]["parent"], "s-par",
        "its parent is running: {rows:?}"
    );

    // The parent ends: both rows, the thread still the parent's.
    recents::retire_with_resume(
        &state,
        "s-par",
        None,
        None,
        SessionUi::Chat,
        Some("thr-p".into()),
    );
    let rows = recents_of(&state, &ws).await;
    assert_eq!(rows.len(), 2, "{rows:?}");
    let row = |title: &str| {
        rows.iter()
            .find(|r| r["title"] == title)
            .unwrap_or_else(|| panic!("{rows:?}"))
            .clone()
    };
    assert_eq!(row("dock the ligands")["origin"], "s-par");
    assert!(row("dock the ligands")["parent"].is_null());
    assert_eq!(row("why did job 7 fail")["parent"], "s-par");

    // Reopening either by its handle puts it back where it was.
    let parent_again = lock(&state.recents).lineage_of(&ws, "thr-p").unwrap();
    assert_eq!(parent_again.origin.as_deref(), Some("s-par"));
    assert_eq!(parent_again.parent, None);
    let thread_again = lock(&state.recents).lineage_of(&ws, "thr-t").unwrap();
    assert_eq!(thread_again.origin.as_deref(), Some("s-thr"));
    assert_eq!(thread_again.parent.as_deref(), Some("s-par"));
    assert!(lock(&state.recents)
        .lineage_of(&ws, "thr-unknown")
        .is_none());

    // The parent reopened under a new session id: the thread is under it
    // again, by origin.
    plant_agent_record(
        &state,
        "s-par2",
        &ws,
        agents::AgentKind::Codex,
        Some("dock the ligands"),
        None,
    );
    {
        let mut agents = lock(&state.agents);
        let record = agents.get_mut("s-par2").unwrap();
        record.lineage = parent_again;
        record.resumed_from = Some("thr-p".into());
    }
    let rows = recents_of(&state, &ws).await;
    assert_eq!(rows.len(), 1, "the parent is live again: {rows:?}");
    assert_eq!(rows[0]["parent"], "s-par");
    let roster = session_view::sessions_json(&state);
    assert!(
        roster.is_empty(),
        "planted records have no process: {roster:?}"
    );
    recents::retire_with_resume(
        &state,
        "s-par2",
        None,
        None,
        SessionUi::Chat,
        Some("thr-p".into()),
    );
    let rows = recents_of(&state, &ws).await;
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(
        rows.iter()
            .any(|r| r["origin"] == "s-par" && r["resume"] == "thr-p"),
        "the reopened parent kept its origin: {rows:?}"
    );

    // Archived away, the parent no longer holds the thread.
    let parent_key = rows.iter().find(|r| r["origin"] == "s-par").unwrap()["key"].clone();
    let (status, body) = request(
        &state,
        Method::POST,
        "/api/v1/recents/archive",
        Some(serde_json::json!({"workspace_id": ws, "entries": [{
            "key": parent_key, "kind": "codex", "title": "dock the ligands",
            "resume": "thr-p", "ui": "chat",
        }]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rows = recents_of(&state, &ws).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["origin"], "s-thr");
    assert!(rows[0]["parent"].is_null(), "it stands alone now: {rows:?}");
}

/// Reopening a closed thread by its saved handle puts it back under its
/// parent: the create route reads the conversation's Recents row. A `parent`
/// named by the request wins over the remembered one, and keeps the origin.
#[tokio::test]
async fn a_reopened_thread_goes_back_under_its_parent() {
    use chimaera_agent::model::SessionUi;
    let state = test_state();
    let ws = make_workspace(&state, "threads-reopen").await;
    // An Antigravity terminal resumes by id from its own store: no
    // transcript file has to exist for the handle to be taken.
    preset_agent(
        &state,
        agents::AgentKind::Antigravity,
        Ok(sleeping_agent("threads-reopen-agy")),
        Some("1.5.18"),
    );
    let live = |parent: &str| {
        plant_agent_record(
            &state,
            parent,
            &ws,
            agents::AgentKind::Antigravity,
            Some(parent),
            None,
        );
    };
    live("s-par");
    live("s-other");
    plant_agent_record(
        &state,
        "s-thr",
        &ws,
        agents::AgentKind::Antigravity,
        Some("check the ligand"),
        None,
    );
    lock(&state.agents).get_mut("s-thr").unwrap().lineage =
        agent_state::Lineage::under("s-par", &agent_state::Lineage::default(), false);
    recents::retire_with_resume(
        &state,
        "s-thr",
        None,
        None,
        SessionUi::Term,
        Some("conv-9".into()),
    );

    let reopen = |extra: serde_json::Value| {
        let mut body = serde_json::json!({
            "workspace_id": ws, "kind": "agent", "agent": "agy", "resume": "conv-9",
        });
        for (key, value) in extra.as_object().unwrap() {
            body[key] = value.clone();
        }
        let state = state.clone();
        async move { request(&state, Method::POST, "/api/v1/sessions", Some(body)).await }
    };
    let (status, row) = reopen(serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK, "{row}");
    assert_ne!(row["id"], "s-thr", "a reopen mints a new session id");
    assert_eq!(row["origin"], "s-thr", "{row}");
    assert_eq!(row["parent"], "s-par", "{row}");
    state.sessions.kill(row["id"].as_str().unwrap()).ok();

    // Moved under another agent by the request: same conversation, new parent.
    let (status, row) = reopen(serde_json::json!({"parent": "s-other"})).await;
    assert_eq!(status, StatusCode::OK, "{row}");
    assert_eq!(row["origin"], "s-thr", "{row}");
    assert_eq!(row["parent"], "s-other", "{row}");
    state.sessions.kill(row["id"].as_str().unwrap()).ok();
}

/// One level, as the rail draws it: started from a thread, a new thread is
/// its sibling while their parent runs, and goes under the thread itself
/// once the parent has ended (the thread is then a row of its own).
#[tokio::test]
async fn a_thread_started_from_a_thread_lands_where_the_rail_shows_it() {
    let state = test_state();
    let ws = make_workspace(&state, "threads-orphan").await;
    let other = make_workspace(&state, "threads-orphan-other").await;
    let plant = |sid: &str, ws: &str, parent: Option<&str>| {
        plant_agent_record(&state, sid, ws, agents::AgentKind::Codex, Some(sid), None);
        lock(&state.agents).get_mut(sid).unwrap().lineage.parent = parent.map(str::to_string);
    };
    plant("s-par", &ws, None);
    plant("s-thr", &ws, Some("s-par"));
    plant("s-orphan", &ws, Some("s-gone"));
    plant("s-away", &other, None);

    let parent_of = |sid: &str| agents::thread_lineage(&state, &ws, sid).map(|l| l.parent);
    assert_eq!(parent_of("s-par"), Some(Some("s-par".into())));
    assert_eq!(parent_of("s-thr"), Some(Some("s-par".into())), "a sibling");
    assert_eq!(
        parent_of("s-orphan"),
        Some(Some("s-orphan".into())),
        "its parent is not running: under the row that was clicked"
    );
    assert_eq!(parent_of("s-away"), None, "another workspace's session");
    assert_eq!(parent_of("s-nobody"), None);

    // The parent ends: its thread is the row now, so the next one goes under it.
    lock(&state.agents).remove("s-par");
    assert_eq!(parent_of("s-thr"), Some(Some("s-thr".into())));
}
