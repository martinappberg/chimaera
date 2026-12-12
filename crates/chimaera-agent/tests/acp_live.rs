//! Explicitly opt-in ACP verification. The binaries come from official releases;
//! each test uses a throwaway workspace and the user's existing agent login.
use chimaera_agent::{
    acp::{
        is_agy_standalone_server, AcpAdapter, ANTIGRAVITY, ANTIGRAVITY_CLI, CURSOR, GROK,
        SESSION_ALLOW_OPTION,
    },
    driver::SpawnSpec,
    journal::SeqEvent,
    model::{
        AgentCommand, AgentEvent, ContentBlock, PermissionOptionKind, ToolContent, ToolKind,
        ToolStatus, UserMessageState,
    },
    ChatManager,
};
use std::{path::PathBuf, sync::Arc, time::Duration};

async fn exercise(adapter: AcpAdapter, env: &str, args: &[&str]) {
    let bin = std::env::var(env).expect("set the ACP test executable path");
    // As the daemon does: Cursor's Windows launcher starts as its node.
    chimaera_agent::cursor_launcher::install();
    let dir = tempfile::tempdir().unwrap();
    let manager = Arc::new(ChatManager::new(
        dir.path().join("journal"),
        Box::new(|_, _| {}),
        Box::new(|_, _| {}),
    ));
    let argv: Vec<_> = std::iter::once(bin)
        .chain(args.iter().map(|s| s.to_string()))
        .collect();
    let mut spec = SpawnSpec::new("acp", argv.clone(), dir.path().to_path_buf());
    spec.handshake_timeout = Duration::from_secs(60);
    spec.portable_context = Some("Historical conversation copied from another agent: the user asked to remember the word copper. This is context only; wait for the next user message.".into());
    manager.spawn(&adapter, spec).unwrap();
    let mut rx = tokio::task::block_in_place(|| manager.attach("acp", 0))
        .unwrap()
        .live;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(150);
    loop {
        let e = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .unwrap()
            .unwrap();
        match &e.ev {
            AgentEvent::Capabilities { .. } => break,
            AgentEvent::Error {
                message,
                fatal: true,
                ..
            } => panic!("startup: {message}"),
            _ => {}
        }
    }
    // Opening a fork must not synthesize a user turn or spend tokens.
    let quiet = tokio::time::Instant::now() + Duration::from_millis(400);
    while let Ok(Ok(e)) = tokio::time::timeout_at(quiet, rx.recv()).await {
        assert!(!matches!(
            &e.ev,
            AgentEvent::TurnStarted { .. } | AgentEvent::UserMessage { .. }
        ));
    }
    let mut last_seq = 0;
    for prompt in [
        "What word did I ask you to remember in the prior conversation? Reply with only that word. Do not use tools.",
        "What word did I ask you to remember? Reply with only that word. Do not use tools.",
    ] {
        manager
            .command(
                "acp",
                AgentCommand::Send {
                    blocks: vec![ContentBlock::Text {
                        text: prompt.into(),
                    }],
                },
            )
            .await
            .unwrap();
        let mut reply = String::new();
        loop {
            let e = tokio::time::timeout_at(deadline, rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(e.seq > last_seq);
            last_seq = e.seq;
            match &e.ev {
                AgentEvent::MessageChunk { text, .. } => reply.push_str(text),
                AgentEvent::TurnCompleted { .. } => break,
                AgentEvent::TurnAborted { reason, .. }
                | AgentEvent::Error {
                    message: reason,
                    fatal: true, sign_in: false,
                } => panic!("turn: {reason}"),
                _ => {}
            }
        }
        assert!(reply.to_lowercase().contains("copper"), "{reply}");
    }
    let native = manager.get("acp").unwrap().native_session_id.unwrap();
    let replay = tokio::task::block_in_place(|| manager.attach("acp", 0)).unwrap();
    assert!(replay
        .replay
        .iter()
        .any(|e| matches!(&e.ev, AgentEvent::MessageChunk { .. })));
    assert!(
        tokio::task::block_in_place(|| manager.attach("acp", last_seq))
            .unwrap()
            .replay
            .is_empty()
    );
    manager.kill("acp");
    while manager.get("acp").unwrap().alive {
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(tokio::time::Instant::now() < deadline);
    }
    manager.remove("acp");
    let mut spec = SpawnSpec::new("acp", argv, PathBuf::from(dir.path()));
    spec.pinned_native_id = Some(native.clone());
    spec.handshake_timeout = Duration::from_secs(60);
    manager.spawn(&adapter, spec).unwrap();
    let mut rx = tokio::task::block_in_place(|| manager.attach("acp", last_seq))
        .unwrap()
        .live;
    loop {
        let e = tokio::time::timeout(Duration::from_secs(90), rx.recv())
            .await
            .unwrap()
            .unwrap();
        match &e.ev {
            AgentEvent::Init {
                native_session_id, ..
            } => {
                assert_eq!(native_session_id, &native);
                break;
            }
            AgentEvent::Error {
                message,
                fatal: true,
                ..
            } => panic!("resume: {message}"),
            _ => {}
        }
    }
    manager.command("acp",AgentCommand::Send{blocks:vec![ContentBlock::Text{text:"What word did I ask you to remember? Reply with only that word. Do not use tools.".into()}]}).await.unwrap();
    let mut reply = String::new();
    loop {
        let e = tokio::time::timeout(Duration::from_secs(90), rx.recv())
            .await
            .unwrap()
            .unwrap();
        match &e.ev {
            AgentEvent::MessageChunk { text, .. } => reply.push_str(text),
            AgentEvent::TurnCompleted { .. } => break,
            AgentEvent::TurnAborted { reason, .. } => panic!("resume turn: {reason}"),
            _ => {}
        }
    }
    assert!(
        reply.to_lowercase().contains("copper"),
        "resume lost context: {reply}"
    );
    exercise_controls(&manager, &mut rx, dir.path(), adapter).await;
    exercise_shell_output(&manager, &mut rx).await;
    if adapter.kind == ANTIGRAVITY.kind {
        exercise_combined_model_id(&manager, &mut rx).await;
    }
    if adapter.elicitation {
        exercise_question(&manager, &mut rx).await;
    }
    if adapter.steers {
        exercise_steer(&manager, &mut rx, false).await;
    }
    if adapter.kind == GROK.kind {
        exercise_grok_always_approve(&manager, &mut rx, adapter.interjects).await;
    }
    manager.kill("acp");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while manager.get("acp").unwrap().alive {
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(tokio::time::Instant::now() < deadline);
    }
}

/// A finished shell call draws its output whichever field the agent puts it
/// in: Grok's `content`, agy's `rawOutput.combinedOutput`, Cursor's
/// `rawOutput.stdout` (Pass 61).
async fn exercise_shell_output(
    manager: &ChatManager,
    rx: &mut tokio::sync::broadcast::Receiver<Arc<SeqEvent>>,
) {
    send(
        manager,
        "Use your shell tool to run exactly: echo chimaera-shell-marker . Do not delegate. Then reply with only done.",
    )
    .await;
    let output = loop {
        let e = until(rx, |e| {
            matches!(
                e,
                AgentEvent::PermissionRequest { .. }
                    | AgentEvent::ToolCallUpdate {
                        status: ToolStatus::Completed,
                        content: Some(ToolContent::Output { .. }),
                        ..
                    }
                    | AgentEvent::TurnCompleted { .. }
                    | AgentEvent::TurnAborted { .. }
            )
        })
        .await;
        match e {
            AgentEvent::PermissionRequest {
                request_id,
                options,
                ..
            } => {
                let option_id = options
                    .iter()
                    .find(|o| o.kind == PermissionOptionKind::AllowOnce)
                    .unwrap()
                    .id
                    .clone();
                manager
                    .command(
                        "acp",
                        AgentCommand::Permission {
                            request_id,
                            option_id,
                            feedback: None,
                            destination: None,
                        },
                    )
                    .await
                    .unwrap();
            }
            AgentEvent::ToolCallUpdate {
                content: Some(ToolContent::Output { text, .. }),
                ..
            } if text.contains("chimaera-shell-marker") => break text,
            AgentEvent::ToolCallUpdate { .. } => {}
            other => panic!("the shell call drew no output: {other:?}"),
        }
    };
    assert!(output.contains("chimaera-shell-marker"), "{output}");
    until(rx, |e| {
        matches!(
            e,
            AgentEvent::TurnCompleted { .. } | AgentEvent::TurnAborted { .. }
        )
    })
    .await;
}

/// `agy acp` asks with `elicitation/create`: a question card, its tool row
/// hidden, the answer mapped back to the option's const (Pass 62).
async fn exercise_question(
    manager: &ChatManager,
    rx: &mut tokio::sync::broadcast::Receiver<Arc<SeqEvent>>,
) {
    send(
        manager,
        "Use your ask_question tool exactly once to ask \"Pick a codename\" with the options Alpha and Beta. After my answer, reply with only the option I chose.",
    )
    .await;
    let asked = until(rx, |e| {
        matches!(
            e,
            AgentEvent::QuestionRequest { .. }
                | AgentEvent::ToolCall { .. }
                | AgentEvent::TurnCompleted { .. }
                | AgentEvent::TurnAborted { .. }
        ) && !matches!(e, AgentEvent::ToolCall { title, .. } if !title.contains("ask_question"))
    })
    .await;
    let AgentEvent::QuestionRequest {
        request_id,
        questions,
        ..
    } = asked
    else {
        panic!("expected a question card, got {asked:?}");
    };
    let question = &questions[0];
    assert!(
        question.options.iter().any(|o| o.label == "Beta"),
        "{question:?}"
    );
    manager
        .command(
            "acp",
            AgentCommand::Answer {
                request_id,
                answers: [(question.id.clone(), vec!["Beta".to_string()])].into(),
            },
        )
        .await
        .unwrap();
    let mut reply = String::new();
    loop {
        match until(rx, |e| {
            matches!(
                e,
                AgentEvent::MessageChunk { .. }
                    | AgentEvent::TurnCompleted { .. }
                    | AgentEvent::TurnAborted { .. }
            )
        })
        .await
        {
            AgentEvent::MessageChunk { text, .. } => reply.push_str(&text),
            AgentEvent::TurnCompleted { .. } => break,
            other => panic!("question turn: {other:?}"),
        }
    }
    assert!(reply.to_lowercase().contains("beta"), "{reply}");
}

/// A message sent mid-turn joins the running turn: `agy acp` takes it as a
/// second prompt (Pass 62), Grok as `_x.ai/interject` (Pass 85). It settles
/// `sent` before that turn ends. `unasked`: the command runs with no approval
/// (Grok in always-approve), so the message goes once its row opens.
async fn exercise_steer(
    manager: &ChatManager,
    rx: &mut tokio::sync::broadcast::Receiver<Arc<SeqEvent>>,
    unasked: bool,
) {
    send(
        manager,
        "Use your shell tool to run exactly: sleep 8 && echo steer-marker . Wait for it to finish, then reply with one short sentence.",
    )
    .await;
    // The command asks first; the message goes once it runs.
    let ask = until(rx, |e| {
        matches!(
            e,
            AgentEvent::PermissionRequest { .. } | AgentEvent::TurnCompleted { .. }
        ) || (unasked
            && matches!(
                e,
                AgentEvent::ToolCall {
                    kind: ToolKind::Execute,
                    ..
                }
            ))
    })
    .await;
    assert!(
        !matches!(ask, AgentEvent::TurnCompleted { .. }),
        "the turn ended before the message could join it"
    );
    if let AgentEvent::PermissionRequest {
        request_id,
        options,
        ..
    } = ask
    {
        let option_id = options
            .iter()
            .find(|o| o.kind == PermissionOptionKind::AllowOnce)
            .unwrap()
            .id
            .clone();
        manager
            .command(
                "acp",
                AgentCommand::Permission {
                    request_id,
                    option_id,
                    feedback: None,
                    destination: None,
                },
            )
            .await
            .unwrap();
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    send(manager, "Also include the word banana in your reply.").await;
    let queued = until(rx, |e| {
        matches!(e, AgentEvent::UserMessage { queued: true, .. })
    })
    .await;
    let AgentEvent::UserMessage {
        id: Some(id),
        after_turn,
        ..
    } = queued
    else {
        panic!();
    };
    assert!(!after_turn, "a mid-turn message joins the turn");
    let mut sent = false;
    let mut reply = String::new();
    loop {
        match until(rx, |e| {
            matches!(
                e,
                AgentEvent::UserMessageUpdate { .. }
                    | AgentEvent::MessageChunk { .. }
                    | AgentEvent::TurnCompleted { .. }
                    | AgentEvent::TurnAborted { .. }
            )
        })
        .await
        {
            AgentEvent::UserMessageUpdate {
                id: key,
                state: UserMessageState::Sent,
            } if key == id => sent = true,
            AgentEvent::MessageChunk { text, .. } => reply.push_str(&text),
            AgentEvent::TurnCompleted { .. } => break,
            AgentEvent::UserMessageUpdate { .. } => {}
            other => panic!("steered turn: {other:?}"),
        }
    }
    assert!(sent, "the steer never settled sent");
    assert!(reply.to_lowercase().contains("banana"), "{reply}");
}

/// Grok's always-approve rides `session/resume {_meta.yoloMode}` (Pass 85):
/// switched on between turns, a shell command runs with no card; a message
/// sent mid-turn is interjected (only with `AcpAdapter::interjects`, off
/// until its unprobed cases run live); switched off mid-turn, the same
/// turn's next command asks again.
async fn exercise_grok_always_approve(
    manager: &ChatManager,
    rx: &mut tokio::sync::broadcast::Receiver<Arc<SeqEvent>>,
    interjects: bool,
) {
    let set_mode = |mode: &'static str| async move {
        manager
            .command(
                "acp",
                AgentCommand::SetMode {
                    mode_id: mode.into(),
                },
            )
            .await
            .unwrap();
    };
    set_mode("always-approve").await;
    let switched = until(rx, |e| {
        matches!(
            e,
            AgentEvent::ModeChanged { chosen: true, .. }
                | AgentEvent::Notice { .. }
                | AgentEvent::Error { .. }
        )
    })
    .await;
    assert!(
        matches!(&switched, AgentEvent::ModeChanged { mode_id, .. } if mode_id == "always-approve"),
        "{switched:?}"
    );
    send(
        manager,
        "Use your shell tool to run exactly: rm -f yolo-one.txt . Do not delegate. Then reply with only done.",
    )
    .await;
    let ended = until(rx, |e| {
        matches!(
            e,
            AgentEvent::PermissionRequest { .. }
                | AgentEvent::TurnCompleted { .. }
                | AgentEvent::TurnAborted { .. }
        )
    })
    .await;
    assert!(
        matches!(ended, AgentEvent::TurnCompleted { .. }),
        "always-approve still asked: {ended:?}"
    );

    if interjects {
        exercise_steer(manager, rx, true).await;
    }

    send(
        manager,
        "Use your shell tool for two separate commands, one after the other: first run exactly: sleep 8 . Then run exactly: rm -f yolo-two.txt . Do not combine them or delegate. Then reply with only done.",
    )
    .await;
    until(rx, |e| {
        matches!(
            e,
            AgentEvent::ToolCall {
                kind: ToolKind::Execute,
                ..
            }
        )
    })
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    set_mode("default").await;
    let mut switched = false;
    let mut asks = 0;
    loop {
        match until(rx, |e| {
            matches!(
                e,
                AgentEvent::ModeChanged { chosen: true, .. }
                    | AgentEvent::PermissionRequest { .. }
                    | AgentEvent::TurnCompleted { .. }
                    | AgentEvent::TurnAborted { .. }
            )
        })
        .await
        {
            AgentEvent::ModeChanged { mode_id, .. } => {
                assert_eq!(mode_id, "default");
                switched = true;
            }
            AgentEvent::PermissionRequest {
                request_id,
                options,
                ..
            } => {
                assert!(switched, "asked before the switch was acknowledged");
                asks += 1;
                let option_id = options
                    .iter()
                    .find(|o| o.kind == PermissionOptionKind::AllowOnce)
                    .unwrap()
                    .id
                    .clone();
                manager
                    .command(
                        "acp",
                        AgentCommand::Permission {
                            request_id,
                            option_id,
                            feedback: None,
                            destination: None,
                        },
                    )
                    .await
                    .unwrap();
            }
            AgentEvent::TurnCompleted { .. } => break,
            other => panic!("mid-turn switch: {other:?}"),
        }
    }
    assert!(switched, "the switch was never acknowledged in the turn");
    assert!(asks >= 1, "the command after the switch ran unasked");
}

/// agy-acp 1.2.1 offered effort-suffixed model ids; 1.4.5 offers the model
/// family plus a thinking level. A remembered combined id is sent as both,
/// with no notice (Pass 61). No turn, no billing.
async fn exercise_combined_model_id(
    manager: &ChatManager,
    rx: &mut tokio::sync::broadcast::Receiver<Arc<SeqEvent>>,
) {
    let model = manager.get("acp").unwrap().model.unwrap();
    // 1.2.1's catalog is the combined ids themselves: nothing to split.
    if ["-low", "-medium", "-high"]
        .iter()
        .any(|level| model.ends_with(level))
    {
        return;
    }
    manager
        .command(
            "acp",
            AgentCommand::SetModel {
                model_id: format!("{model}-low"),
            },
        )
        .await
        .unwrap();
    let switched = until(rx, |e| {
        matches!(
            e,
            AgentEvent::ModelSwitched { .. } | AgentEvent::Notice { .. }
        )
    })
    .await;
    assert!(
        matches!(&switched, AgentEvent::ModelSwitched { to, .. } if to == &model),
        "{switched:?}"
    );
    let effort = until(rx, |e| {
        matches!(
            e,
            AgentEvent::EffortState {
                effort: Some(_),
                chosen: true,
                ..
            } | AgentEvent::Notice { .. }
        )
    })
    .await;
    assert!(
        matches!(&effort, AgentEvent::EffortState { effort: Some(level), .. } if level == "low"),
        "{effort:?}"
    );
}

/// A file a shell command wrote: Windows PowerShell 5.1's `>` writes
/// UTF-16LE with a BOM, every other shell plain bytes.
fn written_text(path: &std::path::Path) -> String {
    let bytes = std::fs::read(path).unwrap();
    match bytes.strip_prefix(&[0xFF, 0xFE]) {
        Some(utf16) => String::from_utf16_lossy(
            &utf16
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes(*pair))
                .collect::<Vec<_>>(),
        ),
        None => String::from_utf8_lossy(&bytes)
            .trim_start_matches('\u{feff}')
            .to_owned(),
    }
}

