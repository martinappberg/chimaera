use super::support::*;
use crate::*;

/// The stateful-restart contract end to end: a live shell recorded in
/// the ledger comes back UNDER THE SAME SESSION ID after a "restart"
/// (a second AppState over the same data dir) — at its cwd, with its
/// pinned name and theme — while an agent entry lacking a captured native
/// handle retires into the workspace's recents instead of vanishing.
#[tokio::test]
async fn ledger_resurrects_sessions_across_restart() {
    let data = test_dir("ledger-restart");
    let state = test_state_with_data_dir(0, data.clone());
    // Canonicalized like create_workspace canonicalizes it (macOS /var
    // is a symlink to /private/var).
    let root = canonical(&test_dir("ledger-restart-root"));
    let (_, ws) = request(
        &state,
        Method::POST,
        "/api/v1/workspaces",
        Some(serde_json::json!({"root": root.to_string_lossy()})),
    )
    .await;
    let workspace_id = ws["id"].as_str().unwrap().to_string();

    let (status, session) = request(
        &state,
        Method::POST,
        "/api/v1/sessions",
        Some(serde_json::json!({
            "workspace_id": workspace_id,
            "name": "data wrangling",
            "theme": "light",
            "cols": 132,
            "rows": 43,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "spawn failed: {session}");
    let sid = session["id"].as_str().unwrap().to_string();

    // Persist the ledger the way the reconcile loop would, then kill the
    // PTY: the "daemon" is going down, taking its children with it.
    let (entries, links) = ledger::snapshot(&state);
    assert_eq!(entries.len(), 1, "the live shell is in the ledger");
    lock(&state.ledger).load_boot(); // as `run`'s boot read would
    lock(&state.ledger).write_if_changed(&entries, &links);
    state.sessions.kill(&sid).ok();

    // "Restart": a fresh AppState over the same data dir. The boot
    // ledger carries the shell — plus an agent entry we add by hand (a
    // codex conversation the old daemon was running), which cannot
    // resurrect and must retire into recents.
    let state2 = test_state_with_data_dir(0, data);
    let mut boot = lock(&state2.ledger).load_boot();
    assert_eq!(boot.sessions.len(), 1);
    boot.sessions.push(ledger::LedgerEntry {
        id: "s-dead-codex".to_string(),
        workspace_id: workspace_id.clone(),
        cwd: root.clone(),
        pinned_name: None,
        cols: 80,
        rows: 24,
        theme: "dark".to_string(),
        created_at: 0,
        shell: None,
        agent: Some(ledger::LedgerAgent {
            kind: agents::AgentKind::Codex,
            resume: None,
            transcript: None,
            title: "port the parser".to_string(),
            ui: chimaera_agent::model::SessionUi::Term,
            model: None,
            carryover: None,
            lineage: Default::default(),
            asleep: false,
        }),
    });
    ledger::restore(&state2, boot).await;

    // The shell is back under ITS OLD ID — that identity is what lets
    // every persisted layout tab rebind without migration.
    let infos = state2.sessions.list();
    assert_eq!(infos.len(), 1, "exactly the shell respawned");
    let info = &infos[0];
    assert_eq!(info.id, sid, "session id survives the restart");
    assert_eq!(info.cwd, root);
    assert_eq!(info.name, "data wrangling");
    assert!(info.renamed, "the pinned name stays pinned");
    assert_eq!((info.cols, info.rows), (132, 43));
    assert_eq!(
        lock(&state2.session_workspaces).get(&sid),
        Some(&workspace_id)
    );
    assert_eq!(
        lock(&state2.session_themes).get(&sid).map(String::as_str),
        Some("light"),
        "the spawn theme carries across"
    );

    // The codex conversation retired into recents (resumable rows are
    // the statefulness story for agents that cannot resurrect).
    let recents = lock(&state2.recents).list(&workspace_id);
    assert_eq!(recents.len(), 1);
    assert_eq!(recents[0].title, "port the parser");
    assert_eq!(recents[0].kind, agents::AgentKind::Codex);
    assert!(
        state2
            .recents_epoch
            .load(std::sync::atomic::Ordering::Relaxed)
            > 0,
        "the recents epoch moved so the rail refetches"
    );

    state2.sessions.kill(&sid).ok();
}

/// Restore is opt-out: with `daemon.restoreSessions` false the shell is
/// dropped, but agent conversations still retire into recents — turning
/// restore off must never make history vanish.
#[tokio::test]
async fn ledger_restore_disabled_still_lands_recents() {
    let data = test_dir("ledger-optout");
    let state = test_state_with_data_dir(0, data.clone());
    let root = test_dir("ledger-optout-root");
    let (_, ws) = request(
        &state,
        Method::POST,
        "/api/v1/workspaces",
        Some(serde_json::json!({"root": root.to_string_lossy()})),
    )
    .await;
    let workspace_id = ws["id"].as_str().unwrap().to_string();
    let (status, _) = request(
        &state,
        Method::PUT,
        "/api/v1/settings",
        Some(serde_json::json!({"daemon.restoreSessions": false})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // The conversation's transcript exists (hook-recorded path), so its
    // recents row must stay resumable through retirement.
    let transcript = data.join("conv-1.jsonl");
    std::fs::write(&transcript, "{}\n").unwrap();
    let boot = ledger::BootLedger {
        sessions: vec![
            ledger::LedgerEntry {
                id: "s-shell".to_string(),
                workspace_id: workspace_id.clone(),
                cwd: root.clone(),
                pinned_name: None,
                cols: 80,
                rows: 24,
                theme: "dark".to_string(),
                created_at: 0,
                shell: None,
                agent: None,
            },
            ledger::LedgerEntry {
                id: "s-claude".to_string(),
                workspace_id: workspace_id.clone(),
                cwd: root.clone(),
                pinned_name: None,
                cols: 80,
                rows: 24,
                theme: "dark".to_string(),
                created_at: 0,
                shell: None,
                agent: Some(ledger::LedgerAgent {
                    kind: agents::AgentKind::Claude,
                    resume: Some("conv-1".to_string()),
                    transcript: Some(transcript),
                    title: "fix the flaky tests".to_string(),
                    ui: chimaera_agent::model::SessionUi::Term,
                    model: None,
                    carryover: None,
                    lineage: Default::default(),
                    asleep: false,
                }),
            },
        ],
        links: std::collections::HashMap::new(),
        written_at: 1_750_000_000,
    };
    ledger::restore(&state, boot).await;

    assert!(state.sessions.list().is_empty(), "nothing respawns");
    let recents = lock(&state.recents).list(&workspace_id);
    assert_eq!(recents.len(), 1, "the conversation is still findable");
    assert_eq!(recents[0].title, "fix the flaky tests");
    assert_eq!(recents[0].resume.as_deref(), Some("conv-1"));
    assert_eq!(recents[0].last_active, 1_750_000_000);
}

/// Chats outlive the daemon, so the journals a boot ledger resurrects are
/// routinely the OLDEST in the chat dir — and they are what those chats
/// replay and resume from. The dir budget must spare them at construction
/// (before restore has run) and across the resurrection spawns themselves
/// (the first chat's spawn must not evict the second's journal), while
/// history is still evicted oldest-first once the roster is whole.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn journal_budget_spares_chats_the_ledger_resurrects() {
    use chimaera_agent::journal::{seed_journal, DIR_MAX_FILES};
    use chimaera_agent::model::AgentEvent;

    fn backdate(path: &std::path::Path, secs_ago: u64) {
        let mtime = std::time::SystemTime::now() - std::time::Duration::from_secs(secs_ago);
        // Write access: Windows refuses to set times through a read-only handle.
        std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(mtime))
            .unwrap();
    }
    fn journals(dir: &std::path::Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().into_string().unwrap())
            .filter(|n| n.ends_with(".jsonl"))
            .collect()
    }

    let data = test_dir("ledger-journal-budget");
    let chat_dir = data.join("chat");
    // Two chats the previous daemon was running, idle for a day...
    for (id, text) in [("s-chat-a", "alpha history"), ("s-chat-b", "beta history")] {
        seed_journal(
            &chat_dir,
            id,
            &[AgentEvent::MessageChunk {
                turn_id: "t1".into(),
                text: text.into(),
            }],
        )
        .unwrap();
        backdate(&chat_dir.join(format!("{id}.jsonl")), 86_400);
    }
    // ...then more (newer) history than the budget holds.
    for i in 0..DIR_MAX_FILES + 5 {
        let path = chat_dir.join(format!("h-{i:03}.jsonl"));
        std::fs::write(&path, b"{\"seq\":1,\"ts\":0}\n").unwrap();
        backdate(&path, 3_600 - i as u64);
    }

    let state = test_state_with_data_dir(0, data);
    assert!(
        chat_dir.join("s-chat-a.jsonl").exists() && chat_dir.join("s-chat-b.jsonl").exists(),
        "constructing the daemon must not prune before the ledger is restored"
    );

    let workspace_id = make_workspace(&state, "ledger-journal-budget-ws").await;
    let root = lock(&state.workspaces).get(&workspace_id).unwrap().root;
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(write_fake_claude("ledger-journal-budget-fake")),
        Some("9.9.9-fake"),
    );
    let chat_entry = |id: &str| ledger::LedgerEntry {
        id: id.to_string(),
        workspace_id: workspace_id.clone(),
        cwd: root.clone(),
        pinned_name: None,
        cols: 120,
        rows: 40,
        theme: "dark".to_string(),
        created_at: 0,
        shell: None,
        agent: Some(ledger::LedgerAgent {
            kind: agents::AgentKind::Claude,
            resume: None,
            transcript: None,
            title: "claude".to_string(),
            ui: chimaera_agent::model::SessionUi::Chat,
            model: None,
            carryover: None,
            lineage: Default::default(),
            asleep: false,
        }),
    };
    let boot = ledger::BootLedger {
        sessions: vec![chat_entry("s-chat-a"), chat_entry("s-chat-b")],
        links: std::collections::HashMap::new(),
        written_at: 0,
    };
    // As `lifecycle::serve` does before the ledger task runs.
    state.restored.send_replace(false);
    ledger::consume_boot(&state, boot).await;

    for (id, text) in [("s-chat-a", "alpha history"), ("s-chat-b", "beta history")] {
        assert!(state.chat.contains(id), "{id} resurrected");
        let journal = std::fs::read_to_string(chat_dir.join(format!("{id}.jsonl")))
            .unwrap_or_else(|e| panic!("{id}'s journal was pruned: {e}"));
        assert!(journal.contains(text), "{id} kept its history");
    }
    let remaining = journals(&chat_dir);
    assert_eq!(remaining.len(), DIR_MAX_FILES, "the budget still holds");
    assert!(
        !remaining.contains(&"h-000.jsonl".to_string()),
        "history is evicted oldest-first"
    );
    assert!(remaining.contains(&format!("h-{:03}.jsonl", DIR_MAX_FILES + 4)));

    state.chat.kill("s-chat-a");
    state.chat.kill("s-chat-b");
}

/// The native app's hidden workspace (a cluster's login-node terminal):
/// never listed, and its sessions never enter the ledger — a restart must
/// not bring that terminal back as a plain local shell. Registration is
/// idempotent per root and stays hidden.
#[tokio::test]
async fn hidden_workspace_is_unlisted_and_its_sessions_stay_out_of_the_ledger() {
    let state = test_state();
    let root = chimaera_core::paths::canonicalize(&test_dir("ledger-hidden-root")).unwrap();
    let body = serde_json::json!({"root": root.to_string_lossy(), "hidden": true});
    let (status, ws) = request(
        &state,
        Method::POST,
        "/api/v1/workspaces",
        Some(body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{ws}");
    assert_eq!(ws["hidden"], true);
    let hidden_id = ws["id"].as_str().unwrap().to_string();
    let (_, again) = request(&state, Method::POST, "/api/v1/workspaces", Some(body)).await;
    assert_eq!(
        again["id"].as_str(),
        Some(hidden_id.as_str()),
        "idempotent per root"
    );

    let shown = chimaera_core::paths::canonicalize(&test_dir("ledger-shown-root")).unwrap();
    let (_, plain) = request(
        &state,
        Method::POST,
        "/api/v1/workspaces",
        Some(serde_json::json!({"root": shown.to_string_lossy()})),
    )
    .await;
    assert!(
        plain.get("hidden").is_none(),
        "a user workspace's wire shape is unchanged"
    );
    let shown_id = plain["id"].as_str().unwrap().to_string();

    let (_, listed) = request(&state, Method::GET, "/api/v1/workspaces", None).await;
    let ids: Vec<&str> = listed
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|w| w["id"].as_str())
        .collect();
    assert_eq!(
        ids,
        vec![shown_id.as_str()],
        "only the user's workspace is listed"
    );

    let mut sids = Vec::new();
    for ws in [&hidden_id, &shown_id] {
        let (status, session) = request(
            &state,
            Method::POST,
            "/api/v1/sessions",
            Some(serde_json::json!({ "workspace_id": ws })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "spawn failed: {session}");
        sids.push(session["id"].as_str().unwrap().to_string());
    }
    let (entries, _) = ledger::snapshot(&state);
    let in_ledger: Vec<&str> = entries.iter().map(|e| e.workspace_id.as_str()).collect();
    assert_eq!(
        in_ledger,
        vec![shown_id.as_str()],
        "the hidden session stays out"
    );
    for sid in sids {
        state.sessions.kill(&sid).ok();
    }
}

fn ledger_shell(id: &str) -> ledger::LedgerEntry {
    ledger::LedgerEntry {
        id: id.into(),
        workspace_id: "w1".into(),
        cwd: PathBuf::from("/tmp"),
        pinned_name: None,
        cols: 80,
        rows: 24,
        theme: "dark".into(),
        created_at: 1,
        shell: None,
        agent: None,
    }
}

#[test]
fn ledger_store_missing_file_boots_empty_and_round_trips() {
    let path = test_dir("ledger-missing").join("sessions.json");
    let mut store = ledger::LedgerStore::new(path.clone());
    assert!(store.is_held(), "held until the boot read lands");
    assert!(store.load_boot().sessions.is_empty());
    store.write_if_changed(&[ledger_shell("s-1")], &std::collections::HashMap::new());
    let boot = ledger::LedgerStore::new(path).load_boot();
    assert_eq!(boot.sessions, vec![ledger_shell("s-1")]);
}

/// Over the cap: an empty boot (logged), and the reconcile loop's next
/// write replaces the runaway file.
#[test]
fn ledger_store_oversized_file_boots_empty_and_is_replaced() {
    let path = test_dir("ledger-big").join("sessions.json");
    let old = r#"{"sessions":[{"id":"s-old","workspace_id":"w1","cwd":"/tmp","cols":80,"rows":24}],"links":{}}"#;
    std::fs::write(
        &path,
        super::recents::oversized(old, ledger::MAX_LEDGER_BYTES),
    )
    .unwrap();
    let mut store = ledger::LedgerStore::new(path.clone());
    assert!(store.load_boot().sessions.is_empty());
    store.write_if_changed(&[ledger_shell("s-1")], &std::collections::HashMap::new());
    let boot = ledger::LedgerStore::new(path).load_boot();
    assert_eq!(boot.sessions, vec![ledger_shell("s-1")]);
}

#[cfg(unix)] // a mode bit makes the file unreadable
/// Unreadable at boot: the previous daemon's sessions are still in the
/// file, unresurrected — no write replaces it for this daemon's lifetime,
/// so the next boot can try again.
#[test]
fn ledger_store_unreadable_file_holds_every_write() {
    let dir = test_dir("ledger-dir").join("sessions.json");
    std::fs::create_dir_all(&dir).unwrap();
    let mut store = ledger::LedgerStore::new(dir.clone());
    assert!(store.load_boot().sessions.is_empty());
    store.write_if_changed(&[ledger_shell("s-1")], &std::collections::HashMap::new());
    assert!(dir.is_dir());

    let path = test_dir("ledger-perm").join("sessions.json");
    let body = br#"{"v":1,"sessions":[],"links":{},"written_at":7}"#;
    if !super::recents::unreadable_file(&path, body) {
        return; // root reads anything
    }
    let mut store = ledger::LedgerStore::new(path.clone());
    assert!(store.load_boot().sessions.is_empty());
    store.write_if_changed(&[ledger_shell("s-1")], &std::collections::HashMap::new());
    store.write_if_changed(&[ledger_shell("s-2")], &std::collections::HashMap::new());
    assert_eq!(super::recents::readable_again(&path), body.to_vec());
}

/// An old ledger with one codex conversation (it can only retire).
fn old_ledger(ws: &str) -> String {
    serde_json::json!({"v": 1, "written_at": 7, "links": {}, "sessions": [{
        "id": "s-old", "workspace_id": ws, "cwd": "/tmp", "cols": 80, "rows": 24,
        "agent": {"kind": "codex", "title": "old work", "resume": null}}]})
    .to_string()
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..300 {
        if done() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

#[cfg(unix)] // a mode bit makes the file unreadable
/// The production boot path (`run`: the boot read on the blocking pool,
/// then the hold): an unreadable ledger holds every write; once it reads,
/// the next tick retires the previous daemon's agents into Recents and the
/// write lands.
#[tokio::test]
async fn ledger_run_holds_an_unreadable_ledger_until_it_reads_then_retires_it() {
    let data = test_dir("ledger-run-held");
    let path = data.join("sessions.json");
    let body = old_ledger("w-old");
    if !super::recents::unreadable_file(&path, body.as_bytes()) {
        return; // root reads anything
    }
    let state = test_state_with_data_dir(0, data);
    state.restored.send_replace(false);
    let task = tokio::spawn(ledger::run(state.clone()));
    until("the boot read", || *state.restored.borrow()).await;
    assert!(lock(&state.ledger).is_held());
    state.changes.notify_waiters();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(
        super::recents::readable_again(&path),
        body.as_bytes(),
        "held"
    );

    until("the hold to lift", || {
        state.changes.notify_waiters();
        !lock(&state.ledger).is_held()
    })
    .await;
    let titles: Vec<String> = lock(&state.recents)
        .list("w-old")
        .into_iter()
        .map(|e| e.title)
        .collect();
    assert_eq!(titles, ["old work"], "retired, not dropped");
    until("the write", || {
        std::fs::read_to_string(&path).is_ok_and(|now| now != body)
    })
    .await;
    task.abort();
}

/// Held at a graceful stop: nothing is written over the ledger, and this
/// daemon's live agent sessions retire into Recents instead of vanishing.
#[tokio::test]
async fn ledger_held_at_stop_retires_live_agents_to_recents() {
    let data = test_dir("ledger-stop-held");
    let path = data.join("sessions.json");
    std::fs::create_dir_all(&path).unwrap();
    let state = test_state_with_data_dir(0, data);
    lock(&state.ledger).load_boot(); // booted, unreadable
    let sid = inject_silent_agent(&state, "k-held");
    plant_agent_record(
        &state,
        &sid,
        "w-live",
        agents::AgentKind::Claude,
        Some("live work"),
        None,
    );
    ledger::final_flush(&state).await;
    let titles: Vec<String> = lock(&state.recents)
        .list("w-live")
        .into_iter()
        .map(|e| e.title)
        .collect();
    assert_eq!(titles, ["live work"]);
    assert!(path.is_dir(), "nothing written over it");
    state.sessions.kill(&sid).ok();
}

/// A stop before the boot read lands writes nothing: the file still holds
/// the previous daemon's sessions for the successor.
#[tokio::test]
async fn ledger_stop_during_the_boot_read_never_overwrites_the_file() {
    let data = test_dir("ledger-stop-boot");
    let path = data.join("sessions.json");
    let body = old_ledger("w-old");
    std::fs::write(&path, &body).unwrap();
    let state = test_state_with_data_dir(0, data);
    assert!(lock(&state.ledger).is_held(), "held from construction");
    ledger::final_flush(&state).await;
    assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
}

/// What a previous daemon left in a real workspace: two claude chats (one
/// carrying state its process held) and a shell, the shell linked to the
/// first chat. Written to `data`'s ledger; claude is a fake on `state`.
async fn mid_restore_ledger(
    state: &Arc<AppState>,
    data: &std::path::Path,
    label: &str,
) -> (String, ledger::BootLedger) {
    let workspace_id = make_workspace(state, &format!("{label}-ws")).await;
    let root = lock(&state.workspaces).get(&workspace_id).unwrap().root;
    let chat = |id: &str, title: &str| ledger::LedgerEntry {
        id: id.to_string(),
        workspace_id: workspace_id.clone(),
        cwd: root.clone(),
        pinned_name: None,
        cols: 120,
        rows: 40,
        theme: "dark".to_string(),
        created_at: 1_700_000_000,
        shell: None,
        agent: Some(ledger::LedgerAgent {
            kind: agents::AgentKind::Claude,
            resume: None,
            transcript: None,
            title: title.to_string(),
            ui: chimaera_agent::model::SessionUi::Chat,
            model: None,
            carryover: Some(chimaera_agent::Carryover {
                turn_in_flight: true,
                pickup_at_ms: 1_700_000_000_000,
                ..Default::default()
            }),
            lineage: Default::default(),
            asleep: false,
        }),
    };
    let shell = ledger::LedgerEntry {
        agent: None,
        cols: 100,
        rows: 30,
        ..chat("s-shell", "")
    };
    let boot = ledger::BootLedger {
        sessions: vec![
            chat("s-chat-a", "plot the survival curves"),
            chat("s-chat-b", "port the parser"),
            shell,
        ],
        links: [("s-shell".to_string(), "s-chat-a".to_string())].into(),
        written_at: 0,
    };
    let mut store = ledger::LedgerStore::new(data.join("sessions.json"));
    store.load_boot();
    store.write_if_changed(&boot.sessions, &boot.links);
    preset_fake_claude(state, label);
    (workspace_id, boot)
}

fn preset_fake_claude(state: &Arc<AppState>, label: &str) {
    preset_agent(
        state,
        agents::AgentKind::Claude,
        Ok(write_fake_claude(&format!("{label}-fake"))),
        Some("9.9.9-fake"),
    );
}

/// Each boot entry's id, once per row of the ledger at `data`.
fn ledger_ids(data: &std::path::Path) -> Vec<String> {
    let mut ids: Vec<String> = ledger::LedgerStore::new(data.join("sessions.json"))
        .load_boot()
        .sessions
        .into_iter()
        .map(|e| e.id)
        .collect();
    ids.sort();
    ids
}

/// The successor: a fresh daemon over the same data dir restores every
/// entry exactly once (a duplicate row's second spawn would fail and retire
/// into Recents) and retires nothing.
async fn successor_restores_each_once(data: PathBuf, workspace_id: &str, label: &str) {
    let state2 = test_state_with_data_dir(0, data);
    preset_fake_claude(&state2, &format!("{label}-2"));
    let boot = lock(&state2.ledger).load_boot();
    assert_eq!(boot.sessions.len(), 3, "{:?}", boot.sessions);
    state2.restored.send_replace(false);
    ledger::consume_boot(&state2, boot).await;
    for id in ["s-chat-a", "s-chat-b"] {
        assert!(
            state2.chat.get(id).is_some_and(|c| c.alive),
            "{id} resurrected"
        );
    }
    let shells: Vec<String> = state2.sessions.list().into_iter().map(|i| i.id).collect();
    assert_eq!(shells, ["s-shell"]);
    assert!(lock(&state2.recents).list(workspace_id).is_empty());
    crate::chat::stop_all_for_exit(&state2).await;
    state2.sessions.kill("s-shell").ok();
}

/// A stop that lands after the boot read but before restore respawns
/// anything: nothing spawns, nothing retires, and the stop's write keeps
/// every entry verbatim (it used to write the empty live roster over them).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ledger_stop_before_restore_keeps_every_entry() {
    let data = test_dir("ledger-stop-early");
    let state = test_state_with_data_dir(0, data.clone());
    let (workspace_id, old) = mid_restore_ledger(&state, &data, "ledger-stop-early").await;
    state
        .stopping
        .store(true, std::sync::atomic::Ordering::Relaxed);
    state.restored.send_replace(false);
    let task = tokio::spawn(ledger::run(state.clone()));
    until("restore", || *state.restored.borrow()).await;
    ledger::final_flush(&state).await;
    task.abort();

    let kept = ledger::LedgerStore::new(data.join("sessions.json")).load_boot();
    assert_eq!(kept.sessions, old.sessions);
    assert_eq!(kept.links, old.links);
    assert!(state.chat.list().is_empty(), "nothing spawned");
    assert!(state.sessions.list().is_empty(), "nothing spawned");
    assert!(lock(&state.recents).list(&workspace_id).is_empty());
}

/// A stop after the first entry respawned: restore goes no further, the
/// stop's write holds every conversation once (the unreached ones
/// verbatim), and the successor brings each back exactly once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ledger_stop_mid_restore_restores_each_conversation_once() {
    let data = test_dir("ledger-stop-mid");
    let state = test_state_with_data_dir(0, data.clone());
    let (workspace_id, old) = mid_restore_ledger(&state, &data, "ledger-stop-mid").await;
    let weak = Arc::downgrade(&state);
    lock(&state.ledger).set_restore_step_for_tests(Arc::new(move || {
        if let Some(state) = weak.upgrade() {
            state
                .stopping
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }));
    state.restored.send_replace(false);
    let task = tokio::spawn(ledger::run(state.clone()));
    until("restore", || *state.restored.borrow()).await;
    assert!(state.chat.get("s-chat-a").is_some_and(|c| c.alive));
    assert!(!state.chat.contains("s-chat-b"), "restore stopped");
    assert!(state.sessions.list().is_empty(), "restore stopped");

    ledger::final_flush(&state).await;
    task.abort();
    assert_eq!(ledger_ids(&data), ["s-chat-a", "s-chat-b", "s-shell"]);
    let kept = ledger::LedgerStore::new(data.join("sessions.json")).load_boot();
    for old in &old.sessions[1..] {
        assert_eq!(kept.sessions.iter().find(|e| e.id == old.id), Some(old));
    }
    assert!(lock(&state.recents).list(&workspace_id).is_empty());
    crate::chat::stop_all_for_exit(&state).await;

    successor_restores_each_once(data, &workspace_id, "ledger-stop-mid").await;
}

/// A crash mid-restore (the task dies, no stop runs): nothing has written
/// the ledger, so the file is the old one byte for byte and the successor
/// restores each entry once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ledger_crash_mid_restore_leaves_the_old_file() {
    let data = test_dir("ledger-crash-mid");
    let state = test_state_with_data_dir(0, data.clone());
    let (workspace_id, _) = mid_restore_ledger(&state, &data, "ledger-crash-mid").await;
    let before = std::fs::read(data.join("sessions.json")).unwrap();
    // The crash is the task dying right after the first entry's outcome. A
    // panic ends it there; an abort would only land at its next await, after
    // the next entry may already have started.
    lock(&state.ledger).set_restore_step_for_tests(Arc::new(|| {
        std::panic::resume_unwind(Box::new("simulated crash mid-restore"))
    }));
    state.restored.send_replace(false);
    let task = tokio::spawn(ledger::run(state.clone()));
    assert!(task.await.unwrap_err().is_panic());
    assert!(!state.chat.contains("s-chat-b"), "the crash came first");
    assert_eq!(std::fs::read(data.join("sessions.json")).unwrap(), before);
    // A crashed daemon sees none of its chats die, so none retires.
    state
        .stopping
        .store(true, std::sync::atomic::Ordering::Relaxed);
    crate::chat::stop_all_for_exit(&state).await;

    successor_restores_each_once(data, &workspace_id, "ledger-crash-mid").await;
}

/// A restore that never finishes cannot hold the stop past the callers'
/// stop budget (the app and the remote stop script give up after ~10 s):
/// the flush waits `FLUSH_RESTORE_WAIT`, no longer, and still writes every
/// pending entry.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ledger_stop_waits_for_a_stuck_restore_only_within_the_stop_budget() {
    assert!(ledger::FLUSH_RESTORE_WAIT <= std::time::Duration::from_secs(5));
    let data = test_dir("ledger-stop-stuck");
    let state = test_state_with_data_dir(0, data.clone());
    let (_, old) = mid_restore_ledger(&state, &data, "ledger-stop-stuck").await;
    // The boot read landed and restore is still on its first entry.
    lock(&state.ledger).load_boot();
    state.restored.send_replace(false);
    state
        .stopping
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let started = std::time::Instant::now();
    ledger::final_flush(&state).await;
    let waited = started.elapsed();
    assert!(waited >= ledger::FLUSH_RESTORE_WAIT, "{waited:?}");
    // Inside the callers' stop budget, the point of the cap. Not a tight
    // bound on the wait: the write after it took 2.5 s on a loaded Windows
    // CI runner.
    assert!(waited < std::time::Duration::from_secs(9), "{waited:?}");
    let kept = ledger::LedgerStore::new(data.join("sessions.json")).load_boot();
    assert_eq!(
        kept.sessions, old.sessions,
        "still pending, written verbatim"
    );
}
