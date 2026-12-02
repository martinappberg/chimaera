use super::support::*;

#[tokio::test]
async fn mcp_handshake_auth_and_tool_listing() {
    let state = test_state();
    let id = inject_agent(&state, "mk");

    // Wrong key is a 403; unknown agent a 404.
    let init = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion": "2025-06-18"},
    });
    let (status, _) = mcp_post(&state, &id, "wrong", init.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = mcp_post(&state, "s-00000000", "mk", init.clone()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Initialize echoes the protocol version and carries instructions.
    let (status, out) = mcp_post(&state, &id, "mk", init).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(out["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(out["result"]["serverInfo"]["name"], "chimaera");
    assert!(out["result"]["instructions"]
        .as_str()
        .unwrap()
        .contains("@term:"));
    // A terminal session has no plan card to draw: no paragraph asks for one.
    let text = out["result"]["instructions"].as_str().unwrap();
    assert!(!text.contains("Plan card:"), "{text}");

    // Notifications (no id) are 202-acknowledged.
    let (status, _) = mcp_post(
        &state,
        &id,
        "mk",
        serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);

    // tools/list names the three linked-terminal tools, the two document
    // tools, notify, highlight_result, open_browser, the agent browser's sixteen, and agent
    // communication's four — and no update_plan for a terminal session.
    let (status, out) = mcp_post(
        &state,
        &id,
        "mk",
        serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let names: Vec<&str> = out["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        vec![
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
            "workspace_agents",
            "read_agent",
            "message_agent",
            "read_messages",
        ]
    );

    // MCP annotations: the read-only tools say so (claude 2.1.307+ retries a
    // call cut off by a closed connection only for read-only or idempotent
    // tools); read_messages settles what it shows, so it must never be
    // retried; a command run in a terminal carries the defaults.
    let annotations = |name: &str| {
        out["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .map(|t| t["annotations"].clone())
            .unwrap()
    };
    for name in [
        "list_terminals",
        "read_terminal",
        "document_guide",
        "check_document",
        "workspace_agents",
        "read_agent",
    ] {
        assert_eq!(
            annotations(name),
            serde_json::json!({"readOnlyHint": true}),
            "{name}"
        );
    }
    assert_eq!(
        annotations("read_messages"),
        serde_json::json!({"readOnlyHint": false, "destructiveHint": false, "idempotentHint": false})
    );
    for name in ["run_in_terminal", "notify", "open_browser", "message_agent"] {
        assert!(annotations(name).is_null(), "{name}");
    }

    state.sessions.kill(&id).ok();
}

/// Every tool an ask-mode Mastermind may call unprompted is read-only, save
/// read_messages (it settles the messages it shows).
#[test]
fn the_mastermind_read_tools_are_annotated_read_only() {
    for name in crate::mcp::MASTERMIND_READ_TOOLS {
        assert_eq!(
            crate::mcp::READ_ONLY_TOOLS.contains(&name),
            name != "read_messages",
            "{name}"
        );
    }
}

#[cfg(unix)]
/// The full agent-side story over MCP: unlinked -> helpful error;
/// linked -> list, exec (by display name), and journal read all work
/// and stay scoped.
#[tokio::test]
async fn mcp_tools_scoped_to_links_and_exec_round_trip() {
    let state = test_state();
    let agent = inject_agent(&state, "mk");
    let shell = spawn_integrated_bash(&state, "mcp-shell").await;

    // Unlinked: every tool refuses with linking guidance.
    let (is_error, text) = mcp_tool_call(
        &state,
        &agent,
        "mk",
        "run_in_terminal",
        serde_json::json!({"terminal": shell, "command": "echo hi"}),
    )
    .await;
    assert!(is_error, "{text}");
    assert!(text.contains("no terminals are linked"), "{text}");

    // Link, then exec by session id.
    let (status, _) = request(
        &state,
        Method::PUT,
        "/api/v1/links",
        Some(serde_json::json!({"terminal_id": shell, "agent_id": agent})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (is_error, text) = mcp_tool_call(
        &state,
        &agent,
        "mk",
        "run_in_terminal",
        serde_json::json!({"terminal": shell, "command": "echo mcp-ran && false"}),
    )
    .await;
    assert!(!is_error, "{text}");
    assert!(text.starts_with("exit 1"), "{text}");
    assert!(text.contains("integrated mode"), "{text}");
    assert!(text.contains("mcp-ran"), "{text}");

    // list_terminals shows the linked shell with its last command.
    let (is_error, text) = mcp_tool_call(
        &state,
        &agent,
        "mk",
        "list_terminals",
        serde_json::json!({}),
    )
    .await;
    assert!(!is_error, "{text}");
    assert!(text.contains(&shell), "{text}");
    assert!(text.contains("echo mcp-ran && false"), "{text}");

    // read_terminal returns the journal with agent attribution upstream.
    let (is_error, text) = mcp_tool_call(
        &state,
        &agent,
        "mk",
        "read_terminal",
        serde_json::json!({"terminal": shell, "commands": 3}),
    )
    .await;
    assert!(!is_error, "{text}");
    assert!(text.contains("phase: ready"), "{text}");
    assert!(text.contains("echo mcp-ran && false"), "{text}");
    assert!(text.contains("exit 1"), "{text}");

    // Screen mode reads the visible grid.
    let (is_error, text) = mcp_tool_call(
        &state,
        &agent,
        "mk",
        "read_terminal",
        serde_json::json!({"terminal": shell, "screen": true}),
    )
    .await;
    assert!(!is_error, "{text}");
    assert!(text.contains("mcp-ran"), "{text}");

    // A second, unlinked shell stays out of reach — scope is the links.
    let other = spawn_integrated_bash(&state, "mcp-other").await;
    let (is_error, text) = mcp_tool_call(
        &state,
        &agent,
        "mk",
        "run_in_terminal",
        serde_json::json!({"terminal": other, "command": "echo nope"}),
    )
    .await;
    assert!(is_error, "{text}");

    state.sessions.kill(&agent).ok();
    state.sessions.kill(&shell).ok();
    state.sessions.kill(&other).ok();
}

#[cfg(unix)]
/// `update_plan` draws the plan card: a chat session's call journals one
/// `plan` level-set (1-based ids, the three statuses), a malformed call is
/// refused with the reason, and a terminal session (no chat journal) is told
/// to keep its plan in the reply instead.
#[tokio::test]
async fn update_plan_journals_a_plan_level_set_for_chats_only() {
    let state = test_state();
    let root = test_dir("mcp-plan-ws");
    let (status, ws) = request(
        &state,
        Method::POST,
        "/api/v1/workspaces",
        Some(serde_json::json!({"root": root.to_string_lossy()})),
    )
    .await;
    assert!(status.is_success(), "{ws}");
    let ws = ws["id"].as_str().unwrap().to_string();
    preset_agent(
        &state,
        crate::agents::AgentKind::Claude,
        Ok(write_fake_claude("mcp-plan-fake")),
        Some("9.9.9-fake"),
    );
    let (status, body) = request(
        &state,
        Method::POST,
        "/api/v1/sessions",
        Some(serde_json::json!({"workspace_id": ws, "kind": "agent", "ui": "chat"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sid = body["id"].as_str().unwrap().to_string();
    let key = crate::lock(&state.agents).get(&sid).unwrap().key.clone();

    // A Claude chat is the one session offered the tool, and asked for the
    // card in its words.
    let (status, out) = mcp_post(
        &state,
        &sid,
        &key,
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-06-18"}}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let text = out["result"]["instructions"].as_str().unwrap();
    assert!(
        text.contains("Plan card:")
            && text.contains("update_plan TOOL from the chimaera MCP server"),
        "{text}"
    );
    let (_, out) = mcp_post(
        &state,
        &sid,
        &key,
        serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
    )
    .await;
    assert!(
        out["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "update_plan"),
        "{out}"
    );

    let (is_error, text) = mcp_tool_call(
        &state,
        &sid,
        &key,
        "update_plan",
        serde_json::json!({"items": [
            {"content": "Read the config", "status": "completed"},
            {"content": "Run the tests", "status": "in_progress"},
            {"content": "Write the report", "status": "pending"},
        ]}),
    )
    .await;
    assert!(!is_error, "{text}");
    assert_eq!(text, "Now: Run the tests · 2 left");
    let journal = state.chat.journal_dir().join(format!("{sid}.jsonl"));
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    let plan = loop {
        let content = std::fs::read_to_string(&journal).unwrap_or_default();
        if let Some(line) = content.lines().find(|l| l.contains("\"type\":\"plan\"")) {
            break serde_json::from_str::<serde_json::Value>(line).unwrap();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no plan event: {content}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    let entries = plan["ev"]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0]["status"], "done");
    assert_eq!(entries[1]["status"], "in_progress");
    assert_eq!(entries[1]["content"], "Run the tests");
    assert_eq!(entries[2]["status"], "todo");
    assert_eq!(entries[2]["id"], "3");

    // A compaction (the SessionStart command hook, source `compact`) hands
    // the plan back as context; a start, a resume, a clear or a subagent's
    // hook does not.
    let hook = |payload: serde_json::Value| {
        let (state, sid, key) = (state.clone(), sid.clone(), key.clone());
        async move {
            let (status, out) = request(
                &state,
                Method::POST,
                &format!("/api/v1/agent-events/{sid}?key={key}"),
                Some(payload),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{out}");
            out["hookSpecificOutput"]["additionalContext"]
                .as_str()
                .unwrap_or("")
                .to_string()
        }
    };
    let compact = serde_json::json!({"hook_event_name": "SessionStart", "source": "compact"});
    let note = hook(compact.clone()).await;
    assert!(
        note.starts_with("Plan card (your context was just compacted")
            && note.contains("1. completed: Read the config\n2. in_progress: Run the tests\n")
            && note.contains("ToolSearch select:mcp__chimaera__update_plan"),
        "{note}"
    );
    for payload in [
        serde_json::json!({"hook_event_name": "SessionStart", "source": "startup"}),
        serde_json::json!({"hook_event_name": "SessionStart", "source": "resume"}),
        serde_json::json!({"hook_event_name": "SessionStart", "source": "clear"}),
        serde_json::json!({"hook_event_name": "SessionStart", "source": "compact",
            "agent_id": "sub-1", "agent_type": "Explore"}),
    ] {
        assert_eq!(hook(payload.clone()).await, "", "{payload}");
    }

    // `advance` steps that plan on and journals the new level-set.
    let (is_error, text) = mcp_tool_call(
        &state,
        &sid,
        &key,
        "update_plan",
        serde_json::json!({"advance": true}),
    )
    .await;
    assert!(!is_error, "{text}");
    assert_eq!(text, "Now: Write the report · 1 left");
    let (is_error, text) = mcp_tool_call(
        &state,
        &sid,
        &key,
        "update_plan",
        serde_json::json!({"advance": true}),
    )
    .await;
    assert_eq!((is_error, text.as_str()), (false, "All 3 steps done."));
    // A finished plan is nothing to hand back.
    assert_eq!(hook(compact.clone()).await, "");
    let (is_error, text) = mcp_tool_call(
        &state,
        &sid,
        &key,
        "update_plan",
        serde_json::json!({"advance": true}),
    )
    .await;
    assert!(is_error && text.contains("nothing to advance"), "{text}");

    // Malformed: refused with the reason, nothing journaled.
    for (args, hint) in [
        (serde_json::json!({}), "needs `items`"),
        (
            serde_json::json!({"advance": true, "items": [{"content": "x", "status": "pending"}]}),
            "not both",
        ),
        (serde_json::json!({"items": []}), "1 to 32 steps"),
        (
            serde_json::json!({"items": [{"content": "x", "status": "soon"}]}),
            "status",
        ),
        (
            serde_json::json!({"items": [{"content": "  ", "status": "pending"}]}),
            "no content",
        ),
    ] {
        let (is_error, text) = mcp_tool_call(&state, &sid, &key, "update_plan", args).await;
        assert!(is_error && text.contains(hint), "{text}");
    }
    state.sessions.kill(&sid).ok();

    // A terminal agent (hook key, no chat journal): told, not pretended.
    let tui = inject_agent(&state, "plan-key");
    let (is_error, text) = mcp_tool_call(
        &state,
        &tui,
        "plan-key",
        "update_plan",
        serde_json::json!({"items": [{"content": "a", "status": "pending"}]}),
    )
    .await;
    assert!(is_error && text.contains("terminal session"), "{text}");
}

/// The `open_items` lines in a chat's journal, once there are `want` of them.
#[cfg(unix)]
async fn open_items_events(
    state: &Arc<crate::AppState>,
    sid: &str,
    want: usize,
) -> Vec<serde_json::Value> {
    let journal = state.chat.journal_dir().join(format!("{sid}.jsonl"));
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let content = std::fs::read_to_string(&journal).unwrap_or_default();
        let lines: Vec<serde_json::Value> = content
            .lines()
            .filter(|l| l.contains("\"type\":\"open_items\""))
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        if lines.len() >= want {
            return lines;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{} open_items events, wanted {want}: {content}",
            lines.len()
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// The chat's roster row from GET /sessions.
#[cfg(unix)]
async fn roster_row(state: &Arc<crate::AppState>, sid: &str) -> serde_json::Value {
    let (status, list) = request(state, Method::GET, "/api/v1/sessions", None).await;
    assert_eq!(status, StatusCode::OK);
    list.as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == sid)
        .cloned()
        .unwrap_or_else(|| panic!("{sid} not in {list}"))
}

/// `open_items` journals the chat's whole list as one `open_items` event,
/// stamps it (an id keeps `raised_ms`; `updated_ms` moves only with its
/// text), journals nothing for an unchanged call, refuses an item that does
/// not explain itself, clears on [], is absent and refused with the setting
/// off, refuses a terminal session, and the roster row carries the items
/// and the plan brief until the chat exits.
// Its chat runs on `write_fake_claude`, an sh stand-in: Unix-only.
#[cfg(unix)]
#[tokio::test]
async fn open_items_journals_a_stamped_level_set_for_chats_only() {
    let state = test_state();
    let root = test_dir("mcp-open-items-ws");
    let (status, ws) = request(
        &state,
        Method::POST,
        "/api/v1/workspaces",
        Some(serde_json::json!({"root": root.to_string_lossy()})),
    )
    .await;
    assert!(status.is_success(), "{ws}");
    let ws = ws["id"].as_str().unwrap().to_string();
    preset_agent(
        &state,
        crate::agents::AgentKind::Claude,
        Ok(write_fake_claude("mcp-open-items-fake")),
        Some("9.9.9-fake"),
    );
    let (status, body) = request(
        &state,
        Method::POST,
        "/api/v1/sessions",
        Some(serde_json::json!({"workspace_id": ws, "kind": "agent", "ui": "chat"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sid = body["id"].as_str().unwrap().to_string();
    let key = crate::lock(&state.agents).get(&sid).unwrap().key.clone();

    // Offered, pre-allowed, annotated idempotent, and named in the
    // instructions.
    let (_, out) = mcp_post(
        &state,
        &sid,
        &key,
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-06-18"}}),
    )
    .await;
    let text = out["result"]["instructions"].as_str().unwrap();
    assert!(text.contains("open_items"), "{text}");
    let (_, out) = mcp_post(
        &state,
        &sid,
        &key,
        serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
    )
    .await;
    let tool = out["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "open_items")
        .cloned()
        .unwrap_or_else(|| panic!("no open_items: {out}"));
    assert_eq!(
        tool["annotations"],
        serde_json::json!({"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true})
    );
    assert_eq!(tool["inputSchema"]["properties"]["items"]["maxItems"], 10);
    assert!(crate::mcp::ALWAYS_ALLOWED_TOOLS.contains(&"open_items"));

    let item = |id: &str, pick: &str| {
        serde_json::json!({
            "id": id,
            "question": format!("Which {id}?"),
            "why": "  It decides what the figures show.  ",
            "pick": pick,
            "because": "It is the usual choice here.",
        })
    };

    // First call: one item, raised = updated, text trimmed.
    let (is_error, text) = mcp_tool_call(
        &state,
        &sid,
        &key,
        "open_items",
        serde_json::json!({"items": [item("a", "Harmony")]}),
    )
    .await;
    assert!(!is_error, "{text}");
    assert!(text.contains("1 new"), "{text}");
    let first = open_items_events(&state, &sid, 1).await;
    let a0 = first[0]["ev"]["items"][0].clone();
    assert_eq!(first[0]["ev"]["type"], "open_items");
    assert_eq!(a0["why"], "It decides what the figures show.");
    assert!(a0.get("options").is_none(), "{a0}");
    assert_eq!(a0["raised_ms"], a0["updated_ms"]);
    let a_raised = a0["raised_ms"].as_u64().unwrap();

    // Second call: `a` unchanged keeps both stamps, `b` is new.
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let mut b = item("b", "200");
    b["options"] = serde_json::json!([
        "100",
        {"name": "500", "note": "A higher floor drops more cells."},
    ]);
    let (is_error, text) = mcp_tool_call(
        &state,
        &sid,
        &key,
        "open_items",
        serde_json::json!({"items": [item("a", "Harmony"), b.clone()]}),
    )
    .await;
    assert!(!is_error && text.contains("1 new"), "{text}");
    let second = open_items_events(&state, &sid, 2).await;
    let items = &second[1]["ev"]["items"];
    assert_eq!(items[0], a0, "an unchanged item keeps its stamps");
    let b_raised = items[1]["raised_ms"].as_u64().unwrap();
    assert!(b_raised > a_raised);
    assert_eq!(
        items[1]["options"],
        serde_json::json!([
            {"name": "100"},
            {"name": "500", "note": "A higher floor drops more cells."},
        ])
    );

    // Third call: `a`'s pick changes, so only its `updated_ms` moves.
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let (is_error, text) = mcp_tool_call(
        &state,
        &sid,
        &key,
        "open_items",
        serde_json::json!({"items": [item("a", "scVI"), b.clone()]}),
    )
    .await;
    assert!(!is_error && text.contains("1 updated"), "{text}");
    let third = open_items_events(&state, &sid, 3).await;
    let items = &third[2]["ev"]["items"];
    assert_eq!(items[0]["raised_ms"].as_u64().unwrap(), a_raised);
    assert!(items[0]["updated_ms"].as_u64().unwrap() > b_raised);
    assert_eq!(items[1]["raised_ms"].as_u64().unwrap(), b_raised);
    assert_eq!(items[1]["updated_ms"].as_u64().unwrap(), b_raised);

    // The same list again journals nothing.
    let (is_error, text) = mcp_tool_call(
        &state,
        &sid,
        &key,
        "open_items",
        serde_json::json!({"items": [item("a", "scVI"), b.clone()]}),
    )
    .await;
    assert!(!is_error && text.contains("Nothing changed"), "{text}");

    // Refused with the reason, nothing journaled.
    let long = "x".repeat(121);
    let mut missing = item("c", "p");
    missing.as_object_mut().unwrap().remove("pick");
    let mut too_long = item("c", "p");
    too_long["question"] = serde_json::json!(long);
    let mut blank = item("c", "p");
    blank["question"] = serde_json::json!("   ");
    let mut the_pick = item("c", "p");
    the_pick["options"] = serde_json::json!(["P"]);
    let mut extra = item("c", "p");
    extra["note"] = serde_json::json!("x");
    let six: Vec<_> = (0..6).map(|i| item(&format!("i{i}"), "p")).collect();
    for (args, hint) in [
        (serde_json::json!({}), "needs `items`"),
        (serde_json::json!({"items": [missing]}), "needs `pick`"),
        (serde_json::json!({"items": [blank]}), "needs `question`"),
        (
            serde_json::json!({"items": [the_pick]}),
            "item 1, option 1 (`P`) is the pick itself",
        ),
        (
            serde_json::json!({"items": [too_long]}),
            "`question` is 121 characters",
        ),
        (
            serde_json::json!({"items": [extra]}),
            "unknown field `note`",
        ),
        (
            serde_json::json!({"items": [item("d", "p"), item("d", "q")]}),
            "share the id",
        ),
        (serde_json::json!({"items": six}), "drop the one"),
    ] {
        let (is_error, text) = mcp_tool_call(&state, &sid, &key, "open_items", args).await;
        assert!(is_error && text.contains(hint), "{hint}: {text}");
    }

    // The row carries the items and, after a plan, its brief.
    let (is_error, text) = mcp_tool_call(
        &state,
        &sid,
        &key,
        "update_plan",
        serde_json::json!({"items": [
            {"content": "Load", "status": "completed"},
            {"content": "Fit", "status": "in_progress"},
        ]}),
    )
    .await;
    assert!(!is_error, "{text}");
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    let row = loop {
        let row = roster_row(&state, &sid).await;
        if !row["plan"].is_null() {
            break row;
        }
        assert!(tokio::time::Instant::now() < deadline, "{row}");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    assert_eq!(
        row["plan"],
        serde_json::json!({"done": 1, "total": 2, "current": "Fit", "steps": [
            {"text": "Load", "status": "done"},
            {"text": "Fit", "status": "in_progress"},
        ]})
    );
    assert_eq!(row["open_items"].as_array().unwrap().len(), 2);
    assert_eq!(row["open_items"][0]["pick"], "scVI");
    open_items_events(&state, &sid, 3).await;
    let journal = state.chat.journal_dir().join(format!("{sid}.jsonl"));
    let count = std::fs::read_to_string(&journal)
        .unwrap()
        .matches("\"type\":\"open_items\"")
        .count();
    assert_eq!(count, 3, "unchanged and refused calls journal nothing");

    // Deciding `a` itself: it leaves the list and is recorded as settled,
    // with its own raised stamp.
    let decided_a = serde_json::json!({"id": "a", "question": "Which a?", "pick": "scVI",
        "because": "It mixed the batches best.", "state": "decided"});
    let (is_error, text) = mcp_tool_call(
        &state,
        &sid,
        &key,
        "open_items",
        serde_json::json!({"items": [b.clone(), decided_a.clone()]}),
    )
    .await;
    assert!(!is_error && text.contains("1 decided"), "{text}");
    // Agents restate whole lists, and a client may retry: the same decision
    // sent again records nothing.
    let (is_error, text) = mcp_tool_call(
        &state,
        &sid,
        &key,
        "open_items",
        serde_json::json!({"items": [b.clone(), decided_a]}),
    )
    .await;
    assert!(!is_error && text.starts_with("Nothing changed"), "{text}");
    // More items than the two caps together are refused before parsing.
    let many: Vec<_> = (0..11)
        .map(|i| {
            serde_json::json!({"id": format!("m{i}"), "question": "Q?", "pick": "p",
            "state": "decided"})
        })
        .collect();
    let (is_error, text) = mcp_tool_call(
        &state,
        &sid,
        &key,
        "open_items",
        serde_json::json!({"items": many}),
    )
    .await;
    assert!(is_error && text.contains("got 11"), "{text}");
    let settled = open_items_events(&state, &sid, 4).await;
    let ev = &settled[3]["ev"];
    assert_eq!(ev["items"].as_array().unwrap().len(), 1);
    assert_eq!(ev["items"][0]["id"], "b");
    assert_eq!(
        ev["closed"],
        serde_json::json!([{"id": "a", "question": "Which a?", "pick": "scVI",
            "because": "It mixed the batches best.", "decided": true, "raised_ms": a_raised}])
    );
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    while state.chat.get(&sid).unwrap().open_items.len() != 1 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    // [] clears the list: `b` closes, not decided.
    let (is_error, text) = mcp_tool_call(
        &state,
        &sid,
        &key,
        "open_items",
        serde_json::json!({"items": []}),
    )
    .await;
    assert!(
        !is_error && text.contains("No open items left (1 closed)"),
        "{text}"
    );
    let cleared = open_items_events(&state, &sid, 5).await;
    assert_eq!(cleared[4]["ev"]["items"], serde_json::json!([]));
    assert_eq!(cleared[4]["ev"]["closed"][0]["id"], "b");
    assert_eq!(cleared[4]["ev"]["closed"][0]["decided"], false);
    assert_eq!(cleared[4]["ev"]["closed"][0]["options"][1]["name"], "500");
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    while !state.chat.get(&sid).unwrap().open_items.is_empty() {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    // The setting off: absent from tools/list, refused on call.
    let (status, body) = request(
        &state,
        Method::PUT,
        "/api/v1/settings",
        Some(serde_json::json!({"agents.openItems.enabled": false})),
    )
    .await;
    assert!(status.is_success(), "{status} {body}");
    let (_, out) = mcp_post(
        &state,
        &sid,
        &key,
        serde_json::json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}),
    )
    .await;
    assert!(
        !out["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "open_items"),
        "{out}"
    );
    let (is_error, text) = mcp_tool_call(
        &state,
        &sid,
        &key,
        "open_items",
        serde_json::json!({"items": [item("a", "p")]}),
    )
    .await;
    assert!(is_error && text.contains("switched off"), "{text}");
    let (status, body) = request(
        &state,
        Method::PUT,
        "/api/v1/settings",
        Some(serde_json::json!({})),
    )
    .await;
    assert!(status.is_success(), "{status} {body}");

    // The row loses both when the chat exits.
    let (is_error, text) = mcp_tool_call(
        &state,
        &sid,
        &key,
        "open_items",
        serde_json::json!({"items": [item("a", "p")]}),
    )
    .await;
    assert!(!is_error, "{text}");
    open_items_events(&state, &sid, 6).await;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    while state.chat.get(&sid).unwrap().open_items.len() != 1 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(state.chat.kill(&sid));
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    // Until the dead entry shows it (or the exit path removes the entry).
    while let Some(info) = state.chat.get(&sid) {
        if !info.alive {
            assert!(info.open_items.is_empty() && info.plan.is_none());
            let row = crate::chat::chat_session_json(&info, None, None, false);
            assert!(
                row["open_items"].is_null() && row["plan"].is_null(),
                "{row}"
            );
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    // A terminal agent (hook key, no chat journal) is told, not pretended,
    // and is never offered the tool.
    let tui = inject_agent(&state, "open-items-key");
    let (is_error, text) = mcp_tool_call(
        &state,
        &tui,
        "open-items-key",
        "open_items",
        serde_json::json!({"items": [item("a", "p")]}),
    )
    .await;
    assert!(is_error && text.contains("terminal session"), "{text}");
    state.sessions.kill(&tui).ok();
}

/// `highlight_result`: offered to every session, pre-allowed, checked as an
/// output is (a viewable file under the workspace or the session's folder,
/// outside hidden folders, not through a symlink or a `../` out of both),
/// written as a `highlight` Timeline entry; a repeat of the newest is a
/// no-op, the bound Mastermind gets none, and a session a handful an hour.
#[tokio::test]
async fn highlight_result_names_one_checked_file_on_the_timeline() {
    let state = test_state();
    let root = test_dir("mcp-highlight-ws");
    std::fs::create_dir_all(root.join("figs")).unwrap();
    std::fs::create_dir_all(root.join(".venv")).unwrap();
    std::fs::write(root.join("figs/plot.png"), b"png").unwrap();
    std::fs::write(root.join("figs/other.png"), b"png").unwrap();
    std::fs::write(root.join("a.py"), b"print(1)").unwrap();
    std::fs::write(root.join(".venv/x.png"), b"png").unwrap();
    let elsewhere = test_dir("mcp-highlight-elsewhere");
    std::fs::write(elsewhere.join("far.png"), b"png").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(elsewhere.join("far.png"), root.join("figs/leak.png")).unwrap();
    let (status, ws) = request(
        &state,
        Method::POST,
        "/api/v1/workspaces",
        Some(serde_json::json!({"root": root.to_string_lossy()})),
    )
    .await;
    assert!(status.is_success(), "{ws}");
    let ws = ws["id"].as_str().unwrap().to_string();
    let sid = inject_agent(&state, "hl-key");
    crate::lock(&state.session_workspaces).insert(sid.clone(), ws.clone());

    let (_, out) = mcp_post(
        &state,
        &sid,
        "hl-key",
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
    )
    .await;
    let tool = out["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "highlight_result")
        .cloned()
        .unwrap_or_else(|| panic!("no highlight_result: {out}"));
    assert_eq!(
        tool["annotations"],
        serde_json::json!({"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true})
    );
    assert!(crate::mcp::ALWAYS_ALLOWED_TOOLS.contains(&"highlight_result"));
    // Permission, never an instruction: the opening says nothing of it.
    let (_, out) = mcp_post(
        &state,
        &sid,
        "hl-key",
        serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "initialize",
            "params": {"protocolVersion": "2025-06-18"}}),
    )
    .await;
    let text = out["result"]["instructions"].as_str().unwrap();
    assert!(!text.contains("highlight"), "{text}");

    let abs = |rel: &str| root.join(rel).to_string_lossy().into_owned();
    let call = |path: String, caption: &str| {
        let state = state.clone();
        let sid = sid.clone();
        let caption = caption.to_string();
        async move {
            mcp_tool_call(
                &state,
                &sid,
                "hl-key",
                "highlight_result",
                serde_json::json!({"path": path, "caption": caption}),
            )
            .await
        }
    };
    let refusals = [
        (abs("a.py"), "Fit", "isn't a file a person views"),
        (abs(".venv/x.png"), "Fit", "isn't in this workspace's files"),
        (abs("figs/missing.png"), "Fit", "no file at"),
        (
            elsewhere.join("far.png").to_string_lossy().into_owned(),
            "Fit",
            "isn't in this workspace's files",
        ),
        (abs("figs/plot.png"), "plot.png", "caption"),
        (abs("figs/plot.png"), "   ", "caption"),
    ];
    // A relative path that climbs out of the session's folder (`../`), and
    // (unix) a symlink inside the workspace whose file lies outside it.
    let cwd = crate::mcp::session_cwd(&state, &sid).unwrap();
    assert!(!elsewhere.starts_with(&cwd) && !elsewhere.starts_with(&root));
    let climb = format!(
        "../{}/far.png",
        elsewhere.file_name().unwrap().to_string_lossy()
    );
    assert!(
        cwd.join(&climb).exists(),
        "the escape must name a real file"
    );
    let mut refusals = refusals.to_vec();
    refusals.push((climb, "Fit", "isn't in this workspace's files"));
    #[cfg(unix)]
    refusals.push((
        abs("figs/leak.png"),
        "Fit",
        "isn't in this workspace's files",
    ));
    for (path, caption, said) in refusals {
        let (is_error, text) = call(path.clone(), caption).await;
        assert!(is_error && text.contains(said), "{path}: {text}");
    }
    let highlights = |state: &Arc<crate::AppState>| {
        let state = state.clone();
        let ws = ws.clone();
        async move {
            state
                .timeline
                .in_memory(&ws)
                .await
                .into_iter()
                .filter(|e| e.kind == crate::timeline::Kind::Highlight)
                .collect::<Vec<_>>()
        }
    };
    assert!(highlights(&state).await.is_empty());

    let (is_error, text) = call(abs("figs/plot.png"), "  Loss falls\nafter warm-up ").await;
    assert!(!is_error, "{text}");
    let got = highlights(&state).await;
    assert_eq!(got.len(), 1);
    let h = got[0].highlight.clone().unwrap();
    assert_eq!(h.path, "figs/plot.png");
    assert_eq!(h.caption.as_deref(), Some("Loss falls after warm-up"));
    assert_eq!(got[0].title.as_deref(), Some("Loss falls after warm-up"));
    assert_eq!(got[0].sid.as_deref(), Some(sid.as_str()));
    let wire = serde_json::to_value(&*got[0]).unwrap();
    assert_eq!(wire["kind"], "highlight");
    assert_eq!(
        wire["highlight"],
        serde_json::json!({"path": "figs/plot.png", "caption": "Loss falls after warm-up"})
    );

    // The same again appends nothing, and never claims it is showing (the
    // user may have removed it, which the daemon can't see).
    let (is_error, text) = call(abs("figs/../figs/plot.png"), "Loss falls after warm-up").await;
    assert!(
        !is_error && text.starts_with("Nothing changed") && text.contains("stays removed"),
        "{text}"
    );
    assert_eq!(highlights(&state).await.len(), 1);

    // The workspace's bound Mastermind is neither offered the tool nor let
    // through, whatever the setting.
    let mm = inject_agent(&state, "hl-mm");
    crate::lock(&state.session_workspaces).insert(mm.clone(), ws.clone());
    crate::lock(&state.workspaces)
        .set_mastermind(
            &ws,
            Some(crate::workspaces::MastermindCfg {
                session_id: mm.clone(),
                mode: crate::workspaces::MastermindMode::Ask,
                agent: "claude".to_string(),
            }),
        )
        .unwrap();
    let (_, out) = mcp_post(
        &state,
        &mm,
        "hl-mm",
        serde_json::json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}),
    )
    .await;
    assert!(
        !out["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "highlight_result"),
        "{out}"
    );
    let (is_error, text) = mcp_tool_call(
        &state,
        &mm,
        "hl-mm",
        "highlight_result",
        serde_json::json!({"path": abs("figs/other.png"), "caption": "Mine"}),
    )
    .await;
    assert!(is_error && text.contains("Mastermind"), "{text}");
    assert_eq!(highlights(&state).await.len(), 1);
    state.sessions.kill(&mm).ok();

    // A handful an hour: five more, then a refusal.
    for i in 0..5 {
        let (is_error, text) = call(abs("figs/other.png"), &format!("Take {i}")).await;
        assert!(!is_error, "{text}");
    }
    let (is_error, text) = call(abs("figs/plot.png"), "One more").await;
    assert!(is_error && text.contains("last hour"), "{text}");
    assert_eq!(highlights(&state).await.len(), 6);
    state.sessions.kill(&sid).ok();
}
