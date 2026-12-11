//! Agent communication end to end (plan: docs/design/agent-communication-plan.md):
//! messages on the Timeline, carried to claude on its next hook exactly
//! once, broadcasts, the wake policy for idle chats (ask / never / always,
//! and a reply the reader asked for), the user's hand-over and wake
//! answers, the chat journal annotation, and the switch.

use super::support::*;
use crate::*;

/// Both settings at once (the settings PUT replaces the whole map).
async fn set_comms(state: &Arc<AppState>, enabled: bool, wakes: &str) {
    let (status, body) = request(
        state,
        Method::PUT,
        "/api/v1/settings",
        Some(serde_json::json!({
            "agents.communication.enabled": enabled,
            "agents.communication.wakes": wakes,
        })),
    )
    .await;
    assert!(status.is_success(), "{status} {body}");
}

/// A claude terminal agent that never writes (it reads as idle), in `ws`.
fn tui(state: &Arc<AppState>, ws: &str, key: &str) -> String {
    let sid = inject_silent_agent(state, key);
    lock(&state.session_workspaces).insert(sid.clone(), ws.to_string());
    sid
}

/// A scripted claude chat session in `ws` (idle: the fake never starts a
/// turn) and its MCP/hook key, returned once its driver's `Init` has landed.
async fn chat(state: &Arc<AppState>, ws: &str, label: &str) -> (String, String) {
    preset_agent(
        state,
        agents::AgentKind::Claude,
        Ok(write_fake_claude(label)),
        Some("9.9.9-fake"),
    );
    let (status, body) = request(
        state,
        Method::POST,
        "/api/v1/sessions",
        Some(serde_json::json!({"workspace_id": ws, "kind": "agent", "ui": "chat"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sid = body["id"].as_str().unwrap().to_string();
    // The session answers before its driver has started, and the driver's
    // `Init` corrects a `Running` record with no turn in flight to
    // `Finished` (chat.rs `apply_chat_event`). A test that marks the chat
    // working before that lands reads it as idle at a later send, so wait
    // until the `Init` has moved the record off its spawn-time `Unknown`.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let state_now = lock(&state.agents).get(&sid).map(|r| r.state);
        if state_now != Some(agent_state::AgentState::Unknown) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the fake chat's Init never landed"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    // Past the handshake's `Init`: it settles a record that says Running
    // with no turn in flight, so a state a test sets before it lands is
    // overwritten (`chat::apply_chat_event`).
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while lock(&state.agents)
            .get(&sid)
            .is_some_and(|r| r.state == agent_state::AgentState::Unknown)
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the fake's Init lands");
    let key = lock(&state.agents).get(&sid).unwrap().key.clone();
    (sid, key)
}

/// What a claude hook answered with as `additionalContext` ("" = nothing).
async fn hook(state: &Arc<AppState>, sid: &str, key: &str, event: &str) -> String {
    let (status, answer) = request(
        state,
        Method::POST,
        &format!("/api/v1/agent-events/{sid}?key={key}"),
        Some(serde_json::json!({"hook_event_name": event, "tool_name": "Bash", "prompt": "go"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    answer["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap_or("")
        .to_string()
}

async fn send(
    state: &Arc<AppState>,
    from: &str,
    key: &str,
    args: serde_json::Value,
) -> (bool, String) {
    mcp_tool_call(state, from, key, "message_agent", args).await
}

async fn comms(state: &Arc<AppState>, ws: &str) -> serde_json::Value {
    let (status, body) = request(
        state,
        Method::GET,
        &format!("/api/v1/workspaces/{ws}/comms"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

/// Waits until the chat has started `turns` turns. A woken turn's message
/// reaches the journal before its `turn_started`, so a test that marks the
/// chat idle on the message alone can see the turn start after that and
/// flip it back to working (the fake agent never ends a turn by itself).
async fn turns_started(state: &Arc<AppState>, sid: &str, turns: usize) {
    let journal = state.chat.journal_dir().join(format!("{sid}.jsonl"));
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let content = std::fs::read_to_string(&journal).unwrap_or_default();
        if content.matches("\"turn_started\"").count() >= turns {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the chat never started {turns} turn(s): {content}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// Marks a chat idle once its first turn's start has reached the record.
/// The fake never ends a turn, so every later wake joins that open turn and
/// no other `TurnStarted` comes; but that one is journaled before the event
/// pump applies it, so a record set by hand before then is set back to
/// Running, and the next message reads "it's working". Only that event
/// makes this record Running here.
async fn idle_after_its_turn_started(state: &Arc<AppState>, sid: &str) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        {
            let mut agents = lock(&state.agents);
            let record = agents.get_mut(sid).unwrap();
            if record.state == agent_state::AgentState::Running {
                record.state = agent_state::AgentState::Finished;
                return;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the woken turn never reached the record"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// Poll a chat session's journal until it holds `needle`.
async fn journal_has(state: &Arc<AppState>, sid: &str, needle: &str) -> String {
    let journal = state.chat.journal_dir().join(format!("{sid}.jsonl"));
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let content = std::fs::read_to_string(&journal).unwrap_or_default();
        if content.contains(needle) {
            return content;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "journal never got {needle:?}: {content}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

fn journal(state: &Arc<AppState>, sid: &str) -> String {
    std::fs::read_to_string(state.chat.journal_dir().join(format!("{sid}.jsonl")))
        .unwrap_or_default()
}

/// A message is a Timeline entry first, then rides the reader's next hook
/// — once, even when claude fires two hooks at once (parallel tool calls).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_reaches_a_claude_terminal_on_its_next_hook_exactly_once() {
    let data = test_dir("comms-hook-data");
    let state = test_state_with_data_dir(0, data.clone());
    let ws = make_workspace(&state, "comms-hook").await;
    let a = tui(&state, &ws, "ka");
    let b = tui(&state, &ws, "kb");

    let (is_err, text) = send(
        &state,
        &a,
        "ka",
        serde_json::json!({"to": b, "text": "the loader returns Result now"}),
    )
    .await;
    assert!(!is_err, "{text}");
    assert!(text.starts_with("Sent (#"), "{text}");
    assert_eq!(comms(&state, &ws).await["unread"][&b], 1);

    let (_, page) = request(
        &state,
        Method::GET,
        &format!("/api/v1/workspaces/{ws}/timeline"),
        None,
    )
    .await;
    let note = &page["entries"][0]["note"];
    assert_eq!(note["from_sid"], a.as_str());
    assert_eq!(note["to"], b.as_str());
    assert_eq!(note["from_agent"], "claude");
    assert!(note["delivery"].is_string(), "{note}");

    // A hook fired inside one of b's subagents is never the carrier: the
    // message waits for b's own next step.
    let (status, answer) = request(
        &state,
        Method::POST,
        &format!("/api/v1/agent-events/{b}?key=kb"),
        Some(serde_json::json!({
            "hook_event_name": "PostToolUse",
            "tool_name": "Bash",
            "agent_id": "a55d52603606673c2",
            "agent_type": "general-purpose",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(answer.get("hookSpecificOutput").is_none(), "{answer}");
    assert_eq!(comms(&state, &ws).await["unread"][&b], 1);

    let (one, two) = tokio::join!(
        hook(&state, &b, "kb", "PostToolUse"),
        hook(&state, &b, "kb", "PostToolUse"),
    );
    let carried: Vec<&String> = [&one, &two]
        .into_iter()
        .filter(|c| c.contains("the loader returns Result now"))
        .collect();
    assert_eq!(
        carried.len(),
        1,
        "exactly one hook carries it: {one:?} / {two:?}"
    );
    let context = carried[0];
    assert!(
        context.contains("> the loader returns Result now"),
        "quoted body: {context}"
    );
    assert!(
        context.contains(&format!("({a}, claude) to you")),
        "{context}"
    );
    assert_eq!(
        hook(&state, &b, "kb", "PostToolUse").await,
        "",
        "carried once"
    );
    assert!(comms(&state, &ws).await["unread"].get(&b).is_none());

    let (_, text) = mcp_tool_call(&state, &b, "kb", "read_messages", serde_json::json!({})).await;
    assert!(text.contains("No messages waiting"), "{text}");
    let (_, text) = mcp_tool_call(
        &state,
        &b,
        "kb",
        "read_messages",
        serde_json::json!({"all": true}),
    )
    .await;
    assert!(text.contains("the loader returns Result now"), "{text}");
    // The sender never hears its own message.
    assert_eq!(hook(&state, &a, "ka", "PostToolUse").await, "");

    // The read state is written beside the Timeline.
    let path = data.join("workspace");
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let found = walk_for(&path, "comms.json");
        if let Some(file) = found {
            let body = std::fs::read_to_string(file).unwrap();
            if body.contains(&b) {
                break;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "comms.json never written"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    for sid in [a, b] {
        state.sessions.kill(&sid).ok();
    }
}

fn walk_for(dir: &std::path::Path, name: &str) -> Option<std::path::PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = walk_for(&path, name) {
                return Some(found);
            }
        } else if path.file_name().is_some_and(|n| n == name) {
            return Some(path);
        }
    }
    None
}

/// workspace_agents names everyone else with an id and how a message reaches
/// them; addressing mistakes come back as words the model can act on.
#[tokio::test]
async fn workspace_agents_and_addressing() {
    let state = test_state();
    let ws = make_workspace(&state, "comms-list").await;
    let other_ws = make_workspace(&state, "comms-list-other").await;
    let a = tui(&state, &ws, "ka");
    let b = tui(&state, &ws, "kb");
    let outsider = tui(&state, &other_ws, "ko");

    let (is_err, text) =
        mcp_tool_call(&state, &a, "ka", "workspace_agents", serde_json::json!({})).await;
    assert!(!is_err, "{text}");
    assert!(text.starts_with(&format!("You are {a}")), "{text}");
    assert!(text.contains(&format!("- {b} ")), "{text}");
    assert!(
        !text.contains(&outsider),
        "other workspaces stay out: {text}"
    );
    assert!(text.contains("claude · terminal"), "{text}");

    for (args, needle) in [
        (
            serde_json::json!({"to": outsider, "text": "hi"}),
            "workspace_agents",
        ),
        (
            serde_json::json!({"to": a, "text": "hi"}),
            "that session is you",
        ),
        // The user's `@agent:` mention, passed as it was written.
        (
            serde_json::json!({"to": format!("@agent:{a}"), "text": "hi"}),
            "that session is you",
        ),
        (
            serde_json::json!({"to": b, "text": "  "}),
            "missing required argument: text",
        ),
        (
            serde_json::json!({"to": b, "text": "x".repeat(3000)}),
            "under",
        ),
        (
            serde_json::json!({"to": b, "text": "hi", "reply_to": 999}),
            "no message #999",
        ),
        (
            serde_json::json!({"to": "mastermind", "text": "hi"}),
            "no Mastermind",
        ),
        (
            serde_json::json!({"text": "hi"}),
            "missing required argument: to",
        ),
    ] {
        let (is_err, text) = send(&state, &a, "ka", args).await;
        assert!(is_err && text.contains(needle), "{needle}: {text}");
    }

    // read_agent and message_agent take the mention form of a real target.
    let mention = format!("@agent:{b}");
    let (is_err, text) = mcp_tool_call(
        &state,
        &a,
        "ka",
        "read_agent",
        serde_json::json!({"agent": mention}),
    )
    .await;
    assert!(!is_err, "{text}");
    let (is_err, text) = send(
        &state,
        &a,
        "ka",
        serde_json::json!({"to": mention, "text": "the loader API changed"}),
    )
    .await;
    assert!(!is_err, "{text}");

    for sid in [a, b, outsider] {
        state.sessions.kill(&sid).ok();
    }
}

/// "everyone" reaches every other agent's carrier, never the sender, and
/// never wakes an idle chat — even with wakes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn broadcasts_reach_everyone_but_never_wake() {
    let state = test_state();
    set_comms(&state, true, "always").await;
    let ws = make_workspace(&state, "comms-all").await;
    let a = tui(&state, &ws, "ka");
    let b = tui(&state, &ws, "kb");
    let (c, _) = chat(&state, &ws, "comms-all-fake").await;

    let (is_err, text) = send(
        &state,
        &a,
        "ka",
        serde_json::json!({"to": "everyone", "text": "I'm changing the loader API"}),
    )
    .await;
    assert!(!is_err, "{text}");
    assert!(text.contains("to everyone"), "{text}");
    assert!(hook(&state, &b, "kb", "PostToolUse")
        .await
        .contains("to everyone"));
    assert_eq!(hook(&state, &a, "ka", "PostToolUse").await, "");
    assert_eq!(comms(&state, &ws).await["unread"][&c], 1);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(
        !journal(&state, &c).contains("changing the loader API"),
        "a broadcast never starts a turn"
    );

    state.chat.kill(&c);
    for sid in [a, b] {
        state.sessions.kill(&sid).ok();
    }
}

/// An idle chat and the wake policy: "ask" puts a request in Needs you (and
/// announces it) and the user's Wake delivers; "never" leaves it for the
/// user's hand-over; a stored "auto" (the retired "Within limits") reads as
/// "always" and wakes at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_wake_policy_decides_what_an_idle_chat_gets() {
    let state = test_state();
    let ws = make_workspace(&state, "comms-wake").await;
    let a = tui(&state, &ws, "ka");
    let (c, _) = chat(&state, &ws, "comms-wake-fake").await;
    assert_eq!(comms(&state, &ws).await["wakes"], "ask", "the default");

    // Ask.
    set_comms(&state, true, "ask").await;
    let (is_err, text) = send(
        &state,
        &a,
        "ka",
        serde_json::json!({"to": c, "text": "please rerun the QC"}),
    )
    .await;
    assert!(!is_err, "{text}");
    assert!(text.contains("the user was asked"), "{text}");
    let body = comms(&state, &ws).await;
    let requests = body["wake_requests"].as_array().unwrap();
    assert_eq!(requests.len(), 1, "{body}");
    assert_eq!(requests[0]["to_sid"], c.as_str());
    assert_eq!(requests[0]["reason"], "ask");
    let wid = requests[0]["id"].as_str().unwrap().to_string();
    assert!(!journal(&state, &c).contains("please rerun the QC"));
    let announced: Vec<_> = state
        .notices
        .since(0)
        .into_iter()
        .filter(|n| n.kind == notices::NoticeKind::Wake)
        .collect();
    assert_eq!(announced.len(), 1, "the ask is announced once");
    assert_eq!(announced[0].session_id, c, "a click opens the idle agent");
    assert!(announced[0].body.contains("please rerun the QC"));
    let (status, out) = request(
        &state,
        Method::POST,
        &format!("/api/v1/workspaces/{ws}/comms/wakes/{wid}"),
        Some(serde_json::json!({"wake": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["delivered"], 1);
    let content = journal_has(&state, &c, "please rerun the QC").await;
    assert!(content.contains("\"origin\":\"agent\""), "{content}");
    let body = comms(&state, &ws).await;
    assert!(
        body["wake_requests"].as_array().unwrap().is_empty(),
        "{body}"
    );
    assert!(body["unread"].get(&c).is_none(), "{body}");

    // The fake never ends the turn the wake opened; a real one would.
    idle_after_its_turn_started(&state, &c).await;

    // Never: it waits for the user's hand-over.
    set_comms(&state, true, "never").await;
    let (_, text) = send(
        &state,
        &a,
        "ka",
        serde_json::json!({"to": c, "text": "the batch finished"}),
    )
    .await;
    assert!(text.contains("inbox"), "{text}");
    assert!(comms(&state, &ws).await["wake_requests"]
        .as_array()
        .unwrap()
        .is_empty());
    let (status, out) = request(
        &state,
        Method::POST,
        &format!("/api/v1/workspaces/{ws}/comms/deliver"),
        Some(serde_json::json!({"session": c})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    journal_has(&state, &c, "the batch finished").await;
    let (status, _) = request(
        &state,
        Method::POST,
        &format!("/api/v1/workspaces/{ws}/comms/deliver"),
        Some(serde_json::json!({"session": c})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "nothing left to hand over");

    // A stored "auto": Always, woken straight away.
    lock(&state.agents).get_mut(&c).unwrap().state = agent_state::AgentState::Finished;
    set_comms(&state, true, "auto").await;
    assert_eq!(comms(&state, &ws).await["wakes"], "always");
    let (_, text) = send(
        &state,
        &a,
        "ka",
        serde_json::json!({"to": c, "text": "figures are in figs/"}),
    )
    .await;
    assert!(text.contains("started a turn"), "{text}");
    journal_has(&state, &c, "figures are in figs/").await;

    state.chat.kill(&c);
    state.sessions.kill(&a).ok();
}

/// Loosening the policy to Always lets go of every waiting request, and
/// under Always every message wakes, the same pair back to back included:
/// no count holds a wake back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn always_wakes_every_time_and_loosening_the_policy_releases_requests() {
    let state = test_state();
    let ws = make_workspace(&state, "comms-always").await;
    let a = tui(&state, &ws, "ka");
    let (c1, _) = chat(&state, &ws, "comms-always-1").await;

    // The default asks.
    let (_, text) = send(
        &state,
        &a,
        "ka",
        serde_json::json!({"to": c1, "text": "ask-first"}),
    )
    .await;
    assert!(text.contains("the user was asked"), "{text}");
    assert_eq!(
        comms(&state, &ws).await["wake_requests"][0]["reason"],
        "ask"
    );

    // Always: the ask goes, and c1 wakes.
    set_comms(&state, true, "always").await;
    assert_eq!(comms(&state, &ws).await["wakes"], "always");
    journal_has(&state, &c1, "ask-first").await;
    turns_started(&state, &c1, 1).await;
    assert!(comms(&state, &ws).await["wake_requests"]
        .as_array()
        .unwrap()
        .is_empty());

    // Many fresh messages from one sender in a row: every one wakes.
    idle_after_its_turn_started(&state, &c1).await;
    for i in 0..6 {
        lock(&state.agents).get_mut(&c1).unwrap().state = agent_state::AgentState::Finished;
        let body = format!("again-{i}");
        let (is_err, text) = send(
            &state,
            &a,
            "ka",
            serde_json::json!({"to": c1, "text": body}),
        )
        .await;
        assert!(!is_err, "{text}");
        assert!(text.contains("started a turn"), "wake {i}: {text}");
        assert!(
            !text.contains("wrap it up"),
            "fresh messages are each their own: {text}"
        );
        journal_has(&state, &c1, &body).await;
    }

    state.chat.kill(&c1);
    state.sessions.kill(&a).ok();
}

/// A back-and-forth that keeps waking agents is never held back: from its
/// 4th wake the sender's answer says so and asks it to wrap up, the message
/// still delivered and still waking. The user stepping in starts the count
/// over.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_back_and_forth_warns_the_sender_and_still_wakes() {
    let state = test_state();
    set_comms(&state, true, "always").await;
    let ws = make_workspace(&state, "comms-warn").await;
    let a = tui(&state, &ws, "ka");
    let (c, _) = chat(&state, &ws, "comms-warn-1").await;

    let (_, text) = send(
        &state,
        &a,
        "ka",
        serde_json::json!({"to": c, "text": "round-1"}),
    )
    .await;
    assert!(text.contains("started a turn"), "{text}");
    let root = text
        .split("Sent (#")
        .nth(1)
        .and_then(|t| t.split(')').next())
        .and_then(|n| n.parse::<u64>().ok())
        .unwrap();
    journal_has(&state, &c, "round-1").await;
    turns_started(&state, &c, 1).await;
    idle_after_its_turn_started(&state, &c).await;
    for round in 2..=6 {
        lock(&state.agents).get_mut(&c).unwrap().state = agent_state::AgentState::Finished;
        let body = format!("round-{round}");
        let (is_err, text) = send(
            &state,
            &a,
            "ka",
            serde_json::json!({"to": c, "text": body, "reply_to": root}),
        )
        .await;
        assert!(!is_err, "{text}");
        assert!(text.contains("started a turn"), "round {round}: {text}");
        assert_eq!(
            text.contains(&format!(
                "This conversation has woken an agent {round} times now: wrap it up unless you \
                 have something new to add."
            )),
            round >= 4,
            "round {round}: {text}"
        );
        journal_has(&state, &c, &body).await;
    }
    assert_eq!(crate::comms::thread_wakes_for_tests(&state, &ws, root), 6);

    // The user's own prompt in a terminal agent starts the count over.
    hook(&state, &a, "ka", "UserPromptSubmit").await;
    assert_eq!(crate::comms::thread_wakes_for_tests(&state, &ws, root), 0);
    lock(&state.agents).get_mut(&c).unwrap().state = agent_state::AgentState::Finished;
    let (_, text) = send(
        &state,
        &a,
        "ka",
        serde_json::json!({"to": c, "text": "round-after", "reply_to": root}),
    )
    .await;
    assert!(text.contains("started a turn"), "{text}");
    assert!(!text.contains("wrap it up"), "{text}");

    state.chat.kill(&c);
    state.sessions.kill(&a).ok();
}

/// The pace that stays: one session posts at most 10 messages a minute, and
/// the 11th is refused with words that tell the sender what to do.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_post_window_refuses_the_eleventh_message_in_a_minute() {
    let state = test_state();
    set_comms(&state, true, "always").await;
    let ws = make_workspace(&state, "comms-pace").await;
    let a = tui(&state, &ws, "ka");
    let b = tui(&state, &ws, "kb");
    for i in 0..10 {
        let (is_err, text) = send(
            &state,
            &a,
            "ka",
            serde_json::json!({"to": b, "text": format!("note-{i}")}),
        )
        .await;
        assert!(!is_err, "message {i}: {text}");
    }
    let (is_err, text) = send(
        &state,
        &a,
        "ka",
        serde_json::json!({"to": b, "text": "one-too-many"}),
    )
    .await;
    assert!(is_err, "{text}");
    assert_eq!(text, "too many messages this minute — batch them into one");
    // Another session's window is its own.
    let (is_err, text) = send(
        &state,
        &b,
        "kb",
        serde_json::json!({"to": a, "text": "hello"}),
    )
    .await;
    assert!(!is_err, "{text}");

    for sid in [a, b] {
        state.sessions.kill(&sid).ok();
    }
}

/// A request that lands after a looser policy's sweep (a send decided under
/// the old one) is let go at once instead of waiting for the user.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_landing_after_the_sweep_is_released() {
    let state = test_state();
    let ws = make_workspace(&state, "comms-late").await;
    let a = tui(&state, &ws, "ka");
    let (c, _) = chat(&state, &ws, "comms-late-1").await;
    let (_, text) = send(
        &state,
        &a,
        "ka",
        serde_json::json!({"to": c, "text": "late-request"}),
    )
    .await;
    assert!(text.contains("the user was asked"), "{text}");
    // The policy moves without a sweep, as if the sweep ran first.
    {
        let mut settings = lock(&state.settings);
        let mut map = settings.map_cached().clone();
        map.insert(
            "agents.communication.wakes".into(),
            serde_json::json!("always"),
        );
        settings.put(map).unwrap();
    }
    crate::comms::reask_for_tests(&state, &ws);
    journal_has(&state, &c, "late-request").await;
    assert!(comms(&state, &ws).await["wake_requests"]
        .as_array()
        .unwrap()
        .is_empty());

    state.chat.kill(&c);
    state.sessions.kill(&a).ok();
}

/// The user stepping in starts the conversations' wake counts over: a
/// prompt the user sends (a chat's socket, a terminal's own hook) or a
/// Wake, while a chat's own hook (it fires for a wake as well) doesn't.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_user_stepping_in_starts_the_wake_count_over() {
    let state = test_state();
    set_comms(&state, true, "always").await;
    let ws = make_workspace(&state, "comms-stepped").await;
    let a = tui(&state, &ws, "ka");
    let (c1, _) = chat(&state, &ws, "comms-stepped-1").await;
    let (_, text) = send(
        &state,
        &a,
        "ka",
        serde_json::json!({"to": c1, "text": "counted"}),
    )
    .await;
    assert!(text.contains("started a turn"), "{text}");
    let root = text
        .split("Sent (#")
        .nth(1)
        .and_then(|t| t.split(')').next())
        .and_then(|n| n.parse::<u64>().ok())
        .unwrap();
    journal_has(&state, &c1, "counted").await;
    turns_started(&state, &c1, 1).await;
    assert_eq!(crate::comms::thread_wakes_for_tests(&state, &ws, root), 1);

    // A chat's own UserPromptSubmit also fires for a wake: it never counts.
    let key = lock(&state.agents).get(&c1).unwrap().key.clone();
    hook(&state, &c1, &key, "UserPromptSubmit").await;
    assert_eq!(crate::comms::thread_wakes_for_tests(&state, &ws, root), 1);

    // The user's own prompt in a chat (its socket's send) does.
    {
        use futures::SinkExt;
        use tokio_tungstenite::tungstenite::Message as WsMessage;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let router = app(state.clone());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let (mut socket, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws/chat/{c1}"))
            .await
            .unwrap();
        socket
            .send(WsMessage::text(
                serde_json::json!({"type": "auth", "token": "test-token", "last_seq": 0})
                    .to_string(),
            ))
            .await
            .unwrap();
        socket
            .send(WsMessage::text(
                serde_json::json!({"type": "send", "blocks": [{"type": "text", "text": "carry on"}]})
                    .to_string(),
            ))
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        while crate::comms::thread_wakes_for_tests(&state, &ws, root) != 0 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the chat prompt didn't count"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        server.abort();
    }

    state.chat.kill(&c1);
    state.sessions.kill(&a).ok();
}

/// A reply to a question the reader asked (`expect_reply`) wakes it even
/// when the policy asks first.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reply_the_asker_wanted_wakes_it_without_asking() {
    let state = test_state();
    set_comms(&state, true, "ask").await;
    let ws = make_workspace(&state, "comms-reply").await;
    let b = tui(&state, &ws, "kb");
    let (c, ck) = chat(&state, &ws, "comms-reply-fake").await;

    let (is_err, text) = send(
        &state,
        &c,
        &ck,
        serde_json::json!({"to": b, "text": "which column holds the batch id?", "expect_reply": true}),
    )
    .await;
    assert!(!is_err, "{text}");
    assert!(text.contains("reply_to"), "{text}");
    let asked = text
        .split("Sent (#")
        .nth(1)
        .and_then(|t| t.split(')').next())
        .and_then(|n| n.parse::<u64>().ok())
        .unwrap();
    let context = hook(&state, &b, "kb", "PostToolUse").await;
    assert!(context.contains("They asked for a reply"), "{context}");

    let (is_err, text) = send(
        &state,
        &b,
        "kb",
        serde_json::json!({"to": c, "text": "it's `batch_id`", "reply_to": asked}),
    )
    .await;
    assert!(!is_err, "{text}");
    assert!(text.contains("started a turn"), "{text}");
    let content = journal_has(&state, &c, "batch_id").await;
    assert!(content.contains(&format!("re #{asked}")), "{content}");
    assert!(
        content.contains("it answers a question you asked"),
        "{content}"
    );
    assert!(comms(&state, &ws).await["wake_requests"]
        .as_array()
        .unwrap()
        .is_empty());

    // A follow-up question right away: its answer wakes the asker again.
    lock(&state.agents).get_mut(&c).unwrap().state = agent_state::AgentState::Finished;
    let (is_err, text) = send(
        &state,
        &c,
        &ck,
        serde_json::json!({"to": b, "text": "and the value column?", "expect_reply": true}),
    )
    .await;
    assert!(!is_err, "{text}");
    let again = text
        .split("Sent (#")
        .nth(1)
        .and_then(|t| t.split(')').next())
        .and_then(|n| n.parse::<u64>().ok())
        .unwrap();
    assert!(hook(&state, &b, "kb", "PostToolUse")
        .await
        .contains("and the value column?"));
    let (is_err, text) = send(
        &state,
        &b,
        "kb",
        serde_json::json!({"to": c, "text": "it's `value_col`", "reply_to": again}),
    )
    .await;
    assert!(!is_err, "{text}");
    assert!(text.contains("started a turn"), "{text}");
    journal_has(&state, &c, "value_col").await;

    state.chat.kill(&c);
    state.sessions.kill(&b).ok();
}

/// A working claude chat hears a message on its next hook — and its
/// transcript shows it (a journaled `agent_message`). A turn that ends
/// with a message still unread meets the wake policy then.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_working_chat_hears_it_at_its_next_step_and_its_transcript_shows_it() {
    let state = test_state();
    set_comms(&state, true, "always").await;
    let ws = make_workspace(&state, "comms-busy").await;
    let a = tui(&state, &ws, "ka");
    let (c, ck) = chat(&state, &ws, "comms-busy-fake").await;
    lock(&state.agents).get_mut(&c).unwrap().state = agent_state::AgentState::Running;

    let (_, text) = send(
        &state,
        &a,
        "ka",
        serde_json::json!({"to": c, "text": "heads-up: qc/ moved"}),
    )
    .await;
    assert!(text.contains("next step"), "{text}");
    let context = hook(&state, &c, &ck, "PostToolUse").await;
    assert!(context.contains("heads-up: qc/ moved"), "{context}");
    let content = journal_has(&state, &c, "\"type\":\"agent_message\"").await;
    assert!(content.contains("heads-up: qc/ moved"), "{content}");

    // Still working, a second message; then the turn ends before any hook.
    let b = tui(&state, &ws, "kb");
    let (_, text) = send(
        &state,
        &b,
        "kb",
        serde_json::json!({"to": c, "text": "and the tests are green"}),
    )
    .await;
    assert!(text.contains("next step"), "{text}");
    lock(&state.agents).get_mut(&c).unwrap().state = agent_state::AgentState::Finished;
    crate::comms::on_chat_event(
        &state,
        &c,
        &chimaera_agent::model::AgentEvent::TurnCompleted {
            turn_id: "t1".into(),
            usage: Default::default(),
        },
    );
    let content = journal_has(&state, &c, "and the tests are green").await;
    assert!(content.contains("when your turn ended"), "{content}");

    state.chat.kill(&c);
    for sid in [a, b] {
        state.sessions.kill(&sid).ok();
    }
}

/// Pass 44: a claude terminal blocked on a foreground subagent has no next
/// step until it returns, and nothing can free it. The sender and the roster
/// say so; the parent's own PostToolUse for that call is the carrier, never
/// the subagent's hooks.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_terminal_waiting_on_a_subagent_is_named_and_reads_when_it_returns() {
    let state = test_state();
    set_comms(&state, true, "ask").await;
    let ws = make_workspace(&state, "comms-subagent").await;
    let a = tui(&state, &ws, "ka");
    let b = tui(&state, &ws, "kb");
    let post = |payload: serde_json::Value| {
        let state = state.clone();
        let b = b.clone();
        async move {
            let (status, answer) = request(
                &state,
                Method::POST,
                &format!("/api/v1/agent-events/{b}?key=kb"),
                Some(payload),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{answer}");
            answer["hookSpecificOutput"]["additionalContext"]
                .as_str()
                .unwrap_or("")
                .to_string()
        }
    };
    post(serde_json::json!({"hook_event_name": "UserPromptSubmit", "prompt": "audit"})).await;
    post(serde_json::json!({
        "hook_event_name": "PreToolUse", "tool_name": "Agent", "tool_use_id": "tu-agent",
        "tool_input": {"description": "audit the loader", "prompt": "…"},
    }))
    .await;
    assert_eq!(
        lock(&state.agents).get(&b).unwrap().state,
        agent_state::AgentState::Running
    );

    let (_, roster) =
        mcp_tool_call(&state, &a, "ka", "workspace_agents", serde_json::json!({})).await;
    assert!(
        roster.contains("working: waiting on a subagent for under a minute (audit the loader)"),
        "{roster}"
    );
    assert!(
        roster.contains("reads messages when its subagent returns"),
        "{roster}"
    );
    let (is_err, text) = send(
        &state,
        &a,
        "ka",
        serde_json::json!({"to": b, "text": "is target/ still in use?"}),
    )
    .await;
    assert!(!is_err, "{text}");
    assert!(
        text.contains("waiting on a subagent") && text.contains("when that subagent returns"),
        "{text}"
    );

    // The subagent's own calls never carry it.
    let inside = post(serde_json::json!({
        "hook_event_name": "PostToolUse", "tool_name": "Bash", "tool_use_id": "tu-sub",
        "agent_id": "a55d52603606673c2", "agent_type": "general-purpose",
    }))
    .await;
    assert_eq!(inside, "");
    // The Agent call returning is the parent's next step.
    let back = post(serde_json::json!({
        "hook_event_name": "PostToolUse", "tool_name": "Agent", "tool_use_id": "tu-agent",
    }))
    .await;
    assert!(back.contains("is target/ still in use?"), "{back}");
    assert!(lock(&state.agents).get(&b).unwrap().main_calls.is_empty());
    for sid in [a, b] {
        state.sessions.kill(&sid).ok();
    }
}

/// `message_agent` waits for a "now" delivery to be read: the settle (here
/// the hook carrier's `finish`) must wake that wait at once, not let it run
/// to its 8 s limit.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_settle_wakes_a_sender_waiting_for_the_read() {
    let state = test_state();
    set_comms(&state, true, "ask").await;
    let ws = make_workspace(&state, "comms-read-wait").await;
    let a = tui(&state, &ws, "ka");
    let b = tui(&state, &ws, "kb");
    let (_, text) = send(
        &state,
        &a,
        "ka",
        serde_json::json!({"to": b, "text": "ping"}),
    )
    .await;
    let seq: u64 = text
        .strip_prefix("Sent (#")
        .and_then(|rest| rest.split(')').next())
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("{text}"));
    let reader = crate::comms::reader(&state, &b).expect("b reads");
    let limit = std::time::Duration::from_secs(8);
    let waiter = {
        let state = state.clone();
        let reader = reader.clone();
        tokio::spawn(async move {
            let started = std::time::Instant::now();
            let read = crate::comms::read_within(&state, &reader, seq, limit).await;
            (read, started.elapsed())
        })
    };
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let carried = hook(&state, &b, "kb", "PostToolUse").await;
    assert!(carried.contains("ping"), "{carried}");
    let (read, took) = waiter.await.unwrap();
    assert!(read, "the hook settled it");
    assert!(
        took < std::time::Duration::from_secs(2),
        "woke after {took:?}"
    );
    // Already settled: no wait at all.
    let started = std::time::Instant::now();
    assert!(crate::comms::read_within(&state, &reader, seq, limit).await);
    assert!(started.elapsed() < std::time::Duration::from_millis(500));
    for sid in [a, b] {
        state.sessions.kill(&sid).ok();
    }
}

/// Replaces a chat's controls with an ACP driver's: `send_if_running` only
/// when it takes a prompt into its running turn (`agy acp`, PROTOCOL.md
/// Pass 62). Waits until the session's info has folded them.
async fn acp_controls(state: &Arc<AppState>, sid: &str, steers: bool) {
    let mut commands: Vec<String> = ["send", "permission", "interrupt", "send_after_turn"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    if steers {
        commands.push("send_if_running".into());
    }
    state
        .chat
        .annotate(
            sid,
            chimaera_agent::model::AgentEvent::Capabilities {
                capabilities: chimaera_agent::capabilities::ChatCapabilities {
                    commands,
                    ..Default::default()
                },
            },
        )
        .unwrap();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while state.chat.get(sid).unwrap().steers_running != steers {
        assert!(
            tokio::time::Instant::now() < deadline,
            "controls not folded"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// A busy `agy acp` chat lists `send_if_running`: another agent's message
/// is steered into its running turn, as into a codex chat's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_busy_agy_chat_that_steers_reads_messages_at_its_next_step() {
    let state = test_state();
    set_comms(&state, true, "ask").await;
    let ws = make_workspace(&state, "comms-agy-steer").await;
    let a = tui(&state, &ws, "ka");
    let (c, _) = chat(&state, &ws, "comms-agy-fake").await;
    acp_controls(&state, &c, true).await;
    {
        let mut agents = lock(&state.agents);
        let record = agents.get_mut(&c).unwrap();
        record.kind = agents::AgentKind::Antigravity;
        record.state = agent_state::AgentState::Running;
    }
    let (failed, text) = send(
        &state,
        &a,
        "ka",
        serde_json::json!({"to":c,"text":"steered-agy-message"}),
    )
    .await;
    assert!(!failed, "{text}");
    assert!(text.contains("next step"), "{text}");
    assert!(comms(&state, &ws).await["wake_requests"]
        .as_array()
        .unwrap()
        .is_empty());
    state.chat.kill(&c);
    state.sessions.kill(&a).ok();
}

/// ACP chats that take no input mid-turn cannot be steered. Their direct
/// messages must still meet the wake policy at turn end, without being lost
/// or asking more than once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn busy_acp_messages_reach_the_wake_policy_after_the_turn() {
    for kind in [agents::AgentKind::Antigravity, agents::AgentKind::Grok] {
        let state = test_state();
        set_comms(&state, true, "ask").await;
        let ws = make_workspace(&state, "comms-acp-busy").await;
        let a = tui(&state, &ws, "ka");
        // The fake supplies a live chat transport; an ACP driver without
        // mid-turn input (Grok, the standalone agy server) lists no
        // `send_if_running`, so the fake is given that driver's controls.
        let (c, _) = chat(&state, &ws, "comms-acp-fake").await;
        acp_controls(&state, &c, false).await;
        {
            let mut agents = lock(&state.agents);
            let record = agents.get_mut(&c).unwrap();
            record.kind = kind;
            record.state = agent_state::AgentState::Running;
        }
        let (failed, text) = send(
            &state,
            &a,
            "ka",
            serde_json::json!({"to":c,"text":"queued-acp-message"}),
        )
        .await;
        assert!(!failed, "{text}");
        assert!(!text.contains("next step"), "{text}");
        assert!(comms(&state, &ws).await["wake_requests"]
            .as_array()
            .unwrap()
            .is_empty());
        lock(&state.agents).get_mut(&c).unwrap().state = agent_state::AgentState::Finished;
        crate::comms::on_chat_event(
            &state,
            &c,
            &chimaera_agent::model::AgentEvent::TurnCompleted {
                turn_id: "t".into(),
                usage: Default::default(),
            },
        );
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let body = comms(&state, &ws).await;
            if !body["wake_requests"].as_array().unwrap().is_empty() {
                assert_eq!(body["wake_requests"].as_array().unwrap().len(), 1);
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "queued message was stranded: {body}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(
            !journal(&state, &c).contains("queued-acp-message"),
            "Ask must not start a turn"
        );
        state.chat.kill(&c);
        state.sessions.kill(&a).ok();
    }
}

/// Switched off: nothing is offered, carried, sent or woken — and what was
/// waiting is still there when it comes back.
#[tokio::test]
async fn switched_off_nothing_moves() {
    let state = test_state();
    let ws = make_workspace(&state, "comms-off").await;
    let a = tui(&state, &ws, "ka");
    let b = tui(&state, &ws, "kb");
    let (is_err, _) = send(
        &state,
        &a,
        "ka",
        serde_json::json!({"to": b, "text": "before the switch"}),
    )
    .await;
    assert!(!is_err);

    set_comms(&state, false, "ask").await;
    assert_eq!(hook(&state, &b, "kb", "PostToolUse").await, "");
    let (is_err, text) = send(
        &state,
        &a,
        "ka",
        serde_json::json!({"to": b, "text": "during"}),
    )
    .await;
    assert!(is_err && text.contains("Settings → Agents"), "{text}");
    let body = comms(&state, &ws).await;
    assert_eq!(body["enabled"], false);
    assert!(body["unread"].as_object().unwrap().is_empty());

    set_comms(&state, true, "ask").await;
    assert!(hook(&state, &b, "kb", "PostToolUse")
        .await
        .contains("before the switch"));

    for sid in [a, b] {
        state.sessions.kill(&sid).ok();
    }
}

/// Only a message that reached a working chat and went unread meets the
/// wake policy at its turn end — once. A broadcast never wakes it, and a
/// message the user left in the inbox isn't asked about again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_end_decides_only_what_missed_the_turn_and_only_once() {
    let state = test_state();
    set_comms(&state, true, "always").await;
    let ws = make_workspace(&state, "comms-turn-end").await;
    let a = tui(&state, &ws, "ka");
    let (c, _) = chat(&state, &ws, "comms-turn-end-fake").await;
    let turn_end = |state: &Arc<AppState>| {
        lock(&state.agents).get_mut(&c).unwrap().state = agent_state::AgentState::Finished;
        crate::comms::on_chat_event(
            state,
            &c,
            &chimaera_agent::model::AgentEvent::TurnCompleted {
                turn_id: "t".into(),
                usage: Default::default(),
            },
        );
    };

    // A broadcast while C works, still unread at its turn end: no wake.
    lock(&state.agents).get_mut(&c).unwrap().state = agent_state::AgentState::Running;
    let (is_err, _) = send(
        &state,
        &a,
        "ka",
        serde_json::json!({"to": "everyone", "text": "broadcast-only"}),
    )
    .await;
    assert!(!is_err);
    turn_end(&state);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        !journal(&state, &c).contains("broadcast-only"),
        "a broadcast woke it"
    );

    // Ask: a direct message while it works → at the turn end, one request;
    // the user leaves it in the inbox; the next turn end asks nothing.
    set_comms(&state, true, "ask").await;
    lock(&state.agents).get_mut(&c).unwrap().state = agent_state::AgentState::Running;
    let (_, text) = send(
        &state,
        &a,
        "ka",
        serde_json::json!({"to": c, "text": "left-in-inbox"}),
    )
    .await;
    assert!(text.contains("next step"), "{text}");
    turn_end(&state);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    let wid = loop {
        let body = comms(&state, &ws).await;
        if let Some(r) = body["wake_requests"].as_array().unwrap().first() {
            break r["id"].as_str().unwrap().to_string();
        }
        assert!(tokio::time::Instant::now() < deadline, "no request: {body}");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    let (status, _) = request(
        &state,
        Method::POST,
        &format!("/api/v1/workspaces/{ws}/comms/wakes/{wid}"),
        Some(serde_json::json!({"wake": false})),
    )
    .await;
    assert!(status.is_success());
    lock(&state.agents).get_mut(&c).unwrap().state = agent_state::AgentState::Running;
    turn_end(&state);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let body = comms(&state, &ws).await;
    assert!(
        body["wake_requests"].as_array().unwrap().is_empty(),
        "asked again: {body}"
    );
    assert_eq!(
        body["unread"][&c], 2,
        "both still wait in its inbox: {body}"
    );
    assert!(!journal(&state, &c).contains("left-in-inbox"));

    state.chat.kill(&c);
    state.sessions.kill(&a).ok();
}

/// read_messages is bounded: 20 at most per call, oldest first, and only
/// what it shows is marked read.
#[tokio::test]
async fn read_messages_is_bounded_and_settles_only_what_it_shows() {
    let state = test_state();
    let ws = make_workspace(&state, "comms-read-cap").await;
    let b = tui(&state, &ws, "kb");
    // 25 senders (the post window is per sender, 10 a minute).
    let mut senders = Vec::new();
    for i in 0..25 {
        let key = format!("ks{i}");
        let sid = tui(&state, &ws, &key);
        let (is_err, text) = send(
            &state,
            &sid,
            &key,
            serde_json::json!({"to": b, "text": format!("note number {i}")}),
        )
        .await;
        assert!(!is_err, "{text}");
        senders.push(sid);
    }
    let (_, first) = mcp_tool_call(&state, &b, "kb", "read_messages", serde_json::json!({})).await;
    assert!(first.contains("note number 0\n"), "oldest first: {first}");
    assert!(!first.contains("note number 24"), "{first}");
    assert!(first.contains("5 more unread"), "{first}");
    let (_, second) = mcp_tool_call(&state, &b, "kb", "read_messages", serde_json::json!({})).await;
    assert!(second.contains("note number 24"), "{second}");
    assert!(!second.contains("note number 0\n"), "{second}");
    let (_, third) = mcp_tool_call(&state, &b, "kb", "read_messages", serde_json::json!({})).await;
    assert!(third.contains("No messages waiting"), "{third}");
    for sid in senders.into_iter().chain([b]) {
        state.sessions.kill(&sid).ok();
    }
}
