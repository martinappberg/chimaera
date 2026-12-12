//! The workspace Mastermind: the PUT/DELETE binding routes, the wire flag,
//! and its MCP tier — agent communication's coordinator (every agent sees
//! and messages the others; the Mastermind alone spawns, interrupts and
//! directs). Route-level where a spawn is needed, the scripted
//! `write_fake_claude` stands in for the real CLI.

use super::support::*;
use crate::*;

/// Every session's MCP tools (linked-terminal, document, notify, open_browser,
/// the agent browser's).
const BASE_TOOLS: [&str; 25] = [
    "list_terminals",
    "run_in_terminal",
    "read_terminal",
    "document_guide",
    "check_document",
    "notify",
    "highlight_result",
    "open_browser",
    "browser_navigate",
    "browser_snapshot",
    "browser_screenshot",
    "browser_inspect",
    "browser_source",
    "browser_click",
    "browser_type",
    "browser_press",
    "browser_scroll",
    "browser_select",
    "browser_console",
    "browser_network",
    "browser_wait",
    "browser_eval",
    "browser_show",
    "browser_close",
    "browser_pages",
];

/// Agent communication's tools (every agent, while it is on).
const COMMS_TOOLS: [&str; 4] = [
    "workspace_agents",
    "read_agent",
    "message_agent",
    "read_messages",
];

fn worker_tools() -> Vec<&'static str> {
    BASE_TOOLS
        .iter()
        .chain(COMMS_TOOLS.iter())
        .copied()
        .collect()
}

/// The base tools a bound Mastermind is offered: all but `highlight_result`
/// (it watches the workspace; it doesn't lead the dashboard's results).
fn mastermind_base() -> Vec<&'static str> {
    BASE_TOOLS
        .iter()
        .copied()
        .filter(|t| *t != "highlight_result")
        .collect()
}

/// Switch agent communication (and with it the Mastermind) on or off. The
/// PUT replaces the whole map, so it keeps `mastermind.enabled` on.
async fn set_comms(state: &Arc<AppState>, on: bool) {
    let (status, body) = request(
        state,
        Method::PUT,
        "/api/v1/settings",
        Some(serde_json::json!({
            "agents.communication.enabled": on,
            "mastermind.enabled": true,
        })),
    )
    .await;
    assert!(status.is_success(), "{status} {body}");
}

/// A test state with the Mastermind switched on (`mastermind.enabled`
/// defaults off: retired, not deleted).
async fn mastermind_state() -> Arc<AppState> {
    let state = test_state();
    let (status, body) = request(
        &state,
        Method::PUT,
        "/api/v1/settings",
        Some(serde_json::json!({"mastermind.enabled": true})),
    )
    .await;
    assert!(status.is_success(), "{status} {body}");
    state
}

/// PUT the mastermind and return (status, body).
async fn put_mastermind(
    state: &Arc<AppState>,
    ws: &str,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    request(
        state,
        Method::PUT,
        &format!("/api/v1/workspaces/{ws}/mastermind"),
        Some(body),
    )
    .await
}

/// The workspace entry from GET /workspaces.
async fn workspace_entry(state: &Arc<AppState>, ws: &str) -> serde_json::Value {
    let (status, list) = request(state, Method::GET, "/api/v1/workspaces", None).await;
    assert_eq!(status, StatusCode::OK);
    list.as_array()
        .unwrap()
        .iter()
        .find(|w| w["id"] == ws)
        .cloned()
        .unwrap_or_else(|| panic!("workspace {ws} not listed in {list}"))
}

