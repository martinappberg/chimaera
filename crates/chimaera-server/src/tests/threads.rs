//! Threads end to end: an agent session started from another one carries its
//! parent on the wire, keeps it when it ends (Recents) and tells its agent.

use super::support::*;
use crate::*;

// The tests whose chats run on `write_fake_claude` (an sh stand-in), and the
// helpers only they use, are Unix-only.

/// A scripted claude chat in `ws`, started with `extra` merged into the
/// create body; the answer's status and row.
#[cfg(unix)]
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

#[cfg(unix)]
fn key_of(state: &Arc<AppState>, sid: &str) -> String {
    lock(&state.agents).get(sid).unwrap().key.clone()
}

#[cfg(unix)]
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
#[cfg(unix)]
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

    // Its parent became a thread itself while it was ended: one level, so
    // it comes back beside its parent, under that one's parent.
    lock(&state.agents).get_mut("s-par").unwrap().lineage.parent = Some("s-other".into());
    let (status, row) = reopen(serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK, "{row}");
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

/// Dragging a row in the rail: PATCH `move` gives it a parent (or none) and a
/// place, every agent of the workspace is numbered again, and the ledger's
/// record carries both across a restart.
#[cfg(unix)]
#[tokio::test]
async fn a_moved_row_keeps_its_parent_and_place() {
    let state = test_state();
    let ws = make_workspace(&state, "threads-move").await;
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(write_fake_claude("threads-move-bin")),
        Some("9.9.9-fake"),
    );
    let mut ids = Vec::new();
    for _ in 0..3 {
        let (status, row) = start_chat(&state, &ws, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::OK, "{row}");
        ids.push(row["id"].as_str().unwrap().to_string());
    }
    let (a, b, c) = (ids[0].clone(), ids[1].clone(), ids[2].clone());
    let place = |id: &str, body: serde_json::Value| {
        let state = state.clone();
        let path = format!("/api/v1/sessions/{id}");
        async move {
            request(
                &state,
                Method::PATCH,
                &path,
                Some(serde_json::json!({"move": body})),
            )
            .await
        }
    };
    let rows = || {
        let state = state.clone();
        let ws = ws.clone();
        async move {
            let (_, list) = request(&state, Method::GET, "/api/v1/sessions", None).await;
            let mut rows: Vec<(i64, String, Option<String>)> = list
                .as_array()
                .unwrap()
                .iter()
                .filter(|r| r["workspace_id"] == ws.as_str())
                .map(|r| {
                    (
                        r["rank"]
                            .as_i64()
                            .expect("every row is numbered after a move"),
                        r["id"].as_str().unwrap().to_string(),
                        r["parent"].as_str().map(str::to_string),
                    )
                })
                .collect();
            rows.sort();
            rows
        }
    };

    // c above a: the order is c, a, b.
    let (status, out) = place(&c, serde_json::json!({"before": a})).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{out}");
    let order: Vec<String> = rows().await.into_iter().map(|r| r.1).collect();
    assert_eq!(order, vec![c.clone(), a.clone(), b.clone()]);

    // b under a; then c dropped on that thread goes under a too (one level).
    let (status, out) = place(&b, serde_json::json!({"parent": a})).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{out}");
    let (status, out) = place(&c, serde_json::json!({"parent": b, "before": b})).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{out}");
    let now = rows().await;
    assert_eq!(
        now,
        vec![
            (0, a.clone(), None),
            (1, c.clone(), Some(a.clone())),
            (2, b.clone(), Some(a.clone())),
        ]
    );

    // Refused: under itself, under its own thread, an unknown row.
    let (status, _) = place(&a, serde_json::json!({"parent": a})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = place(&a, serde_json::json!({"parent": b})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = place("s-nope", serde_json::json!({"parent": a})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(rows().await, now, "a refused move changes nothing");

    // Pulled out again, to the end.
    let (status, out) = place(&c, serde_json::json!({"parent": null})).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{out}");
    assert_eq!(rows().await[2], (2, c.clone(), None));

    // An agent with a running thread stays a row of its own: a still has b.
    let before = rows().await;
    let (status, out) = place(&a, serde_json::json!({"parent": c})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{out}");
    assert!(out.to_string().contains("threads of its own"), "{out}");
    assert_eq!(rows().await, before);

    // The ledger's record keeps the parent and the place.
    let record = lock(&state.agents).get(&b).unwrap().lineage.clone();
    let back = agent_state::Lineage::from_json(Some(&record.to_json()));
    assert_eq!(back, record);
    assert_eq!(back.parent.as_deref(), Some(a.as_str()));
    assert_eq!(back.rank, Some(1));

    // A reorder names no parent: the row keeps the one it has, also where
    // it is drawn as a row of its own (threads off, or its parent ended).
    let (status, out) = place(&b, serde_json::json!({"before": a})).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{out}");
    let record = lock(&state.agents).get(&b).unwrap().lineage.clone();
    assert_eq!(record.parent.as_deref(), Some(a.as_str()));
    assert_eq!(record.rank, Some(0));
}

/// The journal lines of chat `sid` holding `needle`, once there are `want`.
#[cfg(unix)]
async fn journal_lines(
    state: &Arc<AppState>,
    sid: &str,
    needle: &str,
    want: usize,
) -> Vec<serde_json::Value> {
    let journal = state.chat.journal_dir().join(format!("{sid}.jsonl"));
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let content = std::fs::read_to_string(&journal).unwrap_or_default();
        let lines: Vec<serde_json::Value> = content
            .lines()
            .filter(|l| l.contains(needle))
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        if lines.len() >= want {
            return lines;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{} lines with {needle:?} in {sid}, wanted {want}: {content}",
            lines.len()
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

#[cfg(unix)]
async fn tool(
    state: &Arc<AppState>,
    sid: &str,
    name: &str,
    arguments: serde_json::Value,
) -> serde_json::Value {
    let (status, out) = mcp_post(
        state,
        sid,
        &key_of(state, sid),
        serde_json::json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call",
            "params": {"name": name, "arguments": arguments}}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    out["result"].clone()
}

#[cfg(unix)]
async fn tool_names(state: &Arc<AppState>, sid: &str) -> Vec<String> {
    let (_, out) = mcp_post(
        state,
        sid,
        &key_of(state, sid),
        serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
    )
    .await;
    out["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect()
}

/// An agent and its threads are one piece of work: under the default "Ask
/// me" a message between them wakes an idle chat with no question and no
/// cap, and its header says where the sender sits. An agent outside the
/// group is still asked about.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_and_its_threads_wake_each_other_without_asking() {
    let state = test_state();
    let ws = make_workspace(&state, "threads-suggest").await;
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(write_fake_claude("threads-suggest-bin")),
        Some("9.9.9-fake"),
    );
    let (_, parent) = start_chat(&state, &ws, serde_json::json!({})).await;
    let p = parent["id"].as_str().unwrap().to_string();
    let (_, one) = start_chat(&state, &ws, serde_json::json!({"parent": p})).await;
    let t1 = one["id"].as_str().unwrap().to_string();
    let (_, two) = start_chat(&state, &ws, serde_json::json!({"parent": p})).await;
    let t2 = two["id"].as_str().unwrap().to_string();
    let (_, other) = start_chat(&state, &ws, serde_json::json!({})).await;
    let o = other["id"].as_str().unwrap().to_string();
    let requests = |state: Arc<AppState>, ws: String| async move {
        let (_, body) = request(
            &state,
            Method::GET,
            &format!("/api/v1/workspaces/{ws}/comms"),
            None,
        )
        .await;
        body["wake_requests"].as_array().unwrap().len()
    };

    // Thread to parent, parent to thread, thread to thread: each wakes.
    for (from, to, text, place) in [
        (&t1, &p, "job 7 ran out of memory", "from your thread"),
        (
            &p,
            &t1,
            "rerun it with 16G",
            "from the agent you are a thread of",
        ),
        (
            &t1,
            &t2,
            "use my partition notes",
            "from another thread of the agent",
        ),
    ] {
        let out = tool(
            &state,
            from,
            "message_agent",
            serde_json::json!({"to": to, "text": text}),
        )
        .await;
        assert_ne!(out["isError"], true, "{out}");
        let got = journal_lines(&state, to, text, 1).await;
        let line = got[0].to_string();
        assert!(line.contains(place), "{place}: {line}");
        assert!(line.contains("reach each other without asking"), "{line}");
    }
    // More than a conversation's four rounds, well inside the same minute.
    for n in 0..5 {
        let text = format!("round {n} of the same thread");
        let out = tool(
            &state,
            &t1,
            "message_agent",
            serde_json::json!({"to": p, "text": text}),
        )
        .await;
        assert_ne!(out["isError"], true, "{out}");
    }
    assert_eq!(requests(state.clone(), ws.clone()).await, 0);

    // Outside the group the wake setting still decides.
    let out = tool(
        &state,
        &t2,
        "message_agent",
        serde_json::json!({"to": o, "text": "a word from another task"}),
    )
    .await;
    assert!(out.to_string().contains("the user was asked"), "{out}");
    assert_eq!(requests(state.clone(), ws.clone()).await, 1);
}

/// The agent list is the group's shared state: for the reader's own group a
/// row also says where that agent's plan stands and what its last turn
/// concluded. An agent outside the group gets the short row.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_agent_list_says_where_a_group_stands() {
    let state = test_state();
    let ws = make_workspace(&state, "threads-state").await;
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(write_fake_claude("threads-state-bin")),
        Some("9.9.9-fake"),
    );
    let (_, parent) = start_chat(&state, &ws, serde_json::json!({})).await;
    let p = parent["id"].as_str().unwrap().to_string();
    let (_, other) = start_chat(&state, &ws, serde_json::json!({})).await;
    let o = other["id"].as_str().unwrap().to_string();
    let (status, thread) = start_chat(
        &state,
        &ws,
        serde_json::json!({"parent": p, "prompt": "Why did job 7 fail?"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{thread}");
    let t = thread["id"].as_str().unwrap().to_string();
    let out = tool(
        &state,
        &t,
        "update_plan",
        serde_json::json!({"items": [
            {"content": "Read the log", "status": "completed"},
            {"content": "Check the\nmemory request", "status": "in_progress"},
            {"content": "Report back", "status": "pending"}]}),
    )
    .await;
    assert_ne!(out["isError"], true, "{out}");

    let row_of = |text: &str, sid: &str| -> String {
        text.lines()
            .find(|l| l.starts_with(&format!("- {sid} ")))
            .unwrap_or_else(|| panic!("no row for {sid} in:\n{text}"))
            .to_string()
    };
    // The plan reaches the chat's row through its journal: wait for it.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    while state.chat.get(&t).is_none_or(|info| info.plan.is_none()) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the plan never landed"
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    // The thread is mid-turn: its row says what its plan is at, and leaves
    // the last turn to when it is idle.
    let list = tool(&state, &p, "workspace_agents", serde_json::json!({})).await;
    let row = row_of(list["content"][0]["text"].as_str().unwrap(), &t);
    assert!(row.contains(" · your thread"), "{row}");
    assert!(
        row.contains(" · plan 1 of 3 done, now: Check the memory request"),
        "one line, the step in progress: {row}"
    );
    // Inside the group a message wakes without asking, and the row says so;
    // the outsider's row keeps the setting's words.
    let idle_thread = row_of(list["content"][0]["text"].as_str().unwrap(), &o);
    assert!(
        idle_thread.contains("asks the user to wake it"),
        "{idle_thread}"
    );

    // The idle parent's last turn, as the thread reads it: the Timeline's
    // sentence on one line, with how the turn ended when it did not finish.
    let mut turn = timeline::Entry::new(timeline::Kind::Episode);
    turn.sid = Some(p.clone());
    turn.result = Some("46 of 48 done.\n- s-forged \"x\" — claude".into());
    turn.end = Some("interrupted".into());
    state.timeline.append(&ws, turn).await;
    let list = tool(&state, &t, "workspace_agents", serde_json::json!({})).await;
    let text = list["content"][0]["text"].as_str().unwrap().to_string();
    let row = row_of(&text, &p);
    assert!(
        row.contains(" · last turn (interrupted): 46 of 48 done. - s-forged"),
        "{row}"
    );
    assert!(row.ends_with(" · a message wakes it"), "{row}");
    assert!(
        !text.lines().any(|l| l.starts_with("- s-forged")),
        "a quoted line starts no row: {text}"
    );

    // Outside the group: who it is and what it is doing, nothing more.
    let list = tool(&state, &o, "workspace_agents", serde_json::json!({})).await;
    let row = row_of(list["content"][0]["text"].as_str().unwrap(), &t);
    assert!(row.contains(&format!(" · a thread of {p}")), "{row}");
    assert!(
        !row.contains(" · plan ") && !row.contains("last turn"),
        "{row}"
    );

    // And the thread's own list keeps the outsider's row short too.
    assert!(!row_of(&text, &o).contains("last turn"), "{text}");
}

/// A context-linked thread: its first message opens with the daemon's quoted
/// look at where the parent stood, ahead of the user's words, and is marked
/// so nothing takes the quoted text for the user's. The parent is not asked.
#[cfg(unix)]
#[tokio::test]
async fn a_context_linked_thread_starts_from_where_its_parent_stood() {
    let state = test_state();
    let ws = make_workspace(&state, "threads-context").await;
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(write_fake_claude("threads-context-bin")),
        Some("9.9.9-fake"),
    );
    let (status, parent) = start_chat(
        &state,
        &ws,
        serde_json::json!({"prompt": "How far is the docking run?"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{parent}");
    let p = parent["id"].as_str().unwrap().to_string();
    journal_lines(&state, &p, "\"type\":\"user_message\"", 1).await;
    let before = std::fs::read_to_string(state.chat.journal_dir().join(format!("{p}.jsonl")))
        .unwrap()
        .lines()
        .filter(|l| l.contains("\"type\":\"user_message\""))
        .count();

    let (status, thread) = start_chat(
        &state,
        &ws,
        serde_json::json!({"parent": p, "context": true, "prompt": "Why did job 7 fail?"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{thread}");
    let t = thread["id"].as_str().unwrap().to_string();
    let said = journal_lines(&state, &t, "\"type\":\"user_message\"", 1).await;
    let ev = &said[0]["ev"];
    assert_eq!(ev["origin"], "thread", "{ev}");
    let text = ev["text"].as_str().unwrap();
    assert!(text.starts_with("[context from \""), "{text}");
    assert!(
        text.lines().next().unwrap().contains(&format!("({p})")),
        "{text}"
    );
    assert!(text.contains("How far is the docking run?"), "{text}");
    assert_eq!(thread_context::body(text), "Why did job 7 fail?");
    // Every line between the header and the end is quoted.
    let quoted: Vec<&str> = text
        .lines()
        .skip(1)
        .take_while(|l| !l.starts_with("[end of context"))
        .collect();
    assert!(
        !quoted.is_empty() && quoted.iter().all(|l| l.starts_with("> ")),
        "{text}"
    );

    // With no first message the block ends by saying so.
    let (status, quiet) = start_chat(
        &state,
        &ws,
        serde_json::json!({"parent": p, "context": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{quiet}");
    let q = quiet["id"].as_str().unwrap().to_string();
    let said = journal_lines(&state, &q, "\"type\":\"user_message\"", 1).await;
    let text = said[0]["ev"]["text"].as_str().unwrap();
    assert!(text.ends_with("then wait for the user.]"), "{text}");
    assert_eq!(thread_context::body(text), "");

    // Nothing was sent to the parent for either.
    let after = std::fs::read_to_string(state.chat.journal_dir().join(format!("{p}.jsonl")))
        .unwrap()
        .lines()
        .filter(|l| l.contains("\"type\":\"user_message\""))
        .count();
    assert_eq!(after, before);

    // A parent with nothing said yet: the thread starts as a plain one.
    let (_, fresh) = start_chat(&state, &ws, serde_json::json!({})).await;
    let f = fresh["id"].as_str().unwrap().to_string();
    let (status, plain) = start_chat(
        &state,
        &ws,
        serde_json::json!({"parent": f, "context": true, "prompt": "Start here."}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{plain}");
    let said = journal_lines(
        &state,
        plain["id"].as_str().unwrap(),
        "\"type\":\"user_message\"",
        1,
    )
    .await;
    assert_eq!(said[0]["ev"]["text"], "Start here.");
    assert!(said[0]["ev"].get("origin").is_none(), "{}", said[0]);

    // Refused: no parent, a terminal thread.
    for bad in [
        serde_json::json!({"workspace_id": ws, "kind": "agent", "ui": "chat", "context": true}),
        serde_json::json!({"workspace_id": ws, "kind": "agent", "ui": "term", "parent": p,
            "context": true}),
    ] {
        let (status, out) = request(&state, Method::POST, "/api/v1/sessions", Some(bad)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{out}");
    }
}

/// A thread the parent's agent proposed, started from its card.
#[cfg(unix)]
async fn start_proposed(state: &Arc<AppState>, ws: &str, parent: &str, title: &str) -> String {
    let out = tool(
        state,
        parent,
        "suggest_thread",
        serde_json::json!({"title": title, "prompt": "Why did job 7\nfail?"}),
    )
    .await;
    assert_ne!(out["isError"], true, "{out}");
    let cards = journal_lines(state, parent, &format!("\"title\":\"{title}\""), 1).await;
    let id = cards[0]["ev"]["id"].as_str().unwrap().to_string();
    let (status, thread) = start_chat(
        state,
        ws,
        serde_json::json!({"parent": parent, "prompt": "Why did job 7\nfail?", "suggestion": id}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{thread}");
    thread["id"].as_str().unwrap().to_string()
}

/// Switch `agents.threads.reportsWake` off: a report waits on its parent.
#[cfg(unix)]
async fn hold_reports(state: &Arc<AppState>) {
    let (status, body) = request(
        state,
        Method::PUT,
        "/api/v1/settings",
        Some(serde_json::json!({"agents.threads.reportsWake": false})),
    )
    .await;
    assert!(status.is_success(), "{status} {body}");
}

#[cfg(unix)]
async fn wake_requests(state: &Arc<AppState>, ws: &str) -> Vec<serde_json::Value> {
    let (_, body) = request(
        state,
        Method::GET,
        &format!("/api/v1/workspaces/{ws}/comms"),
        None,
    )
    .await;
    body["wake_requests"].as_array().unwrap().clone()
}

/// A finished turn of a thread the agent proposed is reported to its parent
/// as a message from the thread: what was asked, the answer, and that it is
/// a report. It starts no turn and asks nothing: it waits on the idle parent
/// as a quiet request, and Wake reads it. Under "Always" it starts the
/// parent. Not reported: a thread the user started, a turn that did not
/// finish, an interim end (work still running, a wake scheduled), and a turn
/// in which the thread told its parent itself.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_proposed_thread_reports_its_finished_turn_to_its_parent() {
    let state = test_state();
    let ws = make_workspace(&state, "threads-report").await;
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(write_fake_claude("threads-report-bin")),
        Some("9.9.9-fake"),
    );
    hold_reports(&state).await;
    let (_, parent) = start_chat(&state, &ws, serde_json::json!({})).await;
    let p = parent["id"].as_str().unwrap().to_string();
    let t = start_proposed(&state, &ws, &p, "Job 7").await;
    let (_, own) = start_chat(&state, &ws, serde_json::json!({"parent": p})).await;
    let u = own["id"].as_str().unwrap().to_string();
    assert!(lock(&state.agents).get(&t).unwrap().lineage.proposed);
    assert!(!lock(&state.agents).get(&u).unwrap().lineage.proposed);
    // Only the proposed thread is told its turns are reported.
    let told = "chimaera reports your answer to it for you";
    assert!(instructions(&state, &t).await.contains(told));
    assert!(!instructions(&state, &u).await.contains(told));
    assert!(!instructions(&state, &p).await.contains(told));

    // A thread the user started is theirs to hand up.
    let now = timeline::now_ms();
    assert!(!comms::send_turn_report(&state, &u, None, "Done.", now).await);

    let draft = |text: &str, end: &'static str| episodes::Draft {
        prompt: Some("Why did job 7\nfail?".into()),
        text: text.into(),
        files: Vec::new(),
        outputs: Vec::new(),
        tools: 0,
        start_ts: timeline::now_ms(),
        end_ts: timeline::now_ms(),
        end,
        duration_ms: None,
    };
    // An interrupted turn is no conclusion; the finished one is reported
    // where turns are recorded.
    episodes::record(
        &state,
        &t,
        draft("half an answer", "interrupted"),
        "protocol",
    );
    episodes::record(
        &state,
        &t,
        draft("It ran out of memory at step 3.", "finished"),
        "protocol",
    );
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    let waiting = loop {
        let list = wake_requests(&state, &ws).await;
        if !list.is_empty() {
            break list;
        }
        assert!(tokio::time::Instant::now() < deadline, "no report arrived");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    // It waits on the idle parent: one quiet request showing the answer,
    // no notification, and no turn started.
    assert_eq!(waiting.len(), 1, "{waiting:?}");
    assert_eq!(waiting[0]["reason"], "report");
    assert_eq!(waiting[0]["to_sid"], p.as_str());
    assert_eq!(waiting[0]["from_sid"], t.as_str());
    assert_eq!(waiting[0]["text"], "It ran out of memory at step 3.");
    assert!(state
        .notices
        .since(0)
        .iter()
        .all(|n| n.kind != notices::NoticeKind::Wake));
    let journal = state.chat.journal_dir().join(format!("{p}.jsonl"));
    let before = std::fs::read_to_string(&journal).unwrap();
    assert!(!before.contains("ran out of memory"), "{before}");
    let note = state
        .timeline
        .in_memory(&ws)
        .await
        .iter()
        .find_map(|e| e.note.clone().filter(|n| n.report))
        .expect("the report is a message on the Timeline");
    assert_eq!(note.delivery.as_deref(), Some("inbox"));
    assert!(!note.text.contains("half an answer"), "{}", note.text);

    // The thread told its parent itself during the turn: not said twice.
    // Its own message wakes the parent (the group rule), and the waiting
    // report is read with it.
    let start = timeline::now_ms();
    let out = tool(
        &state,
        &t,
        "message_agent",
        serde_json::json!({"to": p, "text": "rerun it with 16G"}),
    )
    .await;
    assert_ne!(out["isError"], true, "{out}");
    assert!(!comms::send_turn_report(&state, &t, None, "Told the parent.", start).await);
    let got = journal_lines(&state, &p, "ran out of memory at step 3", 1).await;
    let line = got[0].to_string();
    assert!(line.contains("from your thread"), "{line}");
    assert!(
        line.contains("An automatic report, not a request"),
        "{line}"
    );
    assert!(line.contains("Asked: Why did job 7 fail?"), "{line}");
    assert!(wake_requests(&state, &ws).await.is_empty());

    // No answer, and a session that is no thread: nothing to report.
    let later = timeline::now_ms() + 1;
    assert!(!comms::send_turn_report(&state, &t, None, "  ", later).await);
    assert!(!comms::send_turn_report(&state, &p, None, "Done.", later).await);

    // An interim end is not the conclusion: work of the turn still runs, or
    // the agent set itself a wake.
    let info = state.chat.get(&t).unwrap();
    assert!(comms::turn_is_final(&info));
    let mut busy = info.clone();
    busy.background_running = 1;
    assert!(!comms::turn_is_final(&busy));
    let mut waking = info.clone();
    waking.next_wake = Some(chimaera_agent::NextWake {
        at_ms: Some(later),
        from_ms: None,
        label: "check the job".into(),
        count: 1,
    });
    assert!(!comms::turn_is_final(&waking));

    // A long answer is cut inside a message's size, with where the rest is.
    let long = comms::turn_report(&t, Some("  "), &"é".repeat(4000));
    assert!(long.len() < timeline::TEXT_MAX, "{}", long.len());
    assert!(long.ends_with(&format!("[cut here: read_agent {t} shows the whole reply]")));
    assert!(!long.contains("Asked:"), "{long}");
}

/// The waiting report's Wake reads it in one turn; under "Always" a report
/// starts the idle parent itself; an ask from another agent takes the
/// waiting report's place and is announced.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_waiting_report_is_read_on_wake_and_at_once_under_always() {
    let state = test_state();
    let ws = make_workspace(&state, "threads-report-wake").await;
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(write_fake_claude("threads-report-wake-bin")),
        Some("9.9.9-fake"),
    );
    hold_reports(&state).await;
    let (_, parent) = start_chat(&state, &ws, serde_json::json!({})).await;
    let p = parent["id"].as_str().unwrap().to_string();
    let t = start_proposed(&state, &ws, &p, "Job 7").await;
    let (_, other) = start_chat(&state, &ws, serde_json::json!({})).await;
    let o = other["id"].as_str().unwrap().to_string();
    let now = timeline::now_ms();
    assert!(comms::send_turn_report(&state, &t, None, "Step 3 needs 16G.", now).await);
    let waiting = wake_requests(&state, &ws).await;
    assert_eq!(waiting[0]["reason"], "report");
    let wid = waiting[0]["id"].as_str().unwrap().to_string();

    // "Send to parent" on the reply that already waits as a report hands
    // the report over: the parent reads the answer once.
    {
        let (_, parent) = start_chat(&state, &ws, serde_json::json!({})).await;
        let p3 = parent["id"].as_str().unwrap().to_string();
        let t3 = start_proposed(&state, &ws, &p3, "Job 9").await;
        let answer = "Job 9 hit the wall time.\n\nRaise it to 4 h.";
        assert!(comms::send_turn_report(&state, &t3, None, answer, now).await);
        let (status, out) = request(
            &state,
            Method::POST,
            &format!("/api/v1/sessions/{t3}/to-parent"),
            Some(serde_json::json!({"text": answer})),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{out}");
        let got = journal_lines(&state, &p3, "Job 9 hit the wall time.", 1).await;
        let line = got[0].to_string();
        assert!(line.contains("the user sent it to you"), "{line}");
        assert_eq!(
            line.matches("Job 9 hit the wall time.").count(),
            1,
            "{line}"
        );
        assert!(wake_requests(&state, &ws)
            .await
            .iter()
            .all(|r| r["to_sid"] != p3.as_str()));
        let sent = state
            .timeline
            .in_memory(&ws)
            .await
            .iter()
            .filter(|e| {
                e.note
                    .as_ref()
                    .is_some_and(|n| n.to.as_deref() == Some(p3.as_str()))
            })
            .count();
        assert_eq!(sent, 1, "no second message was posted");
    }

    // Another agent's message asks about the same idle parent: the ask
    // takes the report's place, under the same id, and is announced.
    let out = tool(
        &state,
        &o,
        "message_agent",
        serde_json::json!({"to": p, "text": "can you free the GPU?"}),
    )
    .await;
    assert!(out.to_string().contains("the user was asked"), "{out}");
    let waiting = wake_requests(&state, &ws).await;
    assert_eq!(waiting.len(), 1, "{waiting:?}");
    assert_eq!(waiting[0]["reason"], "ask");
    assert_eq!(waiting[0]["id"], wid.as_str());
    assert!(state
        .notices
        .since(0)
        .iter()
        .any(|n| n.kind == notices::NoticeKind::Wake));
    // A later report never takes an ask's place.
    assert!(comms::send_turn_report(&state, &t, None, "Rerun passed.", now).await);
    assert_eq!(wake_requests(&state, &ws).await[0]["reason"], "ask");

    // Wake: everything waiting in one turn.
    let (status, out) = request(
        &state,
        Method::POST,
        &format!("/api/v1/workspaces/{ws}/comms/wakes/{wid}"),
        Some(serde_json::json!({"wake": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["delivered"], 3);
    let got = journal_lines(&state, &p, "Step 3 needs 16G.", 1).await;
    assert!(got[0].to_string().contains("Rerun passed."), "{}", got[0]);

    // "Always": a report starts the idle parent itself.
    let (status, body) = request(
        &state,
        Method::PUT,
        "/api/v1/settings",
        Some(serde_json::json!({"agents.communication.wakes": "always"})),
    )
    .await;
    assert!(status.is_success(), "{status} {body}");
    let (_, parent) = start_chat(&state, &ws, serde_json::json!({})).await;
    let p2 = parent["id"].as_str().unwrap().to_string();
    let t2 = start_proposed(&state, &ws, &p2, "Job 8").await;
    assert!(comms::send_turn_report(&state, &t2, None, "Job 8 is fine.", now).await);
    journal_lines(&state, &p2, "Job 8 is fine.", 1).await;
    assert!(wake_requests(&state, &ws).await.is_empty());
}

/// As shipped, a proposed thread's report starts its idle parent: no request
/// waits and nobody clicks. With the wake setting on Never it waits instead.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_report_starts_its_parent_unless_the_user_holds_it() {
    let state = test_state();
    let ws = make_workspace(&state, "threads-report-go").await;
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(write_fake_claude("threads-report-go-bin")),
        Some("9.9.9-fake"),
    );
    let (_, parent) = start_chat(&state, &ws, serde_json::json!({})).await;
    let p = parent["id"].as_str().unwrap().to_string();
    let t = start_proposed(&state, &ws, &p, "Job 7").await;
    let now = timeline::now_ms();
    assert!(comms::send_turn_report(&state, &t, None, "Step 3 needs 16G.", now).await);
    let got = journal_lines(&state, &p, "Step 3 needs 16G.", 1).await;
    assert!(
        got[0]
            .to_string()
            .contains("a thread you proposed finished a turn"),
        "{}",
        got[0]
    );
    assert!(wake_requests(&state, &ws).await.is_empty());

    // Never: nothing starts the parent; the report waits with its mark.
    let (status, body) = request(
        &state,
        Method::PUT,
        "/api/v1/settings",
        Some(serde_json::json!({"agents.communication.wakes": "never"})),
    )
    .await;
    assert!(status.is_success(), "{status} {body}");
    let (_, parent) = start_chat(&state, &ws, serde_json::json!({})).await;
    let p2 = parent["id"].as_str().unwrap().to_string();
    let t2 = start_proposed(&state, &ws, &p2, "Job 8").await;
    assert!(comms::send_turn_report(&state, &t2, None, "Job 8 is fine.", now).await);
    let waiting = wake_requests(&state, &ws).await;
    assert_eq!(waiting.len(), 1, "{waiting:?}");
    assert_eq!(waiting[0]["reason"], "report");
    assert_eq!(waiting[0]["to_sid"], p2.as_str());
    let journal = std::fs::read_to_string(state.chat.journal_dir().join(format!("{p2}.jsonl")))
        .unwrap_or_default();
    assert!(!journal.contains("Job 8 is fine."), "{journal}");
}

/// An agent suggests a thread, the user starts it: the card is journaled,
/// the thread gets the prompt as its first message, the card is marked with
/// the thread, and a reply of the thread goes back to the parent on a click.
/// Another card is dismissed. With threads switched off none of it is there.
#[cfg(unix)]
#[tokio::test]
async fn a_suggested_thread_starts_with_its_prompt_and_reports_back() {
    let state = test_state();
    let ws = make_workspace(&state, "threads-suggest").await;
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(write_fake_claude("threads-suggest-bin")),
        Some("9.9.9-fake"),
    );
    let (status, parent) = start_chat(&state, &ws, serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK, "{parent}");
    let p = parent["id"].as_str().unwrap().to_string();

    assert!(tool_names(&state, &p)
        .await
        .contains(&"suggest_thread".to_string()));
    assert!(mcp::ALWAYS_ALLOWED_TOOLS.contains(&"suggest_thread"));
    let out = tool(
        &state,
        &p,
        "suggest_thread",
        serde_json::json!({"title": "Why did job 7 fail",
            "prompt": "Read logs/dock_7.err\nand say why it exited 137.",
            "why": "A side question.", "agent": "claude"}),
    )
    .await;
    assert_ne!(out["isError"], true, "{out}");
    let card = journal_lines(&state, &p, "\"type\":\"thread_suggestion\"", 1).await;
    let card = &card[0]["ev"];
    assert_eq!(card["title"], "Why did job 7 fail");
    assert_eq!(card["agent"], "claude");
    assert!(
        card["prompt"].as_str().unwrap().contains("\n"),
        "the prompt keeps its lines"
    );
    assert!(card.get("started").is_none(), "{card}");
    let id = card["id"].as_str().unwrap().to_string();

    // Refused: no title, a control character, an unknown agent, an unknown field.
    for bad in [
        serde_json::json!({"prompt": "x"}),
        serde_json::json!({"title": "t", "prompt": "bell\u{7}"}),
        serde_json::json!({"title": "t", "prompt": "x", "agent": "hal"}),
        serde_json::json!({"title": "t", "prompt": "x", "extra": 1}),
    ] {
        let out = tool(&state, &p, "suggest_thread", bad.clone()).await;
        assert_eq!(out["isError"], true, "{bad}: {out}");
    }

    // The user's click: a thread of the parent, with the prompt as its
    // first message, and the card now names it.
    let prompt = "Read logs/dock_7.err\nand say why it exited 137.";
    let (status, thread) = start_chat(
        &state,
        &ws,
        serde_json::json!({"parent": p, "prompt": prompt, "suggestion": id}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{thread}");
    let t = thread["id"].as_str().unwrap().to_string();
    assert_eq!(thread["parent"], p.as_str());
    let said = journal_lines(&state, &t, "\"type\":\"user_message\"", 1).await;
    assert!(said[0].to_string().contains("dock_7.err"), "{}", said[0]);
    let cards = journal_lines(&state, &p, "\"type\":\"thread_suggestion\"", 2).await;
    assert_eq!(cards[1]["ev"]["id"], id.as_str());
    assert_eq!(cards[1]["ev"]["started"], t.as_str());

    // A prompt needs a chat.
    let (status, _) = request(
        &state,
        Method::POST,
        "/api/v1/sessions",
        Some(serde_json::json!({"workspace_id": ws, "kind": "agent", "ui": "term", "prompt": "x"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Dismissing a card is journaled too.
    let (status, out) = request(
        &state,
        Method::POST,
        &format!("/api/v1/sessions/{p}/thread-suggestions/ts-other"),
        Some(serde_json::json!({"state": "dismissed"})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{out}");
    let cards = journal_lines(&state, &p, "\"type\":\"thread_suggestion\"", 3).await;
    assert_eq!(cards[2]["ev"]["closed"], "dismissed");
    let (status, _) = request(
        &state,
        Method::POST,
        &format!("/api/v1/sessions/{p}/thread-suggestions/ts-other"),
        Some(serde_json::json!({"state": "exploded"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // "Send to parent": the thread's reply reaches the parent as a message
    // from it, and an idle parent is started for it without a second yes.
    let (status, out) = request(
        &state,
        Method::POST,
        &format!("/api/v1/sessions/{t}/to-parent"),
        Some(serde_json::json!({"text": "Job 7 ran out of memory: ask for 16G."})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{out}");
    let got = journal_lines(&state, &p, "ask for 16G", 1).await;
    assert!(
        got[0].to_string().contains(&t),
        "it says who it is from: {}",
        got[0]
    );
    // The parent itself is a thread of nothing.
    let (status, _) = request(
        &state,
        Method::POST,
        &format!("/api/v1/sessions/{p}/to-parent"),
        Some(serde_json::json!({"text": "x"})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // Bigger work the agent proposes as a session of its own: the card says
    // so, and started that way it is a row beside the chat, not under it,
    // with the card marked all the same.
    let out = tool(
        &state,
        &p,
        "suggest_thread",
        serde_json::json!({"title": "Benchmark the aligner", "prompt": "Time it on data/reads.",
            "as": "session"}),
    )
    .await;
    assert_ne!(out["isError"], true, "{out}");
    let own = journal_lines(&state, &p, "Benchmark the aligner", 1).await;
    assert_eq!(own[0]["ev"]["standalone"], true, "{}", own[0]);
    assert!(card.get("standalone").is_none(), "a thread says nothing");
    let own_id = own[0]["ev"]["id"].as_str().unwrap().to_string();
    let out = tool(
        &state,
        &p,
        "suggest_thread",
        serde_json::json!({"title": "t", "prompt": "x", "as": "window"}),
    )
    .await;
    assert_eq!(out["isError"], true, "{out}");
    let (status, session) = start_chat(
        &state,
        &ws,
        serde_json::json!({"prompt": "Time it on data/reads.", "suggestion": own_id,
            "suggested_by": p}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{session}");
    let s_id = session["id"].as_str().unwrap().to_string();
    assert!(session["parent"].is_null(), "{session}");
    let marked = journal_lines(&state, &p, &format!("\"started\":\"{s_id}\""), 1).await;
    assert_eq!(marked[0]["ev"]["id"], own_id.as_str());

    // Switched off: no tool, no note to the thread, nothing new nested,
    // nothing sent up. What is nested keeps its record.
    let (status, body) = request(
        &state,
        Method::PUT,
        "/api/v1/settings",
        Some(serde_json::json!({"agents.threads.enabled": false})),
    )
    .await;
    assert!(status.is_success(), "{status} {body}");
    assert!(!tool_names(&state, &p)
        .await
        .contains(&"suggest_thread".to_string()));
    let out = tool(
        &state,
        &p,
        "suggest_thread",
        serde_json::json!({"title": "t", "prompt": "x"}),
    )
    .await;
    assert_eq!(out["isError"], true, "{out}");
    assert!(!instructions(&state, &t)
        .await
        .contains("You are a thread of"));
    let (status, _) = start_chat(&state, &ws, serde_json::json!({"parent": p})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = request(
        &state,
        Method::POST,
        &format!("/api/v1/sessions/{t}/to-parent"),
        Some(serde_json::json!({"text": "x"})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (_, list) = request(&state, Method::GET, "/api/v1/sessions", None).await;
    let row = list
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == t.as_str())
        .unwrap()
        .clone();
    assert_eq!(
        row["parent"],
        p.as_str(),
        "the record stays for when it is switched on again"
    );
}

/// An agent the user moves in the rail hears where it sits now, once, with
/// the next thing it reads from chimaera, and only when that differs from
/// what it was last told: away and back says nothing, several moves say one
/// line.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_moved_agent_hears_where_it_sits_once() {
    let state = test_state();
    let ws = make_workspace(&state, "threads-told").await;
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(write_fake_claude("threads-told-bin")),
        Some("9.9.9-fake"),
    );
    let chat = |extra: serde_json::Value| {
        let state = state.clone();
        let ws = ws.clone();
        async move {
            let (status, row) = start_chat(&state, &ws, extra).await;
            assert_eq!(status, StatusCode::OK, "{row}");
            row["id"].as_str().unwrap().to_string()
        }
    };
    let a = chat(serde_json::json!({})).await;
    let b = chat(serde_json::json!({})).await;
    let t = chat(serde_json::json!({"parent": a})).await;
    let place = |id: &str, parent: Option<&str>| {
        let state = state.clone();
        let path = format!("/api/v1/sessions/{id}");
        let body = serde_json::json!({"move": {"parent": parent}});
        async move {
            let (status, out) = request(&state, Method::PATCH, &path, Some(body)).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "{out}");
        }
    };
    // What a chimaera tool's answer says about the caller's place ("" = nothing).
    let heard = |id: &str| {
        let state = state.clone();
        let id = id.to_string();
        async move {
            let out = tool(&state, &id, "workspace_agents", serde_json::json!({})).await;
            let content = out["content"].as_array().unwrap().clone();
            assert!(content.len() <= 2, "{out}");
            content
                .get(1)
                .and_then(|c| c["text"].as_str())
                .unwrap_or("")
                .to_string()
        }
    };
    let hook = |id: &str| {
        let state = state.clone();
        let id = id.to_string();
        async move {
            let key = key_of(&state, &id);
            let (status, answer) = request(
                &state,
                Method::POST,
                &format!("/api/v1/agent-events/{id}?key={key}"),
                Some(serde_json::json!({"hook_event_name": "UserPromptSubmit", "prompt": "go"})),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{answer}");
            answer["hookSpecificOutput"]["additionalContext"]
                .as_str()
                .unwrap_or("")
                .to_string()
        }
    };

    // Never told anything (no handshake yet): a move says nothing.
    place(&t, None).await;
    assert_eq!(heard(&t).await, "");
    place(&t, Some(&a)).await;

    // Told at the handshake: a thread of a. Nothing has changed since.
    assert!(instructions(&state, &t)
        .await
        .contains(&format!("You are a thread of {a}")));
    assert!(!instructions(&state, &b)
        .await
        .contains("You are a thread of"));
    assert_eq!(heard(&t).await, "");

    // Away and back: where it sits is what it knows.
    place(&t, None).await;
    place(&t, Some(&a)).await;
    assert_eq!(heard(&t).await, "");

    // Out, under b: one line for the two moves, naming only where it is now.
    place(&t, None).await;
    place(&t, Some(&b)).await;
    let line = heard(&t).await;
    assert!(
        line.starts_with("[chimaera: where this conversation sits has changed."),
        "{line}"
    );
    assert!(line.contains(&format!("now a thread of {b}")), "{line}");
    assert!(!line.contains(&a), "{line}");
    assert_eq!(heard(&t).await, "", "said once");
    assert_eq!(hook(&t).await, "", "and not again with its next prompt");

    // Out to a row of its own: with the user's next prompt.
    place(&t, None).await;
    let line = hook(&t).await;
    assert!(
        line.contains(&format!("no longer a thread of {b}")),
        "{line}"
    );
    assert!(line.contains("stands on its own"), "{line}");
    assert_eq!(hook(&t).await, "");
    assert_eq!(heard(&t).await, "");

    // An agent of its own, nested: it has a parent now.
    place(&t, Some(&a)).await;
    let line = heard(&t).await;
    assert!(line.contains(&format!("now a thread of {a}")), "{line}");

    // A thread its parent proposed was told its turns are reported. Away and
    // back it sits where it knows, but the reports ended with the move.
    let p = start_proposed(&state, &ws, &a, "Why did job 7 fail").await;
    assert!(instructions(&state, &p)
        .await
        .contains("It proposed this task"));
    assert_eq!(heard(&p).await, "");
    place(&p, None).await;
    place(&p, Some(&a)).await;
    let line = heard(&p).await;
    assert!(
        line.contains(&format!("no longer reported to {a}")) && !line.contains("has changed"),
        "{line}"
    );
    assert_eq!(heard(&p).await, "");

    // Pulled out for good: one line says both.
    let q = start_proposed(&state, &ws, &a, "Check the cutoff").await;
    instructions(&state, &q).await;
    place(&q, None).await;
    let line = heard(&q).await;
    assert!(line.contains("stands on its own"), "{line}");
    assert!(
        line.contains("no longer reports your finished turns"),
        "{line}"
    );
}