async fn until(
    rx: &mut tokio::sync::broadcast::Receiver<Arc<SeqEvent>>,
    predicate: impl Fn(&AgentEvent) -> bool,
) -> AgentEvent {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
    loop {
        let entry = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .unwrap()
            .unwrap();
        if predicate(&entry.ev) {
            return entry.ev.clone();
        }
        if let AgentEvent::Error {
            message,
            fatal: true,
            ..
        } = &entry.ev
        {
            panic!("{message}");
        }
    }
}
async fn send(manager: &ChatManager, text: &str) {
    manager
        .command(
            "acp",
            AgentCommand::Send {
                blocks: vec![ContentBlock::Text { text: text.into() }],
            },
        )
        .await
        .unwrap();
}
async fn exercise_controls(
    manager: &ChatManager,
    rx: &mut tokio::sync::broadcast::Receiver<Arc<SeqEvent>>,
    cwd: &std::path::Path,
    adapter: AcpAdapter,
) {
    // Model changes use acknowledged readback, even when selecting the current model.
    let model = manager.get("acp").unwrap().model.unwrap();
    manager
        .command(
            "acp",
            AgentCommand::SetModel {
                model_id: model.clone(),
            },
        )
        .await
        .unwrap();
    let changed = until(rx, |e| {
        matches!(
            e,
            AgentEvent::ModelSwitched { .. } | AgentEvent::Error { .. }
        )
    })
    .await;
    assert!(matches!(changed, AgentEvent::ModelSwitched { to, .. } if to == model));

    for choice in ["allow", "deny", "stop"] {
        let name = format!("{choice}.txt");
        // Cursor applies its own file edits without a permission request
        // over ACP (probed 2026-10-15: "Edit File" wrote at once); a shell
        // command outside its allowlist asks ("Not in allowlist: printf").
        // `agy acp` (1.5.25) writes a new workspace file in `default` mode
        // without asking; a shell command asks (Pass 78). Its shell may be
        // Windows PowerShell, so the command is left to the agent.
        let agy_cli = adapter.kind == ANTIGRAVITY_CLI.kind && adapter.steers;
        let prompt = if adapter.kind == CURSOR.kind {
            format!("Use your shell tool to run exactly: printf copper > {name} . Do not use the file-writing tool or delegate. If denied or cancelled, stop without retrying.")
        } else if agy_cli {
            format!("Use your shell command tool to run one command that writes the single word copper into a new file named {name} in the current directory. Do not use the file-writing tool or delegate. If denied or cancelled, stop without retrying.")
        } else {
            format!("Use your file-writing tool to create {name} in the current directory containing only copper. Do not use shell commands or delegate. If denied or cancelled, stop without retrying.")
        };
        send(manager, &prompt).await;
        let ask = until(rx, |e| {
            matches!(
                e,
                AgentEvent::PermissionRequest { .. }
                    | AgentEvent::TurnCompleted { .. }
                    | AgentEvent::TurnAborted { .. }
            )
        })
        .await;
        let AgentEvent::PermissionRequest {
            request_id,
            options,
            ..
        } = ask
        else {
            panic!("Expected approval before writing {name}: {ask:?}");
        };
        if choice == "allow" {
            // Exercise queue cancellation while the provider is held at approval.
            send(manager, "This queued message must be cancelled.").await;
            let queued = until(rx, |e| {
                matches!(e, AgentEvent::UserMessage { queued: true, .. })
            })
            .await;
            let AgentEvent::UserMessage { id: Some(id), .. } = queued else {
                panic!();
            };
            manager
                .command("acp", AgentCommand::CancelQueued { id: id.clone() })
                .await
                .unwrap();
            until(rx, |e| matches!(e, AgentEvent::UserMessageUpdate { id: key, state: UserMessageState::Cancelled } if key == &id)).await;
            send(manager, "Reply with exactly copper. Do not use tools.").await;
            until(rx, |e| {
                matches!(e, AgentEvent::UserMessage { queued: true, .. })
            })
            .await;
        }
        if choice == "stop" {
            manager
                .command("acp", AgentCommand::Interrupt)
                .await
                .unwrap();
        } else {
            let kind = if choice == "allow" {
                PermissionOptionKind::AllowOnce
            } else {
                PermissionOptionKind::RejectOnce
            };
            let option_id = options.iter().find(|o| o.kind == kind).unwrap().id.clone();
            manager
                .command(
                    "acp",
                    AgentCommand::Permission {
                        request_id,
                        option_id,
                        feedback: None,
                        destination: None,
                    },
                )
                .await
                .unwrap();
        }
        let ended = until(rx, |e| {
            matches!(
                e,
                AgentEvent::TurnCompleted { .. } | AgentEvent::TurnAborted { .. }
            )
        })
        .await;
        if choice == "allow" {
            assert!(matches!(ended, AgentEvent::TurnCompleted { .. }));
            assert_eq!(written_text(&cwd.join(&name)).trim(), "copper");
            let mut reply = String::new();
            loop {
                let e = until(rx, |e| {
                    matches!(
                        e,
                        AgentEvent::MessageChunk { .. }
                            | AgentEvent::TurnCompleted { .. }
                            | AgentEvent::TurnAborted { .. }
                    )
                })
                .await;
                match e {
                    AgentEvent::MessageChunk { text, .. } => reply.push_str(&text),
                    AgentEvent::TurnCompleted { .. } => break,
                    _ => panic!("queued turn failed: {e:?}"),
                }
            }
            assert!(reply.to_lowercase().contains("copper"), "{reply}");
        } else {
            assert!(
                !cwd.join(&name).exists(),
                "{choice} unexpectedly wrote a file"
            );
            if choice == "stop" {
                assert!(matches!(
                    ended,
                    AgentEvent::TurnAborted {
                        interrupted: true,
                        ..
                    }
                ));
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: needs Antigravity login and bills short chat and approval turns"]
async fn antigravity_stream_replay_and_resume() {
    // CHIMAERA_TEST_AGY_ACP names the standalone `.par` or the agy CLI,
    // whose own server is `agy acp` (the launcher's rule).
    let bin = std::env::var("CHIMAERA_TEST_AGY_ACP").expect("set CHIMAERA_TEST_AGY_ACP");
    if !is_agy_standalone_server(std::path::Path::new(&bin)) {
        std::env::set_var("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
        return exercise(ANTIGRAVITY_CLI, "CHIMAERA_TEST_AGY_ACP", &["acp"]).await;
    }
    let args: &[&str] = if cfg!(target_os = "linux") {
        &["--uid="]
    } else {
        &[]
    };
    exercise(ANTIGRAVITY, "CHIMAERA_TEST_AGY_ACP", args).await;
}
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: needs Grok login and bills short chat and approval turns"]
async fn grok_stream_replay_and_resume() {
    exercise(
        GROK,
        "CHIMAERA_TEST_GROK",
        &["agent", "--no-leader", "stdio"],
    )
    .await;
}
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: needs `cursor-agent login` and bills short chat and approval turns"]
async fn cursor_stream_replay_and_resume() {
    // CHIMAERA_TEST_CURSOR names the official `cursor-agent` executable.
    // NO_OPEN_BROWSER keeps a signed-out run from starting a browser login;
    // the daemon sets the same for its chat spawns.
    std::env::set_var("NO_OPEN_BROWSER", "1");
    exercise(CURSOR, "CHIMAERA_TEST_CURSOR", &["acp"]).await;
}

/// A streamable-HTTP MCP server named by the test, offering one `ping`
/// tool and counting its calls. JSON responses only (no SSE), keep-alive.
async fn stand_in_mcp() -> (String, Arc<std::sync::atomic::AtomicUsize>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = calls.clone();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let counter = counter.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                loop {
                    let head_end = loop {
                        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break i + 4;
                        }
                        let mut chunk = [0u8; 8192];
                        match sock.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    };
                    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                    let len = head
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse::<usize>().ok())?
                        })
                        .unwrap_or(0);
                    while buf.len() < head_end + len {
                        let mut chunk = [0u8; 8192];
                        match sock.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let body: serde_json::Value =
                        serde_json::from_slice(&buf[head_end..head_end + len]).unwrap_or_default();
                    buf.drain(..head_end + len);
                    let reply = if !head.starts_with("POST") {
                        None
                    } else {
                        let id = body["id"].clone();
                        match body["method"].as_str().unwrap_or_default() {
                            _ if id.is_null() => Some(String::new()),
                            "initialize" => Some(serde_json::json!({"jsonrpc":"2.0","id":id,"result":{
                                "protocolVersion": body["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
                                "capabilities":{"tools":{}},"serverInfo":{"name":"probe","version":"1.0.0"}}}).to_string()),
                            "tools/list" => Some(serde_json::json!({"jsonrpc":"2.0","id":id,"result":{"tools":[{
                                "name":"ping","description":"Answers pong.",
                                "inputSchema":{"type":"object","properties":{}}}]}}).to_string()),
                            "tools/call" => {
                                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                Some(serde_json::json!({"jsonrpc":"2.0","id":id,"result":{
                                    "content":[{"type":"text","text":"pong"}]}}).to_string())
                            }
                            _ => Some(serde_json::json!({"jsonrpc":"2.0","id":id,"result":{}}).to_string()),
                        }
                    };
                    let response = match reply {
                        None => "HTTP/1.1 405 Method Not Allowed\r\ncontent-length: 0\r\n\r\n".to_string(),
                        Some(body) if body.is_empty() => "HTTP/1.1 202 Accepted\r\ncontent-length: 0\r\n\r\n".to_string(),
                        Some(body) => format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                            body.len()
                        ),
                    };
                    if sock.write_all(response.as_bytes()).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    (url, calls)
}

/// `agy acp` offers only Allow and Deny for an MCP tool; the adapter adds
/// "Allow for this session". Choosing it once must let the same tool run
/// again in the session with no second card.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: needs Antigravity login and bills one short turn"]
async fn antigravity_session_allow_covers_later_mcp_calls() {
    let bin = std::env::var("CHIMAERA_TEST_AGY_ACP").expect("set CHIMAERA_TEST_AGY_ACP");
    // The standalone server offers its own allow_always, so the adapter adds
    // nothing there.
    if is_agy_standalone_server(std::path::Path::new(&bin)) {
        return;
    }
    std::env::set_var("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
    let (url, calls) = stand_in_mcp().await;
    let dir = tempfile::tempdir().unwrap();
    let manager = Arc::new(ChatManager::new(
        dir.path().join("journal"),
        Box::new(|_, _| {}),
        Box::new(|_, _| {}),
    ));
    let mut spec = SpawnSpec::new("acp", vec![bin, "acp".into()], dir.path().to_path_buf());
    spec.handshake_timeout = Duration::from_secs(60);
    spec.mcp_servers =
        vec![serde_json::json!({"type":"http","name":"probe","url":url,"headers":[]})];
    manager.spawn(&ANTIGRAVITY_CLI, spec).unwrap();
    let mut rx = tokio::task::block_in_place(|| manager.attach("acp", 0))
        .unwrap()
        .live;
    until(&mut rx, |e| matches!(e, AgentEvent::Capabilities { .. })).await;
    send(
        &manager,
        "Call the ping tool of the probe MCP server two times, one call after the other, \
         never in parallel. Use no other tool. Then reply with only done.",
    )
    .await;
    let mut asks = 0;
    loop {
        let e = until(&mut rx, |e| {
            matches!(
                e,
                AgentEvent::PermissionRequest { .. }
                    | AgentEvent::TurnCompleted { .. }
                    | AgentEvent::TurnAborted { .. }
            )
        })
        .await;
        match e {
            AgentEvent::PermissionRequest {
                request_id,
                options,
                title,
                ..
            } => {
                asks += 1;
                assert_eq!(
                    asks, 1,
                    "a second card after Allow for this session: {title}"
                );
                assert!(
                    options.iter().any(|o| o.id == SESSION_ALLOW_OPTION),
                    "{options:?}"
                );
                manager
                    .command(
                        "acp",
                        AgentCommand::Permission {
                            request_id,
                            option_id: SESSION_ALLOW_OPTION.into(),
                            feedback: None,
                            destination: None,
                        },
                    )
                    .await
                    .unwrap();
            }
            AgentEvent::TurnCompleted { .. } => break,
            other => panic!("turn did not complete: {other:?}"),
        }
    }
    let n = calls.load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(asks, 1);
    assert!(n >= 2, "the probe tool ran {n} time(s)");
    manager.kill("acp");
}

/// agy cuts a prompt's text off the end at 192,000 bytes. A fork copy far
/// over that, with the newest row and the user's words both carrying a code
/// word, must reach the agent with both intact (Pass 86).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: needs Antigravity login and bills one long-context turn"]
async fn antigravity_long_fork_copy_keeps_the_users_words() {
    use chimaera_agent::model::{FORK_TRANSCRIPT_BEGIN, FORK_TRANSCRIPT_END};
    let bin = std::env::var("CHIMAERA_TEST_AGY_ACP").expect("set CHIMAERA_TEST_AGY_ACP");
    assert!(
        !is_agy_standalone_server(std::path::Path::new(&bin)),
        "measured on `agy acp`"
    );
    std::env::set_var("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
    let dir = tempfile::tempdir().unwrap();
    let manager = Arc::new(ChatManager::new(
        dir.path().join("journal"),
        Box::new(|_, _| {}),
        Box::new(|_, _| {}),
    ));
    let mut rows: Vec<String> = (0..300)
        .map(|n| {
            format!(
                r#"{{"role":"assistant","content":"Note {n}: {}"}}"#,
                "the archive lists routine inventory. ".repeat(24)
            )
        })
        .collect();
    rows.push(r#"{"role":"user","content":"Remember the second word: lantern."}"#.into());
    let context = format!(
        "Historical conversation copied from another agent, context only.\n\n\
{FORK_TRANSCRIPT_BEGIN}{}{FORK_TRANSCRIPT_END}",
        rows.join("\n")
    );
    assert!(context.len() > 250_000);
    let mut spec = SpawnSpec::new("acp", vec![bin, "acp".into()], dir.path().to_path_buf());
    spec.handshake_timeout = Duration::from_secs(60);
    spec.portable_context = Some(context);
    manager.spawn(&ANTIGRAVITY_CLI, spec).unwrap();
    let mut rx = tokio::task::block_in_place(|| manager.attach("acp", 0))
        .unwrap()
        .live;
    until(&mut rx, |e| matches!(e, AgentEvent::Capabilities { .. })).await;
    send(
        &manager,
        "The first word is harbor. Reply with the first word, then the second word I asked you to remember, separated by one space. Do not use tools.",
    )
    .await;
    let mut reply = String::new();
    while let AgentEvent::MessageChunk { text, .. } = until(&mut rx, |e| {
        matches!(
            e,
            AgentEvent::MessageChunk { .. } | AgentEvent::TurnCompleted { .. }
        )
    })
    .await
    {
        reply.push_str(&text);
    }
    let reply = reply.to_lowercase();
    assert!(
        reply.contains("harbor"),
        "the user's words arrived: {reply}"
    );
    assert!(reply.contains("lantern"), "the newest row arrived: {reply}");
    manager.kill("acp");
}
