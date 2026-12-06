//! Explicitly opt-in ACP verification. The binaries come from official releases;
//! each test uses a throwaway workspace and the user's existing agent login.
use chimaera_agent::{
    acp::{is_agy_standalone_server, AcpAdapter, ANTIGRAVITY, ANTIGRAVITY_CLI, CURSOR, GROK},
    driver::SpawnSpec,
    journal::SeqEvent,
    model::{
        AgentCommand, AgentEvent, ContentBlock, PermissionOptionKind, ToolContent, ToolStatus,
        UserMessageState,
    },
    ChatManager,
};
use std::{path::PathBuf, sync::Arc, time::Duration};

async fn exercise(adapter: AcpAdapter, env: &str, args: &[&str]) {
    let bin = std::env::var(env).expect("set the ACP test executable path");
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
        exercise_steer(&manager, &mut rx).await;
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

/// `agy acp` takes a prompt sent mid-turn into the running turn: the message
/// settles `sent` before that turn ends, which answers it (Pass 62).
async fn exercise_steer(
    manager: &ChatManager,
    rx: &mut tokio::sync::broadcast::Receiver<Arc<SeqEvent>>,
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
        )
    })
    .await;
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
        // without asking; a shell command asks (Pass 74). Its shell may be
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