/// Poll GET /sessions until `id` disappears (chat teardown reaps async).
async fn wait_session_gone(state: &Arc<AppState>, id: &str) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let (status, list) = request(state, Method::GET, "/api/v1/sessions", None).await;
        assert_eq!(status, StatusCode::OK);
        if !list.as_array().unwrap().iter().any(|s| s["id"] == id) {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "session {id} never left the roster: {list}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn put_mastermind_validates_and_rolls_back() {
    let state = mastermind_state().await;
    let ws = make_workspace(&state, "mm-validate").await;

    // Unknown workspace.
    let (status, _) = put_mastermind(
        &state,
        "w-00000000",
        serde_json::json!({"agent": "claude", "mode": "ask"}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Bad mode / bad model / unknown agent.
    for (body, needle) in [
        (
            serde_json::json!({"agent": "claude", "mode": "yolo"}),
            "invalid mode",
        ),
        (
            serde_json::json!({"agent": "claude", "mode": "ask", "model": "--evil"}),
            "invalid model",
        ),
        (
            serde_json::json!({"agent": "clippy", "mode": "ask"}),
            "unknown agent",
        ),
    ] {
        let (status, err) = put_mastermind(&state, &ws, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{err}");
        assert!(
            err["error"].as_str().unwrap().contains(needle),
            "{err} missing {needle:?}"
        );
    }

    // Codex is ACCEPTED (the driver enforces the mode by answering its
    // per-tool MCP elicitations — SpawnSpec.mcp_auto_approve): with no
    // codex binary preset the request clears validation and fails at the
    // pre-retire detect with an honest 409, never the old 400 refusal.
    preset_agent(
        &state,
        agents::AgentKind::Codex,
        Err("codex not found".to_string()),
        None,
    );
    let (status, err) = put_mastermind(
        &state,
        &ws,
        serde_json::json!({"agent": "codex", "mode": "ask"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{err}");
    assert!(workspace_entry(&state, &ws).await["mastermind"].is_null());

    // Agents without a chat driver are refused with an explanation.
    let (status, err) = put_mastermind(
        &state,
        &ws,
        serde_json::json!({"agent": "gemini", "mode": "ask"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{err}");
    assert!(
        err["error"].as_str().unwrap().contains("chat driver"),
        "{err} should explain the missing driver"
    );

    // No claude binary: 409, and the just-made binding is rolled back — a
    // binding without a session would be a ghost dock.
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Err("claude not found".to_string()),
        None,
    );
    let (status, err) = put_mastermind(
        &state,
        &ws,
        serde_json::json!({"agent": "claude", "mode": "ask"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{err}");
    assert!(workspace_entry(&state, &ws).await["mastermind"].is_null());

    // DELETE with nothing bound is a 404.
    let (status, _) = request(
        &state,
        Method::DELETE,
        &format!("/api/v1/workspaces/{ws}/mastermind"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// The full lifecycle against a scripted claude: PUT creates-and-binds (ask
/// settings, wire flag), re-PUT retires the old session (no Recents leak)
/// and rebinds with auto settings, DELETE unbinds and kills.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn put_mastermind_creates_binds_reputs_and_deletes() {
    let state = mastermind_state().await;
    let ws = make_workspace(&state, "mm-lifecycle").await;
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(write_fake_claude("mm-fake")),
        Some("9.9.9-fake"),
    );

    // PUT (ask): the response is the new session row.
    let (status, row) = put_mastermind(
        &state,
        &ws,
        serde_json::json!({"agent": "claude", "mode": "ask"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{row}");
    let first = row["id"].as_str().unwrap().to_string();
    assert_eq!(row["mastermind"], serde_json::json!(true), "{row}");
    assert_eq!(row["ui"], "chat");
    assert_eq!(row["agent_kind"], "claude");
    assert_eq!(row["alive"], serde_json::json!(true));

    // Bound and persisted (the wire carries it to the dock).
    let entry = workspace_entry(&state, &ws).await;
    assert_eq!(entry["mastermind"]["session_id"], serde_json::json!(first));
    assert_eq!(entry["mastermind"]["mode"], "ask");

    // The generated settings pre-allow ONLY the read tools in ask mode.
    let settings: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(agents::settings_path(&state.runtime_dir(), &first)).unwrap(),
    )
    .unwrap();
    let allow = settings["permissions"]["allow"].as_array().unwrap();
    assert!(allow.contains(&serde_json::json!("mcp__chimaera__workspace_status")));
    assert!(!allow.contains(&serde_json::json!("mcp__chimaera")));

    // The roster row carries the flag too (both builders).
    assert_eq!(
        session_entry(&state, &first).await["mastermind"],
        serde_json::json!(true)
    );

    // Re-PUT (auto): a NEW session, the old one retired — and never into
    // Recents (the Mastermind is the observer, not a roster conversation).
    let (status, row) = put_mastermind(
        &state,
        &ws,
        serde_json::json!({"agent": "claude", "mode": "auto"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{row}");
    let second = row["id"].as_str().unwrap().to_string();
    assert_ne!(second, first, "a mode change re-creates the session");
    let entry = workspace_entry(&state, &ws).await;
    assert_eq!(entry["mastermind"]["session_id"], serde_json::json!(second));
    assert_eq!(entry["mastermind"]["mode"], "auto");
    let settings: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(agents::settings_path(&state.runtime_dir(), &second)).unwrap(),
    )
    .unwrap();
    assert_eq!(
        settings["permissions"]["allow"],
        serde_json::json!(["mcp__chimaera"])
    );
    wait_session_gone(&state, &first).await;
    assert!(
        recents_of(&state, &ws).await.is_empty(),
        "a retired mastermind must not land in Recents"
    );

    // DELETE: unbound, session killed.
    let (status, _) = request(
        &state,
        Method::DELETE,
        &format!("/api/v1/workspaces/{ws}/mastermind"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(workspace_entry(&state, &ws).await["mastermind"].is_null());
    wait_session_gone(&state, &second).await;
    assert!(recents_of(&state, &ws).await.is_empty());
}

/// Bind a planted PTY agent session as `ws`'s Mastermind (no driver needed —
/// the MCP tier keys on the binding, not on how the session runs).
fn bind_as_mastermind(state: &Arc<AppState>, ws: &str, sid: &str) {
    lock(&state.session_workspaces).insert(sid.to_string(), ws.to_string());
    lock(&state.workspaces)
        .set_mastermind(
            ws,
            Some(workspaces::MastermindCfg {
                session_id: sid.to_string(),
                mode: workspaces::MastermindMode::Ask,
                agent: "claude".to_string(),
            }),
        )
        .unwrap();
}

async fn tool_names(state: &Arc<AppState>, sid: &str, key: &str) -> Vec<String> {
    let (status, out) = mcp_post(
        state,
        sid,
        key,
        serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    out["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect()
}

/// The tier in both directions: the Mastermind sees (and can call) the
/// workspace tools; a sibling worker neither sees them nor gets past the
/// call gate; both keep the base tools and agent communication's. With
/// agent communication off the Mastermind is off too.
#[tokio::test]
async fn mcp_tier_gates_on_the_binding() {
    let state = mastermind_state().await;
    let ws = make_workspace(&state, "mm-tier").await;
    let mastermind = inject_agent(&state, "mmk");
    let worker = inject_agent(&state, "wk");
    lock(&state.session_workspaces).insert(worker.clone(), ws.clone());
    bind_as_mastermind(&state, &ws, &mastermind);

    let mm_tools = tool_names(&state, &mastermind, "mmk").await;
    for tool in [
        "list_terminals",
        "run_in_terminal",
        "read_terminal",
        "workspace_agents",
        "read_agent",
        "message_agent",
        "read_messages",
        "workspace_status",
        "list_changed_files",
        "read_timeline",
        "spawn_agent",
        "spawn_terminal",
        "interrupt_agent",
    ] {
        assert!(mm_tools.contains(&tool.to_string()), "{tool}: {mm_tools:?}");
    }
    for gone in [
        "send_message",
        "list_agents",
        "read_session",
        "tell_mastermind",
        "highlight_result",
    ] {
        assert!(
            !mm_tools.contains(&gone.to_string()),
            "{gone}: {mm_tools:?}"
        );
    }
    let listed = tool_names(&state, &worker, "wk").await;
    assert_eq!(
        listed,
        worker_tools(),
        "workers get the base tier plus agent communication — never kai's tier"
    );

    // The call gate matches the listing: a worker naming a mastermind tool
    // gets a JSON-RPC error that names the Mastermind.
    let (status, out) = mcp_post(
        &state,
        &worker,
        "wk",
        serde_json::json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": {"name": "workspace_status", "arguments": {}},
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        out["error"]["message"]
            .as_str()
            .unwrap()
            .contains("belongs to kai"),
        "{out}"
    );

    // The Mastermind's own call goes through: a JSON digest naming the
    // worker (and never the Mastermind's own row).
    let (is_error, text) = mcp_tool_call(
        &state,
        &mastermind,
        "mmk",
        "workspace_status",
        serde_json::json!({}),
    )
    .await;
    assert!(!is_error, "{text}");
    let digest: serde_json::Value = serde_json::from_str(&text).unwrap();
    let ids: Vec<&str> = digest["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&worker.as_str()), "{digest}");
    assert!(!ids.contains(&mastermind.as_str()), "{digest}");

    // Agent communication off: the Mastermind's tier and every comms tool
    // go at once — listed nowhere, refused by name — and the binding stays.
    set_comms(&state, false).await;
    assert_eq!(
        tool_names(&state, &mastermind, "mmk").await,
        mastermind_base()
    );
    assert_eq!(tool_names(&state, &worker, "wk").await, BASE_TOOLS);
    let (is_error, text) = mcp_tool_call(
        &state,
        &mastermind,
        "mmk",
        "workspace_status",
        serde_json::json!({}),
    )
    .await;
    assert!(is_error && text.contains("Settings → Agents"), "{text}");
    let (is_error, text) = mcp_tool_call(
        &state,
        &worker,
        "wk",
        "message_agent",
        serde_json::json!({"to": mastermind, "text": "hi"}),
    )
    .await;
    assert!(is_error && text.contains("off"), "{text}");
    assert!(lock(&state.workspaces)
        .get(&ws)
        .and_then(|w| w.mastermind)
        .is_some());
    // And no Mastermind can be appointed while it's off.
    let (status, body) = put_mastermind(
        &state,
        &ws,
        serde_json::json!({"agent": "claude", "mode": "ask"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    set_comms(&state, true).await;
    assert_eq!(tool_names(&state, &mastermind, "mmk").await, mm_tools);

    // Unbind (fire the Mastermind): the tier drops on the very next call.
    lock(&state.workspaces).set_mastermind(&ws, None).unwrap();
    let fired = tool_names(&state, &mastermind, "mmk").await;
    assert_eq!(fired, worker_tools());

    state.sessions.kill(&mastermind).ok();
    state.sessions.kill(&worker).ok();
}

#[cfg(unix)] // its shell is an integrated bash
/// read_agent: every agent reads another AGENT in its workspace; a shell's
/// screen stays behind the leash for workers (read_terminal, linked only)
/// and open to the Mastermind; other workspaces are walled off.
#[tokio::test]
async fn read_agent_scopes_to_the_workspace_and_the_leash() {
    let state = mastermind_state().await;
    let ws = make_workspace(&state, "mm-read").await;
    let other_ws = make_workspace(&state, "mm-read-other").await;
    let worker = inject_agent(&state, "wk");
    lock(&state.session_workspaces).insert(worker.clone(), ws.clone());
    let peer = inject_agent(&state, "pk");
    lock(&state.session_workspaces).insert(peer.clone(), ws.clone());
    let mastermind = inject_agent(&state, "mmk");
    bind_as_mastermind(&state, &ws, &mastermind);

    let shell = spawn_integrated_bash(&state, "mm-read-shell").await;
    lock(&state.session_workspaces).insert(shell.clone(), ws.clone());
    let outsider = inject_agent(&state, "ok");
    lock(&state.session_workspaces).insert(outsider.clone(), other_ws.clone());

    // Type something recognizable into the shell.
    let _ = crate::exec::run_exec(
        &state,
        &shell,
        "echo only-the-mastermind-sees-this".to_string(),
        None,
        None,
    )
    .await;
    // A worker reads a peer agent, but not an unlinked shell.
    let (is_error, text) = mcp_tool_call(
        &state,
        &worker,
        "wk",
        "read_agent",
        serde_json::json!({"agent": peer}),
    )
    .await;
    assert!(!is_error, "{text}");
    let (is_error, text) = mcp_tool_call(
        &state,
        &worker,
        "wk",
        "read_agent",
        serde_json::json!({"agent": shell}),
    )
    .await;
    assert!(is_error && text.contains("read_terminal"), "{text}");
    assert!(!text.contains("only-the-mastermind-sees-this"), "{text}");
    // The Mastermind reads the whole workspace.
    let (is_error, text) = mcp_tool_call(
        &state,
        &mastermind,
        "mmk",
        "read_agent",
        serde_json::json!({"agent": shell}),
    )
    .await;
    assert!(!is_error, "{text}");
    assert!(text.contains("only-the-mastermind-sees-this"), "{text}");

    // Cross-workspace target: refused with guidance.
    let (is_error, text) = mcp_tool_call(
        &state,
        &worker,
        "wk",
        "read_agent",
        serde_json::json!({"agent": outsider}),
    )
    .await;
    assert!(is_error, "{text}");
    assert!(text.contains("workspace_agents"), "{text}");

    for sid in [worker, peer, mastermind, shell, outsider] {
        state.sessions.kill(&sid).ok();
    }
}

/// The Mastermind's message_agent carries direction: to a chat worker it is
/// an ordinary send, tagged `origin: "mastermind"` under the Mastermind
/// header; a terminal agent gets it on its next hook, never typed in; and
/// interrupt_agent still stops at the TUI wall.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mastermind_messages_carry_direction_and_never_type_into_tuis() {
    let state = mastermind_state().await;
    let ws = make_workspace(&state, "mm-msg").await;
    let mastermind = inject_agent(&state, "mmk");
    bind_as_mastermind(&state, &ws, &mastermind);

    // A scripted claude worker on the chat surface.
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(write_fake_claude("mm-msg-fake")),
        Some("9.9.9-fake"),
    );
    let (status, worker) = request(
        &state,
        Method::POST,
        "/api/v1/sessions",
        Some(serde_json::json!({"workspace_id": ws, "kind": "agent", "ui": "chat"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{worker}");
    let worker_id = worker["id"].as_str().unwrap().to_string();

    let (is_error, text) = mcp_tool_call(
        &state,
        &mastermind,
        "mmk",
        "message_agent",
        serde_json::json!({"to": worker_id, "text": "status check: report progress"}),
    )
    .await;
    assert!(!is_error, "{text}");
    assert!(text.contains("delivered"), "{text}");

    // The journal shows a user message tagged as the Mastermind's, under
    // its header — exactly what every attached UI replays.
    let journal = state.chat.journal_dir().join(format!("{worker_id}.jsonl"));
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let content = std::fs::read_to_string(&journal).unwrap_or_default();
        if content.contains("from kai")
            && content.contains("status check: report progress")
            && content.contains("\"origin\":\"mastermind\"")
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "journal never stamped the mastermind send: {content}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    // A claude terminal target hears it on its next hook — nothing typed.
    let tui = inject_silent_agent(&state, "tk");
    lock(&state.session_workspaces).insert(tui.clone(), ws.clone());
    let (is_error, text) = mcp_tool_call(
        &state,
        &mastermind,
        "mmk",
        "message_agent",
        serde_json::json!({"to": tui, "text": "do the thing"}),
    )
    .await;
    assert!(!is_error, "{text}");
    let (status, answer) = request(
        &state,
        Method::POST,
        &format!("/api/v1/agent-events/{tui}?key=tk"),
        Some(serde_json::json!({"hook_event_name": "PostToolUse", "tool_name": "Bash"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let context = answer["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap_or("");
    assert!(
        context.contains("from kai") && context.contains("do the thing"),
        "{answer}"
    );

    // interrupt_agent hits the TUI wall.
    let (is_error, text) = mcp_tool_call(
        &state,
        &mastermind,
        "mmk",
        "interrupt_agent",
        serde_json::json!({"session": tui}),
    )
    .await;
    assert!(is_error, "{text}");

    // And the Mastermind cannot message itself.
    let (is_error, text) = mcp_tool_call(
        &state,
        &mastermind,
        "mmk",
        "message_agent",
        serde_json::json!({"to": mastermind, "text": "hi me"}),
    )
    .await;
    assert!(is_error, "{text}");

    state.chat.kill(&worker_id);
    state.sessions.kill(&mastermind).ok();
    state.sessions.kill(&tui).ok();
}

/// spawn_terminal opens a real shell in the workspace; spawn_agent refuses
/// junk and spawns a scripted worker.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn spawn_tools_create_workspace_sessions() {
    let state = mastermind_state().await;
    let ws = make_workspace(&state, "mm-spawn").await;
    let mastermind = inject_agent(&state, "mmk");
    bind_as_mastermind(&state, &ws, &mastermind);

    let (is_error, text) = mcp_tool_call(
        &state,
        &mastermind,
        "mmk",
        "spawn_terminal",
        serde_json::json!({"name": "mm shell"}),
    )
    .await;
    assert!(!is_error, "{text}");
    let sid = text
        .split('[')
        .nth(1)
        .and_then(|s| s.split(']').next())
        .expect("spawned terminal id in the answer")
        .to_string();
    let row = session_entry(&state, &sid).await;
    assert_eq!(row["workspace_id"], serde_json::json!(ws));
    assert_eq!(row["kind"], "shell");

    // Bad agent / flag-shaped model are model-facing errors, not spawns.
    let (is_error, text) = mcp_tool_call(
        &state,
        &mastermind,
        "mmk",
        "spawn_agent",
        serde_json::json!({"agent": "gemini"}),
    )
    .await;
    assert!(is_error, "{text}");
    let (is_error, text) = mcp_tool_call(
        &state,
        &mastermind,
        "mmk",
        "spawn_agent",
        serde_json::json!({"agent": "claude", "model": "--oops"}),
    )
    .await;
    assert!(is_error, "{text}");

    // A scripted claude worker spawns as a NORMAL chat session (not a
    // mastermind — its row carries no flag and the binding is untouched).
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(write_fake_claude("mm-spawn-fake")),
        Some("9.9.9-fake"),
    );
    let (is_error, text) = mcp_tool_call(
        &state,
        &mastermind,
        "mmk",
        "spawn_agent",
        serde_json::json!({"agent": "claude", "name": "worker one"}),
    )
    .await;
    assert!(!is_error, "{text}");
    let wid = text
        .split('[')
        .nth(1)
        .and_then(|s| s.split(']').next())
        .expect("spawned worker id in the answer")
        .to_string();
    let row = session_entry(&state, &wid).await;
    assert_eq!(row["ui"], "chat");
    assert_eq!(row["mastermind"], serde_json::Value::Null);
    assert_eq!(
        lock(&state.workspaces)
            .get(&ws)
            .unwrap()
            .mastermind
            .unwrap()
            .session_id,
        mastermind,
        "spawn_agent must never re-bind the mastermind"
    );

    state.chat.kill(&wid);
    state.sessions.kill(&sid).ok();
    state.sessions.kill(&mastermind).ok();
}

/// One Mastermind change per workspace at a time: the routes are multi-step
/// (retire → bind → spawn, with rollback), so a second caller mid-flight gets
/// a 409 instead of racing — and the guard releases on every exit path.
#[tokio::test]
async fn mastermind_changes_are_serialized_per_workspace() {
    let state = mastermind_state().await;
    let ws = make_workspace(&state, "mm-race").await;
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(write_fake_claude("mm-race-fake")),
        Some("9.9.9-fake"),
    );

    // Simulate an in-flight change (the guard is held across the PUT body).
    assert!(lock(&state.mastermind_switching).insert(ws.clone()));
    let (status, body) = put_mastermind(
        &state,
        &ws,
        serde_json::json!({"agent":"claude","mode":"ask"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body["error"].as_str().unwrap_or("").contains("in flight"),
        "{body}"
    );
    let (status, _) = request(
        &state,
        Method::DELETE,
        &format!("/api/v1/workspaces/{ws}/mastermind"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    lock(&state.mastermind_switching).remove(&ws);

    // Released: the same PUT now proceeds (and its own guard releases —
    // a follow-up DELETE reaches the 404-no-binding arm, not a 409).
    let (status, body) = put_mastermind(
        &state,
        &ws,
        serde_json::json!({"agent":"claude","mode":"ask"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mm = body["id"].as_str().unwrap().to_string();
    let (status, _) = request(
        &state,
        Method::DELETE,
        &format!("/api/v1/workspaces/{ws}/mastermind"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    wait_session_gone(&state, &mm).await;
}

/// Workers reach the Mastermind with `message_agent` to "mastermind": no
/// Mastermind, an honest refusal; an ask-first Mastermind keeps it in its
/// inbox (never a wake) and its next hook carries it.
#[tokio::test]
async fn workers_message_the_mastermind_and_ask_mode_keeps_it_in_the_inbox() {
    let state = mastermind_state().await;
    let ws = make_workspace(&state, "tell-mm").await;
    let mm = inject_silent_agent(&state, "kmm");
    let worker = inject_agent(&state, "kw");
    lock(&state.session_workspaces).insert(worker.clone(), ws.clone());

    let (is_err, text) = mcp_tool_call(
        &state,
        &worker,
        "kw",
        "message_agent",
        serde_json::json!({"to": "mastermind", "text": "hello?"}),
    )
    .await;
    assert!(is_err && text.contains("no kai"), "{text}");

    bind_as_mastermind(&state, &ws, &mm);
    let (is_err, text) = mcp_tool_call(
        &state,
        &worker,
        "kw",
        "message_agent",
        serde_json::json!({"to": "mastermind", "text": "the loader API changed under qc/"}),
    )
    .await;
    assert!(!is_err, "{text}");
    let (_, page) = request(
        &state,
        Method::GET,
        &format!("/api/v1/workspaces/{ws}/timeline"),
        None,
    )
    .await;
    let note = &page["entries"][0]["note"];
    assert_eq!(note["to"], "mastermind");
    assert_eq!(note["from_sid"], worker.as_str());
    assert!(note.get("woke").is_none(), "not woken in ask mode: {note}");
    assert!(
        note["delivery"] == "inbox" || note["delivery"] == "next_step",
        "{note}"
    );
    let (_, comms) = request(
        &state,
        Method::GET,
        &format!("/api/v1/workspaces/{ws}/comms"),
        None,
    )
    .await;
    assert_eq!(comms["unread"][&mm], 1, "{comms}");

    // The Mastermind's next hook carries it.
    let (_, answer) = request(
        &state,
        Method::POST,
        &format!("/api/v1/agent-events/{mm}?key=kmm"),
        Some(serde_json::json!({"hook_event_name": "UserPromptSubmit", "prompt": "brief me"})),
    )
    .await;
    let context = answer["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap_or("");
    assert!(
        context.contains("to kai") && context.contains("the loader API changed"),
        "{answer}"
    );

    for sid in [mm, worker] {
        state.sessions.kill(&sid).ok();
    }
}

/// `mastermind.enabled` is the feature's one switch (default on since the
/// Mastermind became the workspace assistant): off, a bound Mastermind is retired
/// for everything agents see: no tier listed or callable, no Mastermind
/// paragraph, workers neither told of it nor able to reach it ("mastermind"
/// answers as with none bound), and a message to everyone never reaches
/// it. The binding and the wire flag stay; turning the setting on restores
/// the tier.
#[tokio::test]
async fn switched_off_a_bound_mastermind_is_retired_for_agents() {
    let state = test_state();
    let (status, body) = request(
        &state,
        Method::PUT,
        "/api/v1/settings",
        Some(serde_json::json!({"mastermind.enabled": false})),
    )
    .await;
    assert!(status.is_success(), "{status} {body}");
    let ws = make_workspace(&state, "mm-off").await;
    let mm = inject_silent_agent(&state, "kmm-off");
    let worker = inject_agent(&state, "kw-off");
    lock(&state.session_workspaces).insert(worker.clone(), ws.clone());
    bind_as_mastermind(&state, &ws, &mm);

    // No tier, listed or called.
    assert_eq!(
        tool_names(&state, &mm, "kmm-off").await,
        worker_tools()
            .into_iter()
            .filter(|t| *t != "highlight_result")
            .collect::<Vec<_>>()
    );
    let (status, out) = mcp_post(
        &state,
        &mm,
        "kmm-off",
        serde_json::json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": {"name": "workspace_status", "arguments": {}},
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        out["error"]["message"], "unknown tool: workspace_status",
        "{out}"
    );

    // No Mastermind in anyone's instructions.
    for (sid, key) in [(&mm, "kmm-off"), (&worker, "kw-off")] {
        let (_, init) = mcp_post(
            &state,
            sid,
            key,
            serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {"protocolVersion": "2025-06-18"}}),
        )
        .await;
        let text = init["result"]["instructions"].as_str().unwrap();
        assert!(
            !text.contains("belongs to kai") && !text.contains("from kai"),
            "{text}"
        );
        assert!(!text.contains("\"mastermind\""), "{text}");
    }

    // Nor in the tool descriptions, nor in the refusal for a missing `to`;
    // the schema still takes any string.
    let (_, out) = mcp_post(
        &state,
        &worker,
        "kw-off",
        serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
    )
    .await;
    for tool in out["result"]["tools"].as_array().unwrap() {
        let text = tool.to_string();
        assert!(!text.to_lowercase().contains("mastermind"), "{text}");
    }
    let (is_err, text) = mcp_tool_call(
        &state,
        &worker,
        "kw-off",
        "message_agent",
        serde_json::json!({"text": "hello?"}),
    )
    .await;
    assert!(
        is_err && text.contains("missing required argument: to"),
        "{text}"
    );
    assert!(!text.contains("mastermind"), "{text}");

    // Workers cannot reach it, by role or by id, and never see it listed.
    let (is_err, text) = mcp_tool_call(
        &state,
        &worker,
        "kw-off",
        "message_agent",
        serde_json::json!({"to": "mastermind", "text": "hello?"}),
    )
    .await;
    assert!(is_err && text.contains("no kai"), "{text}");
    let (is_err, text) = mcp_tool_call(
        &state,
        &worker,
        "kw-off",
        "message_agent",
        serde_json::json!({"to": mm, "text": "hello?"}),
    )
    .await;
    assert!(is_err, "{text}");
    let (is_err, text) = mcp_tool_call(
        &state,
        &worker,
        "kw-off",
        "workspace_agents",
        serde_json::json!({}),
    )
    .await;
    assert!(!is_err && !text.contains(mm.as_str()), "{text}");

    // A message to everyone is not delivered to it, and its next hook
    // carries nothing.
    let (is_err, text) = mcp_tool_call(
        &state,
        &worker,
        "kw-off",
        "message_agent",
        serde_json::json!({"to": "everyone", "text": "the loader API changed"}),
    )
    .await;
    assert!(!is_err, "{text}");
    let (_, comms) = request(
        &state,
        Method::GET,
        &format!("/api/v1/workspaces/{ws}/comms"),
        None,
    )
    .await;
    assert!(comms["unread"].get(&mm).is_none(), "{comms}");
    let (_, answer) = request(
        &state,
        Method::POST,
        &format!("/api/v1/agent-events/{mm}?key=kmm-off"),
        Some(serde_json::json!({"hook_event_name": "UserPromptSubmit", "prompt": "brief me"})),
    )
    .await;
    let context = answer["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap_or("");
    assert!(!context.contains("the loader API changed"), "{answer}");

    // The binding and the wire flag stay; switched on, the tier is back.
    assert_eq!(
        workspace_entry(&state, &ws).await["mastermind"]["session_id"],
        mm.as_str()
    );
    set_comms(&state, true).await;
    assert!(tool_names(&state, &mm, "kmm-off")
        .await
        .contains(&"workspace_status".to_string()));
    // And the workers' descriptions name it again.
    let (_, out) = mcp_post(
        &state,
        &worker,
        "kw-off",
        serde_json::json!({"jsonrpc": "2.0", "id": 4, "method": "tools/list"}),
    )
    .await;
    let message_agent = out["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "message_agent")
        .unwrap()
        .clone();
    assert!(
        message_agent["inputSchema"]["properties"]["to"]["description"]
            .as_str()
            .unwrap()
            .contains("\"mastermind\""),
        "{message_agent}"
    );

    for sid in [mm, worker] {
        state.sessions.kill(&sid).ok();
    }
}

/// A bound Mastermind is never respawned at boot while the Mastermind is
/// off: its ledger entry and binding wait (other chats come back as
/// usual). Switching the setting on respawns it from that entry; switching
/// it off again stops it, keeping the binding and the entry.
#[tokio::test]
async fn a_retired_mastermind_waits_unspawned_and_follows_the_setting() {
    let data = test_dir("mm-dormant");
    let state = test_state_with_data_dir(0, data);
    set_mastermind_enabled(&state, false).await;
    let ws = make_workspace(&state, "mm-dormant-ws").await;
    let root = lock(&state.workspaces).get(&ws).unwrap().root;
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(write_fake_claude("mm-dormant-fake")),
        Some("9.9.9-fake"),
    );
    lock(&state.workspaces)
        .set_mastermind(
            &ws,
            Some(crate::workspaces::MastermindCfg {
                session_id: "s-mm-dormant".to_string(),
                mode: crate::workspaces::MastermindMode::Ask,
                agent: "claude".to_string(),
            }),
        )
        .unwrap();
    let chat = |id: &str| ledger::LedgerEntry {
        id: id.to_string(),
        workspace_id: ws.clone(),
        cwd: root.clone(),
        pinned_name: None,
        cols: 120,
        rows: 40,
        theme: "dark".to_string(),
        shell: None,
        created_at: 0,
        agent: Some(ledger::LedgerAgent {
            kind: agents::AgentKind::Claude,
            resume: None,
            transcript: None,
            title: "watch the jobs".to_string(),
            ui: chimaera_agent::model::SessionUi::Chat,
            model: None,
            carryover: None,
            lineage: Default::default(),
            asleep: false,
        }),
    };
    let boot = ledger::BootLedger {
        sessions: vec![chat("s-mm-dormant"), chat("s-worker-chat")],
        links: std::collections::HashMap::new(),
        written_at: 0,
    };
    state.restored.send_replace(false);
    ledger::consume_boot(&state, boot).await;
    assert!(state.chat.get("s-worker-chat").is_some_and(|c| c.alive));
    assert!(
        !state.chat.contains("s-mm-dormant"),
        "never respawned while off"
    );
    assert_eq!(ledger::dormant_ids(&state), ["s-mm-dormant"]);
    assert_eq!(
        workspace_entry(&state, &ws).await["mastermind"]["session_id"],
        "s-mm-dormant"
    );
    assert!(
        lock(&state.recents).list(&ws).is_empty(),
        "kai never lands in Recents"
    );

    async fn wait(what: &str, done: impl Fn() -> bool) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        while !done() {
            assert!(tokio::time::Instant::now() < deadline, "{what}");
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    // On: it comes back from its entry, as the Mastermind.
    let put = |on: bool| {
        let state = state.clone();
        async move {
            let (status, body) = request(
                &state,
                Method::PUT,
                "/api/v1/settings",
                Some(serde_json::json!({"mastermind.enabled": on})),
            )
            .await;
            assert!(status.is_success(), "{status} {body}");
        }
    };
    put(true).await;
    wait("respawned when switched on", || {
        state.chat.get("s-mm-dormant").is_some_and(|c| c.alive)
    })
    .await;
    assert!(ledger::dormant_ids(&state).is_empty());

    // Off: it stops, keeps its binding, and waits again.
    put(false).await;
    wait("stopped when switched off", || {
        !state.chat.get("s-mm-dormant").is_some_and(|c| c.alive)
    })
    .await;
    wait("its identity left the live maps", || {
        !lock(&state.agents).contains_key("s-mm-dormant")
    })
    .await;
    assert_eq!(ledger::dormant_ids(&state), ["s-mm-dormant"]);
    assert_eq!(
        workspace_entry(&state, &ws).await["mastermind"]["session_id"],
        "s-mm-dormant"
    );
    assert!(lock(&state.recents).list(&ws).is_empty());
    assert!(state.chat.get("s-worker-chat").is_some_and(|c| c.alive));
    state.chat.kill("s-worker-chat");
}

/// A stand-in for every agent CLI the host could have installed, in one
/// folder put first on this test process's PATH until it drops. Each only
/// records that it ran: a test that starts one would have started the
/// developer's real CLI, signed in to their account.
struct HostAgentDecoys {
    marker: PathBuf,
    path_was: Option<std::ffi::OsString>,
}

impl HostAgentDecoys {
    fn plant() -> Self {
        let dir = test_dir("host-agents");
        let marker = dir.join("ran");
        for kind in agents::AgentKind::ALL {
            let name = kind.path_bin();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let bin = dir.join(name);
                std::fs::write(
                    &bin,
                    format!("#!/bin/sh\necho {name} >> '{}'\n", marker.display()),
                )
                .unwrap();
                std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            // A batch file: an `.exe` beside a `.shim` would read as another
            // daemon's shim folder, which the PATH search skips.
            #[cfg(windows)]
            std::fs::write(
                dir.join(format!("{name}.cmd")),
                format!("@echo {name}>> \"{}\"\r\n", marker.display()),
            )
            .unwrap();
        }
        let path_was = std::env::var_os("PATH");
        let dirs = std::iter::once(dir).chain(path_was.iter().flat_map(std::env::split_paths));
        std::env::set_var("PATH", std::env::join_paths(dirs).unwrap());
        Self { marker, path_was }
    }

    /// The decoys that ran, one name per line; empty when none did.
    fn ran(&self) -> String {
        std::fs::read_to_string(&self.marker).unwrap_or_default()
    }
}

impl Drop for HostAgentDecoys {
    fn drop(&mut self) {
        match self.path_was.take() {
            Some(path) => std::env::set_var("PATH", path),
            None => std::env::remove_var("PATH"),
        }
    }
}

/// No test reaches an agent CLI the host has installed. With a decoy of
/// every agent first on PATH: resolving any agent without a preset finds
/// nothing (a spawn's look, a refresh, a verify, a restore's warm-up), a
/// chat or terminal agent with no preset is refused, and a restore that
/// waits on its warm-up, then a Mastermind switched on, run the preset fake.
#[tokio::test]
async fn no_test_reaches_an_agent_the_host_has_installed() {
    let decoys = HostAgentDecoys::plant();

    let bare = test_state();
    for kind in agents::AgentKind::ALL {
        assert!(launcher::detect(&bare, kind, false).await.path.is_err());
        assert!(launcher::detect(&bare, kind, true).await.path.is_err());
        assert!(launcher::verify(&bare, kind).await.path.is_err());
    }
    launcher::warm_for_restore(&bare, agents::AgentKind::ALL.to_vec()).await;
    for kind in agents::AgentKind::ALL {
        assert!(launcher::detect(&bare, kind, false).await.path.is_err());
    }
    let ws = make_workspace(&bare, "host-agents-ws").await;
    for ui in ["chat", "term"] {
        let (status, body) = request(
            &bare,
            Method::POST,
            "/api/v1/sessions",
            Some(serde_json::json!({"workspace_id": ws, "kind": "agent", "ui": ui})),
        )
        .await;
        assert!(!status.is_success(), "{ui}: {status} {body}");
    }

    // The restore that started the developer's own claude: a chat that
    // respawns at boot awaits the warm-up, which looks again past the preset.
    let sid = "s-mm-host-agents";
    let (state, ws, mut boot) = bound_mastermind_boot("mm-host-agents", sid).await;
    let mut worker = boot.sessions[0].clone();
    worker.id = "s-host-agents-worker".to_string();
    boot.sessions.push(worker);
    state.restored.send_replace(false);
    ledger::consume_boot(&state, boot).await;
    assert!(state
        .chat
        .get("s-host-agents-worker")
        .is_some_and(|c| c.alive));
    set_mastermind_enabled(&state, true).await;
    wait_until("the Mastermind respawns", || settled_live(&state, sid)).await;
    assert_eq!(
        workspace_entry(&state, &ws).await["mastermind"]["session_id"],
        sid
    );
    // A decoy writes its line first thing when it starts.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    for id in [sid, "s-host-agents-worker"] {
        state.chat.kill(id);
    }
    assert_eq!(decoys.ran(), "", "a test started a host agent CLI");
}

/// A daemon over a fresh data dir whose workspace binds `sid` as its
/// Mastermind, and that Mastermind's ledger entry (a chat).
async fn bound_mastermind_boot(
    label: &str,
    sid: &str,
) -> (Arc<AppState>, String, ledger::BootLedger) {
    let state = test_state_with_data_dir(0, test_dir(label));
    // The setting defaults on; these tests start from a switched-off daemon.
    set_mastermind_enabled(&state, false).await;
    let ws = make_workspace(&state, &format!("{label}-ws")).await;
    let root = lock(&state.workspaces).get(&ws).unwrap().root;
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(write_fake_claude(&format!("{label}-fake"))),
        Some("9.9.9-fake"),
    );
    lock(&state.workspaces)
        .set_mastermind(
            &ws,
            Some(crate::workspaces::MastermindCfg {
                session_id: sid.to_string(),
                mode: crate::workspaces::MastermindMode::Ask,
                agent: "claude".to_string(),
            }),
        )
        .unwrap();
    let boot = ledger::BootLedger {
        sessions: vec![ledger::LedgerEntry {
            id: sid.to_string(),
            workspace_id: ws.clone(),
            cwd: root,
            pinned_name: None,
            cols: 120,
            rows: 40,
            theme: "dark".to_string(),
            shell: None,
            created_at: 0,
            agent: Some(ledger::LedgerAgent {
                kind: agents::AgentKind::Claude,
                resume: None,
                transcript: None,
                title: "watch the jobs".to_string(),
                ui: chimaera_agent::model::SessionUi::Chat,
                model: None,
                carryover: None,
                lineage: Default::default(),
                asleep: false,
            }),
        }],
        links: std::collections::HashMap::new(),
        written_at: 0,
    };
    (state, ws, boot)
}

async fn set_mastermind_enabled(state: &Arc<AppState>, on: bool) {
    let (status, body) = request(
        state,
        Method::PUT,
        "/api/v1/settings",
        Some(serde_json::json!({"mastermind.enabled": on})),
    )
    .await;
    assert!(status.is_success(), "{status} {body}");
}

async fn wait_until(what: &str, done: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    while !done() {
        assert!(tokio::time::Instant::now() < deadline, "{what}");
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
}

/// Settled live: the session runs, is no longer dormant, keeps its identity.
fn settled_live(state: &AppState, sid: &str) -> bool {
    state.chat.get(sid).is_some_and(|c| c.alive)
        && ledger::dormant_ids(state).is_empty()
        && lock(&state.agents).contains_key(sid)
}

/// Settled parked: the session is gone from the live maps and dormant.
fn settled_parked(state: &AppState, sid: &str) -> bool {
    !state.chat.contains(sid)
        && !lock(&state.agents).contains_key(sid)
        && ledger::dormant_ids(state) == [sid.to_string()]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claude_mcp_policy_parks_the_bound_mastermind_on_restore() {
    let id = "s-managed-mastermind";
    let (state, workspace, boot) = bound_mastermind_boot("managed-mastermind", id).await;
    set_mastermind_enabled(&state, true).await;
    let managed = state.claude_managed_mcp_path.as_ref().unwrap();
    std::fs::write(managed, r#"{"mcpServers":{}}"#).unwrap();

    state.restored.send_replace(false);
    ledger::consume_boot(&state, boot).await;
    assert!(settled_parked(&state, id));
    assert_eq!(
        workspace_entry(&state, &workspace).await["mastermind"]["session_id"],
        id
    );
}

/// Quick switches converge on the setting as it ends up, and never lose
/// the Mastermind's entry: off then on before the parked exit is handled
/// brings it back; on then off while it is still spawning parks it.
#[tokio::test]
async fn quick_mastermind_switches_converge_and_keep_the_entry() {
    let sid = "s-mm-quick";
    let (state, ws, boot) = bound_mastermind_boot("mm-quick", sid).await;
    state.restored.send_replace(false);
    ledger::consume_boot(&state, boot).await;
    assert_eq!(ledger::dormant_ids(&state), [sid]);

    // On, then off while it spawns.
    set_mastermind_enabled(&state, true).await;
    set_mastermind_enabled(&state, false).await;
    wait_until("parked after on→off", || settled_parked(&state, sid)).await;

    // On, settled; then off and straight back on, before the exit lands.
    set_mastermind_enabled(&state, true).await;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    while !settled_live(&state, sid) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "live after on: chat {:?} agents {} dormant {:?}",
            state.chat.get(sid).map(|c| c.alive),
            lock(&state.agents).contains_key(sid),
            ledger::dormant_ids(&state)
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    set_mastermind_enabled(&state, false).await;
    set_mastermind_enabled(&state, true).await;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    while !settled_live(&state, sid) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "live again after off→on: chat {:?} agents {} dormant {:?}",
            state.chat.get(sid).map(|c| c.alive),
            lock(&state.agents).contains_key(sid),
            ledger::dormant_ids(&state)
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    // Still bound, and whole after a moment more.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(settled_live(&state, sid));
    assert_eq!(
        workspace_entry(&state, &ws).await["mastermind"]["session_id"],
        sid
    );
    state.chat.kill(sid);
}

/// A switch while the boot restore is respawning a bound Mastermind ends
/// with the session parked, whichever side wins the race.
#[tokio::test]
async fn a_switch_during_restore_parks_the_mastermind() {
    let sid = "s-mm-restore";
    let (state, _ws, boot) = bound_mastermind_boot("mm-restore", sid).await;
    set_mastermind_enabled(&state, true).await;
    state.restored.send_replace(false);
    let restore = ledger::consume_boot(&state, boot);
    let flip = set_mastermind_enabled(&state, false);
    tokio::join!(restore, flip);
    wait_until("parked after a flip during restore", || {
        settled_parked(&state, sid)
    })
    .await;
}

/// A dormant entry ends with its binding: unbinding (DELETE) or re-binding
/// drops it, so the next boot never respawns it as an ordinary chat.
#[tokio::test]
async fn a_dormant_mastermind_goes_with_its_binding() {
    let sid = "s-mm-unbound";
    let (state, ws, boot) = bound_mastermind_boot("mm-unbound", sid).await;
    state.restored.send_replace(false);
    ledger::consume_boot(&state, boot.clone()).await;
    assert_eq!(ledger::dormant_ids(&state), [sid]);
    let (status, _) = request(
        &state,
        Method::DELETE,
        &format!("/api/v1/workspaces/{ws}/mastermind"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(ledger::dormant_ids(&state).is_empty());

    // Re-bound to another session: the old entry goes at the next write.
    let (state, ws, boot) = bound_mastermind_boot("mm-rebound", sid).await;
    state.restored.send_replace(false);
    ledger::consume_boot(&state, boot).await;
    assert_eq!(ledger::dormant_ids(&state), [sid]);
    lock(&state.workspaces)
        .set_mastermind(
            &ws,
            Some(crate::workspaces::MastermindCfg {
                session_id: "s-other".to_string(),
                mode: crate::workspaces::MastermindMode::Ask,
                agent: "claude".to_string(),
            }),
        )
        .unwrap();
    let (entries, _) = ledger::snapshot_for_tests(&state);
    assert!(!entries.iter().any(|e| e.id == sid), "{entries:?}");
    assert!(ledger::dormant_ids(&state).is_empty());
}

/// With the Mastermind off, appointing one is refused before anything is
/// touched (it would run hidden with nothing to park it); unbinding stays
/// open.
#[tokio::test]
async fn appointing_a_mastermind_is_refused_while_it_is_off() {
    let sid = "s-mm-refused";
    let (state, ws, boot) = bound_mastermind_boot("mm-refused", sid).await;
    state.restored.send_replace(false);
    ledger::consume_boot(&state, boot).await;
    let (status, body) = put_mastermind(
        &state,
        &ws,
        serde_json::json!({"agent": "claude", "mode": "ask"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("switched off (mastermind.enabled)"),
        "{body}"
    );
    assert_eq!(
        workspace_entry(&state, &ws).await["mastermind"]["session_id"],
        sid
    );
    assert_eq!(ledger::dormant_ids(&state), [sid]);
    assert_eq!(state.chat.list().len(), 0, "nothing spawned");
    let (status, _) = request(
        &state,
        Method::DELETE,
        &format!("/api/v1/workspaces/{ws}/mastermind"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(ledger::dormant_ids(&state).is_empty());
}

/// While a re-PUT is in flight (the binding names a successor whose spawn
/// may still fail), ledger writes keep the previous binding's dormant
/// record, so the rollback finds it; only the route that completes the
/// change drops it.
#[tokio::test]
async fn a_rebind_in_flight_keeps_the_old_dormant_record() {
    let sid = "s-mm-inflight";
    let (state, ws, boot) = bound_mastermind_boot("mm-inflight", sid).await;
    state.restored.send_replace(false);
    ledger::consume_boot(&state, boot).await;
    let rebind = |to: &str| {
        lock(&state.workspaces)
            .set_mastermind(
                &ws,
                Some(crate::workspaces::MastermindCfg {
                    session_id: to.to_string(),
                    mode: crate::workspaces::MastermindMode::Ask,
                    agent: "claude".to_string(),
                }),
            )
            .unwrap();
    };
    // The PUT's guard is held and the binding names the successor.
    lock(&state.mastermind_switching).insert(ws.clone());
    rebind("s-successor");
    let (entries, _) = ledger::snapshot_for_tests(&state);
    assert!(entries.iter().any(|e| e.id == sid), "{entries:?}");
    // The spawn failed: the binding rolls back, the record is still there.
    rebind(sid);
    lock(&state.mastermind_switching).remove(&ws);
    let (entries, _) = ledger::snapshot_for_tests(&state);
    assert!(entries.iter().any(|e| e.id == sid), "{entries:?}");
    assert_eq!(ledger::dormant_ids(&state), [sid]);
    // A change the caller completes (its guard still held) drops it.
    lock(&state.mastermind_switching).insert(ws.clone());
    rebind("s-successor");
    ledger::forget_unbound_dormant(&state, Some(&ws));
    lock(&state.mastermind_switching).remove(&ws);
    assert!(ledger::dormant_ids(&state).is_empty());
}
