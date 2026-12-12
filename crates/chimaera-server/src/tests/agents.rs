use super::support::*;
use crate::*;

/// Startup failures stay visible even before the first prompt, so users can
/// read missing-library, authentication and timeout diagnostics.
#[tokio::test]
async fn unused_handshake_failure_keeps_diagnostic_for_every_provider() {
    handshake_failure_for_every_provider(false).await;
}

#[tokio::test]
async fn submitted_handshake_failure_keeps_chat_for_every_provider() {
    handshake_failure_for_every_provider(true).await;
}

/// A program that reads stdin to its end and never answers.
fn swallow_stdin() -> Vec<String> {
    #[cfg(unix)]
    let argv = ["/bin/sh", "-c", "cat >/dev/null"];
    #[cfg(windows)]
    let argv = ["cmd.exe", "/d", "/c", "sort >nul"];
    argv.iter().map(|a| a.to_string()).collect()
}

async fn handshake_failure_for_every_provider(submit: bool) {
    for kind in agents::AgentKind::ALL {
        let state = test_state();
        chat::spawn_signal_task(state.clone());
        let dir = test_dir(&format!("startup-failure-{}", kind.as_str()));
        let id = format!("s-{}", kind.as_str());
        crate::lock(&state.agents).insert(id.clone(), agents::AgentRecord::new("key".into(), kind));
        crate::lock(&state.session_workspaces).insert(id.clone(), "w-test".into());
        crate::lock(&state.chat_recipes).insert(
            id.clone(),
            chat::ChatRecipe {
                workspace_root: dir.clone(),
                workspace_id: "w-test".into(),
                kind,
                bin: "/bin/cat".into(),
                version: None,
                settings: None,
                mcp_config: None,
                model: None,
                resume: None,
                fork_at: None,
                rollback_turns: None,
                revert_before_turn: None,
                remote_control: chat::RemoteControlAtStart::No,
                carry_ultracode: false,
                carried: Default::default(),
                theme: "dark".into(),
                prelude: None,
                mastermind: None,
                portable_context: None,
                created_at_ms: None,
                auto_compact: None,
                mode_override: None,
            },
        );
        let mut spec = chimaera_agent::driver::SpawnSpec::new(id.clone(), swallow_stdin(), dir);
        spec.handshake_timeout = std::time::Duration::from_millis(300);
        state
            .chat
            .spawn(kind.chat_adapter().unwrap(), spec)
            .unwrap();
        if submit {
            state
                .chat
                .command(
                    &id,
                    chimaera_agent::model::AgentCommand::Send {
                        blocks: vec![chimaera_agent::model::ContentBlock::Text {
                            text: "keep this prompt".into(),
                        }],
                    },
                )
                .await
                .unwrap();
        }
        let journal_path = state.chat.journal_dir().join(format!("{id}.jsonl"));
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        let journal = loop {
            let settled = crate::lock(&state.agents)
                .get(&id)
                .is_some_and(|a| a.state == agent_state::AgentState::Errored)
                && state.chat.get(&id).is_some_and(|info| !info.alive);
            // Exited updates the in-memory row before the journal writer's
            // drain barrier. A slow writer must not race the disk assertion.
            let journal = tokio::fs::read_to_string(&journal_path)
                .await
                .unwrap_or_default();
            if settled
                && crate::lock(&state.chat_switching).is_empty()
                && journal.contains("no handshake within")
            {
                break journal;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "{kind:?} startup state or diagnostic journal did not settle"
            );
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        };
        assert!(
            state.sessions.get(&id).is_none(),
            "{kind:?} switched to a terminal"
        );
        assert!(state.chat.contains(&id));
        assert!(crate::lock(&state.chat_recipes).contains_key(&id));
        assert!(crate::lock(&state.recents).list("w-test").is_empty());
        assert!(crate::lock(&state.session_workspaces).contains_key(&id));
        assert!(!journal.contains("mode_switch"));
    }
}

/// A handshake failure with NO respawn recipe must not silently retire the
/// session: it stays registered (dead) with the record Errored — the same
/// keep-visible contract as ProtocolError — so the rail shows the failure
/// and the journaled diagnostic is reachable.
/// Cursor's ACP `authenticate` starts a browser login on a signed-out host;
/// the daemon's chat spawn must switch that off for Cursor alone. Each
/// provider's real spawn path runs a fake that records its environment.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_cursor_chat_spawns_disable_the_browser_login() {
    let inherited = std::env::var_os("NO_OPEN_BROWSER").is_some();
    for kind in [
        agents::AgentKind::Cursor,
        agents::AgentKind::Grok,
        agents::AgentKind::Antigravity,
    ] {
        let state = test_state();
        let dir = test_dir(&format!("browser-login-{}", kind.as_str()));
        let env_file = dir.join("env.txt");
        let fake = FakeAgent {
            env_to: Some(env_file.clone()),
            quiet: true,
            ..Default::default()
        }
        .write(&format!("browser-login-{}-bin", kind.as_str()));
        if kind == agents::AgentKind::Antigravity {
            // Google's chat runtime is a separate executable.
            let (status, body) = request(
                &state,
                Method::PUT,
                "/api/v1/settings",
                Some(serde_json::json!({"agents.agy.chatPath": fake.to_string_lossy()})),
            )
            .await;
            assert!(status.is_success(), "{status} {body}");
        }
        let id = format!("s-browser-{}", kind.as_str());
        crate::lock(&state.agents).insert(id.clone(), agents::AgentRecord::new("key".into(), kind));
        crate::lock(&state.session_workspaces).insert(id.clone(), "w-test".into());
        let recipe = chat::ChatRecipe {
            workspace_root: dir.clone(),
            workspace_id: "w-test".into(),
            kind,
            bin: fake.clone(),
            version: None,
            settings: None,
            mcp_config: None,
            model: None,
            resume: None,
            fork_at: None,
            rollback_turns: None,
            revert_before_turn: None,
            remote_control: chat::RemoteControlAtStart::No,
            carry_ultracode: false,
            carried: Default::default(),
            theme: "dark".into(),
            prelude: None,
            mastermind: None,
            portable_context: None,
            created_at_ms: None,
            auto_compact: None,
            mode_override: None,
        };
        chat::spawn_chat_session(&state, id.clone(), recipe, None)
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
        let env = loop {
            if let Ok(env) = std::fs::read_to_string(&env_file) {
                break env;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "{kind:?} chat never started its executable"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        };
        state.chat.kill(&id);
        let disabled = env.lines().any(|l| l == "NO_OPEN_BROWSER=1");
        if kind == agents::AgentKind::Cursor {
            assert!(disabled, "Cursor chat may open a browser login");
        } else if !inherited {
            assert!(!disabled, "{kind:?} chat got Cursor's browser switch");
        }
    }
}

/// A chat on the agy CLI's own `agy acp` runs the canonicalized terminal agy,
/// past the activation shim: the chat spawn itself must switch a managed
/// agy's updater off (it would overwrite Chimaera's install), and must leave
/// a user's own agy its updater. The real spawn path runs a fake that
/// records its environment.
#[cfg(unix)] // a sh stand-in for agy behind a symlink
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agy_cli_chat_switches_off_the_updater_only_for_a_managed_agy() {
    use std::os::unix::fs::PermissionsExt;
    let (name, value) = runtimes::AGY_NO_SELF_UPDATE;
    let switch = format!("{name}={value}");
    let inherited = std::env::var_os(name).is_some();
    for managed in [true, false] {
        let state = test_state();
        let dir = test_dir(&format!("agy-cli-updater-{managed}"));
        let env_file = dir.join("env.txt");
        // A managed install: `<root>/agy/<version>/bin/agy` behind the
        // `<root>/bin/agy` activation symlink detection resolves.
        let (package, bin) = if managed {
            let package = state.managed_root.join("agy/1.5.15/bin");
            let link_dir = state.managed_root.join("bin");
            std::fs::create_dir_all(&link_dir).unwrap();
            (package.clone(), link_dir.join("agy"))
        } else {
            (dir.join("bin"), dir.join("bin/agy"))
        };
        std::fs::create_dir_all(&package).unwrap();
        let fake = package.join("agy");
        std::fs::write(
            &fake,
            format!(
                "#!/bin/sh\nenv > '{}.tmp'\nmv '{0}.tmp' '{0}'\nexec cat >/dev/null\n",
                env_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        if managed {
            std::os::unix::fs::symlink(&fake, &bin).unwrap();
        }
        let kind = agents::AgentKind::Antigravity;
        let id = format!("s-agy-cli-{managed}");
        crate::lock(&state.agents).insert(id.clone(), agents::AgentRecord::new("key".into(), kind));
        crate::lock(&state.session_workspaces).insert(id.clone(), "w-test".into());
        let recipe = chat::ChatRecipe {
            workspace_root: dir.clone(),
            workspace_id: "w-test".into(),
            kind,
            bin: bin.clone(),
            // From AGY_CLI_CHAT_MIN, chat runs the terminal agy as `agy acp`.
            version: Some("1.5.15".into()),
            settings: None,
            mcp_config: None,
            model: None,
            resume: None,
            fork_at: None,
            rollback_turns: None,
            revert_before_turn: None,
            remote_control: chat::RemoteControlAtStart::No,
            carry_ultracode: false,
            carried: Default::default(),
            theme: "dark".into(),
            prelude: None,
            mastermind: None,
            portable_context: None,
            created_at_ms: None,
            auto_compact: None,
            mode_override: None,
        };
        chat::spawn_chat_session(&state, id.clone(), recipe, None)
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
        let env = loop {
            if let Ok(env) = std::fs::read_to_string(&env_file) {
                break env;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "managed={managed}: agy acp never started"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        };
        state.chat.kill(&id);
        let disabled = env.lines().any(|l| l == switch);
        if managed {
            assert!(disabled, "a managed agy CLI chat kept its updater");
        } else if !inherited {
            assert!(!disabled, "a user's own agy CLI chat lost its updater");
        }
    }
}

#[tokio::test]
async fn chat_handshake_failure_without_recipe_stays_visible_errored() {
    let state = test_state();
    chat::spawn_signal_task(state.clone());

    let dir = test_dir("chat-norecipe");
    let id = "s-norecipe".to_string();
    crate::lock(&state.agents).insert(
        id.clone(),
        agents::AgentRecord::new("key".into(), agents::AgentKind::Claude),
    );

    let mut spec = chimaera_agent::driver::SpawnSpec::new(
        id.clone(),
        vec!["/bin/cat".to_string()],
        dir.clone(),
    );
    spec.handshake_timeout = std::time::Duration::from_millis(300);
    state
        .chat
        .spawn(&chimaera_agent::claude::ClaudeAdapter, spec)
        .unwrap();

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let errored = crate::lock(&state.agents)
            .get(&id)
            .is_some_and(|r| r.state == agent_state::AgentState::Errored);
        if errored {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "record never turned Errored"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let info = state.chat.get(&id).expect("session stays registered, dead");
    assert!(!info.alive);
    assert!(
        state.sessions.get(&id).is_none(),
        "no PTY successor without a recipe"
    );
}

/// Resuming after an update may fail to authenticate or negotiate the new
/// binary. That must keep the saved chat visible, never silently change view.
#[tokio::test]
async fn resumed_handshake_failure_keeps_chat_for_every_provider() {
    for kind in agents::AgentKind::ALL {
        let state = test_state();
        chat::spawn_signal_task(state.clone());
        let dir = test_dir(&format!("resume-failure-{}", kind.as_str()));
        let id = format!("s-{}", kind.as_str());
        crate::lock(&state.agents).insert(id.clone(), agents::AgentRecord::new("key".into(), kind));
        crate::lock(&state.chat_recipes).insert(
            id.clone(),
            chat::ChatRecipe {
                workspace_root: dir.clone(),
                workspace_id: "w-test".into(),
                kind,
                bin: "/bin/cat".into(),
                version: None,
                settings: None,
                mcp_config: None,
                model: None,
                resume: Some("saved-native-id".into()),
                fork_at: None,
                rollback_turns: None,
                revert_before_turn: None,
                remote_control: chat::RemoteControlAtStart::No,
                carry_ultracode: false,
                carried: Default::default(),
                theme: "dark".into(),
                prelude: None,
                mastermind: None,
                portable_context: None,
                created_at_ms: None,
                auto_compact: None,
                mode_override: None,
            },
        );
        let mut spec =
            chimaera_agent::driver::SpawnSpec::new(id.clone(), vec!["/bin/cat".into()], dir);
        spec.handshake_timeout = std::time::Duration::from_millis(100);
        state
            .chat
            .spawn(kind.chat_adapter().unwrap(), spec)
            .unwrap();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        while !crate::lock(&state.agents)
            .get(&id)
            .is_some_and(|a| a.state == agent_state::AgentState::Errored)
        {
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(state.chat.contains(&id));
        assert!(!state.chat.get(&id).unwrap().alive);
        assert!(
            state.sessions.get(&id).is_none(),
            "{kind:?} switched to terminal"
        );
        assert_eq!(
            crate::lock(&state.chat_recipes)
                .get(&id)
                .unwrap()
                .resume
                .as_deref(),
            Some("saved-native-id")
        );
    }
}

#[cfg(unix)]
/// An agent updated IN PLACE (same path, new binary) must be noticed by the
/// next spawn-time detect: the cached version is re-probed from the new
/// binary without a full re-resolution — the login shell is never consulted,
/// because the path still executes.
#[tokio::test]
async fn detect_reprobes_version_when_binary_changes_in_place() {
    use std::os::unix::fs::PermissionsExt;

    let state = test_state();
    let dir = test_dir("detect-reprobe");
    let bin = dir.join("claude");
    std::fs::write(&bin, "#!/bin/sh\necho '9.9.9 (Updated Code)'\n").unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    // The cache as the daemon left it BEFORE the update: same path, the old
    // version, an mtime stamp that no longer matches the file.
    lock(&state.agent_bins).insert(
        agents::AgentKind::Claude,
        launcher::AgentDetection {
            path: Ok(bin.clone()),
            version: Some("2.1.204 (Claude Code)".into()),
            managed: false,
            explicit: false,
            mtime: Some(std::time::UNIX_EPOCH),
            unchecked: None,
        },
    );

    let detection = launcher::detect(&state, agents::AgentKind::Claude, false).await;
    assert_eq!(detection.path.unwrap(), bin);
    assert_eq!(
        detection.version.as_deref(),
        Some("9.9.9 (Updated Code)"),
        "the in-place update's version must be re-probed"
    );
    // The refreshed entry (new version + current stamp) is what the cache
    // serves from now on.
    let cached = lock(&state.agent_bins)
        .get(&agents::AgentKind::Claude)
        .cloned()
        .unwrap();
    assert_eq!(cached.version.as_deref(), Some("9.9.9 (Updated Code)"));
    assert!(cached.mtime.is_some_and(|m| m != std::time::UNIX_EPOCH));
}

/// On Windows detection answers a managed agent's own executable (the
/// pointer file `bin/<agent>` is not runnable), so the cached hit is not in
/// the managed bin folder. It must still be served while the pointer names
/// it: a hit that never matched cost a re-resolution and a `--version` run
/// of a 300 MB program on every spawn and every catalog read. An update moves
/// the pointer, and then the hit is stale though its file is still there.
#[cfg(windows)]
#[tokio::test]
async fn a_managed_hit_is_served_until_the_pointer_moves() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let state = test_state();
    let kind = agents::AgentKind::Codex;
    let package = |name: &str| {
        let exe = state
            .managed_root
            .join("codex")
            .join(name)
            .join("bin")
            .join("codex.exe");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        // Not a program: a version probe of it answers nothing, harmlessly.
        std::fs::write(&exe, name).unwrap();
        exe
    };
    let old = package("1.0.0");
    let new = package("1.0.1");
    runtimes::activation::point(&state.managed_root, "codex", "../codex/1.0.0/bin/codex.exe")
        .unwrap();

    let looked = Arc::new(AtomicUsize::new(0));
    let detect = || {
        let looked = looked.clone();
        launcher::detect_with_resolver(&state, kind, false, false, move |managed, _| async move {
            looked.fetch_add(1, Ordering::SeqCst);
            launcher::managed_fallback("codex", &managed)
                .ok_or_else(|| launcher::Unresolved::from("no managed codex".to_string()))
        })
    };

    // The first look resolves through the pointer and caches what it found.
    let first = detect().await;
    assert_eq!(first.path.as_ref().unwrap(), &old);
    assert!(first.managed);
    assert_eq!(looked.load(Ordering::SeqCst), 1);
    lock(&state.agent_bins).get_mut(&kind).unwrap().version = Some("cached".into());

    // Every later look is the cached hit: nothing is resolved or started.
    for _ in 0..3 {
        let hit = detect().await;
        assert_eq!(hit.path.as_ref().unwrap(), &old);
        assert_eq!(hit.version.as_deref(), Some("cached"));
    }
    assert_eq!(looked.load(Ordering::SeqCst), 1);

    // An update: the pointer names the new package, the old one still stands
    // (a session may be running it). The hit is stale.
    runtimes::activation::point(&state.managed_root, "codex", "../codex/1.0.1/bin/codex.exe")
        .unwrap();
    let after = detect().await;
    assert!(old.is_file());
    assert_eq!(after.path.as_ref().unwrap(), &new);
    assert_eq!(looked.load(Ordering::SeqCst), 2);
    assert_ne!(after.version.as_deref(), Some("cached"));

    // A hit outside what the pointer names is never served as managed.
    lock(&state.agent_bins).get_mut(&kind).unwrap().path = Ok(old.clone());
    assert_eq!(detect().await.path.unwrap(), new);
    assert_eq!(looked.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn create_agent_without_claude_is_409_with_hint() {
    let state = test_state();
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Err("claude not found via login shell (test)".to_string()),
        None,
    );
    let root = test_dir("agent-409");
    let (_, ws) = request(
        &state,
        Method::POST,
        "/api/v1/workspaces",
        Some(serde_json::json!({"root": root.to_string_lossy()})),
    )
    .await;
    let (status, body) = request(
        &state,
        Method::POST,
        "/api/v1/sessions",
        Some(serde_json::json!({"workspace_id": ws["id"], "kind": "agent"})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(body["error"].as_str().unwrap().contains("claude not found"));
}

#[tokio::test]
async fn managed_launch_respects_both_switches_and_coalesces_chat_and_terminal() {
    use agents::AgentKind::Claude;
    let state = test_state();
    let ws = make_workspace(&state, "managed-launch").await;
    let root = &state.managed_root;
    // The fake agent, as a managed package that `bin/claude` names (a link
    // on Unix, a pointer file on Windows, whose shim reads its `.shim`
    // beside it).
    let fake = write_fake_claude("auto-update");
    let package = root.join("claude/2.1.200/bin");
    std::fs::create_dir_all(&package).unwrap();
    for file in std::fs::read_dir(fake.parent().unwrap()).unwrap() {
        let file = file.unwrap().path();
        if file.is_file() {
            std::fs::copy(&file, package.join(file.file_name().unwrap())).unwrap();
        }
    }
    let exe = std::path::Path::new("bin").join(runtimes::activation::exe_name("claude"));
    runtimes::activation::point(
        root,
        "claude",
        &runtimes::activation::target(Claude, "2.1.200", &exe),
    )
    .unwrap();
    let bin = runtimes::activation::resolve(&root.join("bin"), "claude").unwrap();
    preset_agent(&state, Claude, Ok(bin), Some("2.1.200 (Claude Code)"));
    // A failed probe can retain an ostensibly newer version for display.
    // It must never authorize an automatic installation.
    lock(&state.agent_updates).insert(
        Claude,
        agent_updates::AgentLatest {
            version: "2.1.201".into(),
            checked_at: update::unix_now(),
            error: Some("offline".into()),
        },
    );
    let mut detection = lock(&state.agent_bins)[&Claude].clone();
    for key in ["update.autoCheck", "agents.autoUpdate"] {
        lock(&state.settings)
            .put([(key.to_owned(), false.into())].into_iter().collect())
            .unwrap();
        agent_updates::after_launch(&state, Claude, &ws, &detection);
        assert!(lock(&state.agent_update_attempts).is_empty());
    }
    lock(&state.settings).put(Default::default()).unwrap();
    detection.explicit = true;
    agent_updates::after_launch(&state, Claude, &ws, &detection);
    detection.explicit = false;
    detection.managed = false;
    agent_updates::after_launch(&state, Claude, &ws, &detection);
    assert!(lock(&state.agent_update_attempts).is_empty());

    for ui in ["chat", "term"] {
        lock(&state.agent_update_attempts).clear();
        let (status, session) = request(
            &state,
            Method::POST,
            "/api/v1/sessions",
            Some(serde_json::json!({"workspace_id": ws, "kind": "agent", "ui": ui})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{session}");
        let reserved = lock(&state.agent_update_attempts)[&Claude];
        let managed = lock(&state.agent_bins)[&Claude].clone();
        agent_updates::after_launch(&state, Claude, &ws, &managed);
        assert_eq!(lock(&state.agent_update_attempts)[&Claude], reserved);
        let id = session["id"].as_str().unwrap();
        request(
            &state,
            Method::DELETE,
            &format!("/api/v1/sessions/{id}"),
            None,
        )
        .await;
    }
    // A restored terminal (it carries its old id) is not a launch: it
    // reserves no attempt and starts no update.
    lock(&state.agent_update_attempts).clear();
    let workspace = lock(&state.workspaces).get(&ws).unwrap();
    let restored = agents::fresh_session_id();
    let spec = crate::spawn::SpawnSpec {
        shell: None,
        workspace,
        id: Some(restored.clone()),
        name: None,
        cwd: None,
        cols: None,
        rows: None,
        theme: "dark".to_string(),
        title_hint: None,
        prelude: None,
        kind: crate::spawn::SpawnKind::Agent {
            kind: Claude,
            model: None,
            resume: None,
        },
        started_by: crate::history::StartedBy::You,
        lineage: crate::agent_state::Lineage::default(),
    };
    assert!(crate::spawn::spawn_session(&state, spec).await.is_ok());
    assert!(lock(&state.agent_update_attempts).is_empty());
    request(
        &state,
        Method::DELETE,
        &format!("/api/v1/sessions/{restored}"),
        None,
    )
    .await;
    assert!(state.agent_setup.get(Claude).is_none());
    assert_eq!(
        lock(&state.agent_updates)[&Claude].error.as_deref(),
        Some("offline")
    );
}

#[tokio::test]
async fn create_agent_spawns_command_with_generated_settings() {
    let state = test_state_with_port(45678);
    // A stand-in "claude" that stays up, exercising the whole spawn path
    // (settings generation, id pre-pick, record registration).
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(sleeping_agent("agent-spawn-bin")),
        None,
    );
    let root = test_dir("agent-spawn");
    let (_, ws) = request(
        &state,
        Method::POST,
        "/api/v1/workspaces",
        Some(serde_json::json!({"root": root.to_string_lossy()})),
    )
    .await;
    let (status, session) = request(
        &state,
        Method::POST,
        "/api/v1/sessions",
        Some(serde_json::json!({"workspace_id": ws["id"], "kind": "agent"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(session["kind"], "agent");
    assert_eq!(session["agent_kind"], "claude");
    assert_eq!(session["agent_state"], "unknown");
    assert_eq!(session["agent_title"], serde_json::Value::Null);
    let id = session["id"].as_str().unwrap().to_string();

    // The generated settings file wires every hook to this daemon+session.
    let settings_path = state
        .runtime_dir()
        .join("agents")
        .join(format!("{id}-settings.json"));
    let settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&settings_path).unwrap()).unwrap();
    let key = lock(&state.agents)
        .get(&id)
        .map(|r| r.key.clone())
        .expect("agent record registered");
    let url = settings["hooks"]["Stop"][0]["hooks"][0]["url"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        url,
        format!("http://127.0.0.1:45678/api/v1/agent-events/{id}?key={key}")
    );
    state.sessions.kill(&id).ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claude_mcp_respects_enterprise_policy_and_opt_out_on_launch() {
    let state = test_state();
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(write_fake_claude("claude-mcp-policy")),
        Some("9.9.9-fake"),
    );
    let workspace = make_workspace(&state, "claude-mcp-policy").await;
    let managed = state.claude_managed_mcp_path.as_ref().unwrap();
    let runtime = state.runtime_dir();

    for (ui, enterprise, setting, enabled) in [
        ("chat", false, "auto", true),
        ("chat", true, "auto", false),
        ("term", true, "auto", false),
        ("chat", false, "off", false),
        ("term", false, "auto", true),
    ] {
        if enterprise {
            std::fs::write(managed, r#"{"mcpServers":{}}"#).unwrap();
        } else if managed.exists() {
            std::fs::remove_file(managed).unwrap();
        }
        let (status, _) = request(
            &state,
            Method::PUT,
            "/api/v1/settings",
            Some(serde_json::json!({"agents.claude.mcp": setting})),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, row) = request(
            &state,
            Method::POST,
            "/api/v1/sessions",
            Some(serde_json::json!({"workspace_id": workspace, "kind": "agent", "ui": ui})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{row}");
        let id = row["id"].as_str().unwrap();
        let settings: serde_json::Value =
            serde_json::from_slice(&std::fs::read(agents::settings_path(&runtime, id)).unwrap())
                .unwrap();
        assert!(settings["hooks"]["SessionStart"].is_array());
        assert_eq!(settings.get("permissions").is_some(), enabled);
        assert_eq!(agents::mcp_config_path(&runtime, id).exists(), enabled);
        let (status, _) = request(
            &state,
            Method::DELETE,
            &format!("/api/v1/sessions/{id}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claude_mcp_retry_preserves_the_failed_chat_and_its_resume_handle() {
    let store = test_dir("claude-mcp-retry-store");
    let state = test_state_with_claude_store(store.clone());
    let workspace = make_workspace(&state, "claude-mcp-retry").await;
    let root = lock(&state.workspaces).get(&workspace).unwrap().root;
    let native = "00000000-0000-4000-8000-000000000055";
    let transcript = claude_store::derived(&store, &root, native);
    std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    std::fs::write(
        transcript,
        concat!(
            r#"{"type":"user","message":{"role":"user","content":"Previous conversation"}}"#,
            "\n",
        ),
    )
    .unwrap();

    let bin = FakeAgent {
        refuse_arg: Some((
            "--mcp-config".into(),
            "You cannot dynamically configure MCP servers when an enterprise MCP config is present"
                .into(),
        )),
        ..Default::default()
    }
    .write("claude-mcp-retry-bin");
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(bin),
        Some("9.9.9-fake"),
    );
    let (status, row) = request(
        &state,
        Method::POST,
        "/api/v1/sessions",
        Some(serde_json::json!({
            "workspace_id": workspace, "kind": "agent", "ui": "chat", "resume": native,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{row}");
    let id = row["id"].as_str().unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let dead = state.chat.get(id).is_some_and(|chat| !chat.alive);
            let errored = lock(&state.agents)[id].state == agent_state::AgentState::Errored;
            if dead && errored {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("enterprise refusal should settle");

    let (status, _) = request(
        &state,
        Method::PUT,
        "/api/v1/settings",
        Some(serde_json::json!({"agents.claude.mcp": "off"})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let settings = agents::settings_path(&state.runtime_dir(), id);
    std::fs::remove_file(&settings).unwrap();
    std::fs::create_dir(&settings).unwrap();
    let retry = format!("/api/v1/sessions/{id}/view");
    let body = serde_json::json!({"ui": "chat"});
    let (status, row) = request(&state, Method::POST, &retry, Some(body.clone())).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{row}");
    assert!(state.chat.get(id).is_some_and(|chat| !chat.alive));

    std::fs::remove_dir(&settings).unwrap();
    let (status, row) = request(&state, Method::POST, &retry, Some(body)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{row}");
    let recipes = lock(&state.chat_recipes);
    assert_eq!(recipes[id].resume.as_deref(), Some(native));
    assert!(recipes[id].mcp_config.is_none());
}

/// An agent watch retires only the record it was started for. A successor
/// under the same id (a parked Mastermind woken: a fresh record, a watch of
/// its own) whose driver has not registered yet is left alone, and the old
/// watch ends. Before, the old watch's next poll found no process under the
/// id and retired the successor, which then failed its spawn ("retired
/// before spawn") and stayed dormant with the Mastermind on: the flake in
/// `quick_mastermind_switches_converge_and_keep_the_entry`.
#[tokio::test]
async fn an_agent_watch_never_retires_a_successors_record() {
    let state = test_state();
    let record = |key: &str| agents::AgentRecord::new(key.into(), agents::AgentKind::Claude);
    let (id, gone) = ("s-watch-successor", "s-watch-ended");
    for sid in [id, gone] {
        lock(&state.agents).insert(sid.into(), record(&format!("{sid}-old")));
        agents::spawn_agent_watch(state.clone(), sid.into(), history::StartedBy::You);
    }
    // No PTY and no chat under either id. `id` has a successor's record.
    lock(&state.agents).insert(id.into(), record("new"));
    tokio::time::sleep(agents::poll_interval() * 4).await;
    assert_eq!(
        lock(&state.agents)
            .get(id)
            .map(|r| r.key.clone())
            .as_deref(),
        Some("new")
    );
    // A watch whose own record is still there retires it, as before.
    assert!(!lock(&state.agents).contains_key(gone));
}

/// The watch's death path keeps a successor's state as well as its record.
/// A successor's record can land after the poll's own check and before its
/// liveness read: the old watch then reached the death path, and dropped the
/// successor's messages and told plugins it had ended before the locked key
/// check spared the record.
#[tokio::test]
async fn an_agent_watch_never_ends_a_successors_state() {
    let state = test_state();
    let record = |key: &str| agents::AgentRecord::new(key.into(), agents::AgentKind::Claude);
    // What the session keeps in comms: a spent post allowance is forgotten
    // with the session, so a refused post means the state is still there.
    let spend = |sid: &str| while comms::take_post_slot(&state, sid).is_ok() {};

    let id = "s-end-successor";
    lock(&state.agents).insert(id.into(), record("new"));
    spend(id);
    agents::end_watched(&state, id, Some("old"), None, None);
    assert!(comms::take_post_slot(&state, id).is_err());
    assert!(lock(&state.agents).contains_key(id));

    // The watch's own record ends as before, state and record.
    let own = "s-end-own";
    lock(&state.agents).insert(own.into(), record("old"));
    spend(own);
    agents::end_watched(&state, own, Some("old"), None, None);
    assert!(comms::take_post_slot(&state, own).is_ok());
    assert!(!lock(&state.agents).contains_key(own));
}

/// A session's runtime files (settings, MCP config, the key's header) go
/// when its identity ends, and not before.
#[tokio::test]
async fn ended_session_removes_its_runtime_files() {
    let state = test_state();
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(sleeping_agent("runtime-files-bin")),
        None,
    );
    let ws_id = make_workspace(&state, "runtime-files").await;
    let (status, session) = request(
        &state,
        Method::POST,
        "/api/v1/sessions",
        Some(serde_json::json!({"workspace_id": ws_id, "kind": "agent"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{session}");
    let id = session["id"].as_str().unwrap().to_string();
    let runtime = state.runtime_dir();
    let written: Vec<PathBuf> = agents::session_file_paths(&runtime, &id)
        .into_iter()
        .filter(|p| p.exists())
        .collect();
    for want in [
        agents::settings_path(&runtime, &id),
        agents::mcp_config_path(&runtime, &id),
        agents::statusline_header_path(&runtime, &id),
    ] {
        assert!(written.contains(&want), "{} not written", want.display());
    }
    // Alive across the watcher's polls: nothing is removed.
    tokio::time::sleep(agents::poll_interval() * 3).await;
    assert!(written.iter().all(|p| p.exists()));

    let (status, _) = request(
        &state,
        Method::DELETE,
        &format!("/api/v1/sessions/{id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while written.iter().any(|p| p.exists()) {
        assert!(
            std::time::Instant::now() < deadline,
            "left behind: {:?}",
            written.iter().filter(|p| p.exists()).collect::<Vec<_>>()
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(!lock(&state.agents).contains_key(&id));
}

/// Wait until every path is gone (removal runs on the blocking pool).
async fn gone_eventually(paths: &[PathBuf]) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while paths.iter().any(|p| p.exists()) {
        assert!(
            std::time::Instant::now() < deadline,
            "left behind: {:?}",
            paths.iter().filter(|p| p.exists()).collect::<Vec<_>>()
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// A chat switched to the terminal and back keeps its identity, so its
/// runtime files stay; closing it then removes them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_view_switch_keeps_the_runtime_files() {
    let state = test_state();
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(write_fake_claude("switch-files-fake")),
        Some("9.9.9-fake"),
    );
    let ws = make_workspace(&state, "switch-files").await;
    let (status, row) = request(
        &state,
        Method::POST,
        "/api/v1/sessions",
        Some(serde_json::json!({"workspace_id": ws, "kind": "agent", "ui": "chat"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{row}");
    let id = row["id"].as_str().unwrap().to_string();
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while !state.chat.get(&id).is_some_and(|c| c.alive) {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the fake handshakes");
    let runtime = state.runtime_dir();
    let kept = [
        agents::settings_path(&runtime, &id),
        agents::mcp_config_path(&runtime, &id),
        agents::statusline_header_path(&runtime, &id),
    ];
    assert!(kept.iter().all(|p| p.exists()), "written at spawn");

    for ui in ["term", "chat"] {
        let (status, body) = request(
            &state,
            Method::POST,
            &format!("/api/v1/sessions/{id}/view"),
            Some(serde_json::json!({"ui": ui})),
        )
        .await;
        assert!(status.is_success(), "switch to {ui}: {status} {body}");
        // Past the watcher's polls and the old process's reap.
        tokio::time::sleep(agents::poll_interval() * 4).await;
        assert!(
            lock(&state.agents).contains_key(&id),
            "still the same session"
        );
        assert!(
            kept.iter().all(|p| p.exists()),
            "after the switch to {ui}: {:?}",
            kept.iter().filter(|p| !p.exists()).collect::<Vec<_>>()
        );
    }

    let (status, _) = request(
        &state,
        Method::DELETE,
        &format!("/api/v1/sessions/{id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    gone_eventually(&kept).await;
}

/// A terminal whose process never starts leaves no runtime files behind:
/// here its id is already taken (a resurrection reuses ids), so the PTY
/// spawn fails after the files were written.
#[tokio::test]
async fn a_failed_spawn_removes_its_runtime_files() {
    let state = test_state();
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(sleeping_agent("failed-spawn-bin")),
        None,
    );
    let ws_id = make_workspace(&state, "failed-spawn").await;
    let workspace = lock(&state.workspaces).get(&ws_id).unwrap();
    let taken = inject_silent_agent(&state, "k");
    let spec = crate::spawn::SpawnSpec {
        shell: None,
        workspace,
        id: Some(taken.clone()),
        name: None,
        cwd: None,
        cols: None,
        rows: None,
        theme: "dark".to_string(),
        title_hint: None,
        prelude: None,
        kind: crate::spawn::SpawnKind::Agent {
            kind: agents::AgentKind::Claude,
            model: None,
            resume: None,
        },
        started_by: crate::history::StartedBy::You,
        lineage: crate::agent_state::Lineage::default(),
    };
    let failed = crate::spawn::spawn_session(&state, spec).await;
    assert!(
        matches!(failed, Err(crate::spawn::SpawnFailure::Internal(_))),
        "the id is taken"
    );
    let runtime = state.runtime_dir();
    gone_eventually(&agents::session_file_paths(&runtime, &taken)).await;
    state.sessions.kill(&taken).ok();
}

#[tokio::test]
async fn agents_endpoint_lists_catalog_with_installed_and_missing() {
    let state = test_state();
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(PathBuf::from("/bin/echo")),
        Some("2.1.196 (Claude Code)"),
    );
    // Installed but ancient: the npm-era codex predates `codex login`.
    preset_agent(
        &state,
        agents::AgentKind::Codex,
        Ok(PathBuf::from("/bin/echo")),
        Some("0.1.2504161551"),
    );
    preset_agent(
        &state,
        agents::AgentKind::Grok,
        Err("gemini not found (test)".to_string()),
        None,
    );
    preset_agent(
        &state,
        agents::AgentKind::Antigravity,
        Err("agy not found (test)".to_string()),
        None,
    );
    preset_agent(
        &state,
        agents::AgentKind::Cursor,
        Ok(PathBuf::from("/bin/echo")),
        Some("2026.10.14-941492e"),
    );
    // Upstream latest knowledge (agent_updates): newer than claude's
    // install, and known for the uninstalled gemini too.
    for (kind, version) in [
        (agents::AgentKind::Claude, "2.1.207"),
        (agents::AgentKind::Grok, "0.9.0"),
        (agents::AgentKind::Cursor, "2026.10.21-0a1b2c3"),
    ] {
        lock(&state.agent_updates).insert(
            kind,
            agent_updates::AgentLatest {
                version: version.to_string(),
                checked_at: 1_000,
                error: None,
            },
        );
    }

    let (status, list) = request(&state, Method::GET, "/api/v1/agents", None).await;
    assert_eq!(status, StatusCode::OK);
    let list = list.as_array().unwrap();
    assert_eq!(list.len(), 5);
    let ids: Vec<&str> = list.iter().map(|a| a["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["claude", "codex", "agy", "grok", "cursor"]);

    // Installed and current: path + version present, no outdated flag.
    // A known-newer upstream release marks it update_available.
    let claude = &list[0];
    assert_eq!(claude["name"], "Claude Code");
    assert_eq!(claude["enterprise_mcp"], false);
    assert_eq!(claude["installed"], true);
    assert_eq!(claude["path"], "/bin/echo");
    assert_eq!(claude["version"], "2.1.196 (Claude Code)");
    assert!(!claude.as_object().unwrap().contains_key("outdated"));
    assert_eq!(claude["latest_version"], "2.1.207");
    assert_eq!(claude["latest_checked_at"], 1_000);
    assert_eq!(claude["update_available"], true);
    // Windows rows carry the vendor's PowerShell command, for a user who
    // would rather install it themself.
    let posix = cfg!(unix);
    assert!(claude["install"]["command"]
        .as_str()
        .unwrap()
        .starts_with(if posix { "curl " } else { "irm " }));
    assert!(claude["install"]["url"]
        .as_str()
        .unwrap()
        .starts_with("https://"));

    // Installed but legacy (npm-era codex, no `codex login`): flagged so
    // the UI offers the install command as an update. No upstream check has
    // landed for it → no latest fields, and never a guessed update flag.
    let codex = &list[1];
    assert_eq!(codex["installed"], true);
    assert_eq!(codex["outdated"], true);
    assert_eq!(codex["install"]["command"], "npm install -g @openai/codex");
    assert!(!codex.as_object().unwrap().contains_key("latest_version"));
    assert!(!codex.as_object().unwrap().contains_key("update_available"));

    // Not installed but latest known: the info rides along (the row can say
    // what an install would get), never an update flag.
    let grok = &list[3];
    assert_eq!(grok["installed"], false);
    assert_eq!(grok["latest_version"], "0.9.0");
    assert!(!grok.as_object().unwrap().contains_key("update_available"));

    // Not installed: muted row material — no path/version, but the
    // install action and docs link are still there.
    let agy = &list[2];
    assert_eq!(agy["name"], "Antigravity");
    assert_eq!(agy["installed"], false);
    let obj = agy.as_object().unwrap();
    assert!(!obj.contains_key("path"), "{agy}");
    assert!(!obj.contains_key("version"), "{agy}");
    assert!(agy["install"]["command"]
        .as_str()
        .unwrap()
        .contains("antigravity.google"));
    assert!(agy["install"]["url"]
        .as_str()
        .unwrap()
        .starts_with("https://"));

    // Cursor's dated build orders by its date; ACP gives it no curated
    // models and no native view switch.
    let cursor = &list[4];
    assert_eq!(cursor["name"], "Cursor CLI");
    assert_eq!(cursor["version"], "2026.10.14-941492e");
    assert_eq!(cursor["update_available"], true);
    assert_eq!(cursor["managed_install"], true);
    assert_eq!(cursor["view_switchable"], false);
    assert_eq!(cursor["models"], serde_json::json!([]));
    assert_eq!(
        cursor["install"]["command"],
        if posix {
            "curl https://cursor.com/install -fsS | bash"
        } else {
            "irm 'https://cursor.com/install?win32=true' | iex"
        }
    );
}

#[tokio::test]
async fn agent_launcher_endpoints_without_token_are_401() {
    for uri in [
        "/api/v1/agents",
        "/api/v1/agents?refresh=true",
        "/api/v1/agents/claude/sessions?workspace_id=w-x",
        "/api/v1/recents?workspace_id=w-x",
    ] {
        let res = app(test_state())
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED, "{uri}");
    }
    // POST install too: it spawns processes, so auth is not optional.
    let res = app(test_state())
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/agents/codex/install")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"workspace_id":"w-x"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    // The Retry's re-detect runs a login shell: auth, and only catalog agents.
    let res = app(test_state())
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/agents/claude/detect")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    for unknown in ["nope", "gemini"] {
        let (status, _) = request(
            &test_state(),
            Method::POST,
            &format!("/api/v1/agents/{unknown}/detect"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{unknown}");
    }
}

/// Installing and updating are `POST /agents/{id}/setup`'s, a bounded job
/// that runs the daemon's own installer on every platform. Its gates,
/// which never reach the network: 404 unknown agent or workspace, 400 for
/// the retired Gemini (no managed installer), 400 for an update of a copy
/// that is not Chimaera's. The terminal-session verbs that used to install
/// (`POST /agents/{id}/install` and `/update`) are gone; DELETE still
/// uninstalls.
#[tokio::test]
async fn setup_route_gates_and_the_retired_terminal_install_verbs() {
    let state = test_state();
    let ws_id = make_workspace(&state, "install-root").await;
    let setup = |agent: &str, workspace: &str, action: &str| {
        let (state, uri) = (state.clone(), format!("/api/v1/agents/{agent}/setup"));
        let body = serde_json::json!({
            "workspace_id": workspace, "action": action, "request_id": "req-0001",
        });
        async move { request(&state, Method::POST, &uri, Some(body)).await }
    };

    let (status, body) = setup("nope", &ws_id, "install").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = setup("codex", "w-00000000", "install").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = setup("gemini", &ws_id, "install").await;
    assert!(
        status == StatusCode::BAD_REQUEST || status == StatusCode::NOT_FOUND,
        "{status} {body}"
    );

    // The user's own binary is never updated or reinstalled.
    preset_agent(
        &state,
        agents::AgentKind::Codex,
        Ok(PathBuf::from("/usr/local/bin/codex")),
        Some("codex-cli 0.144.1"),
    );
    for action in ["update", "reinstall"] {
        let (status, body) = setup("codex", &ws_id, action).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(
            body["error"].as_str().unwrap().contains("its own copy"),
            "{body}"
        );
    }
    assert!(state.sessions.list().is_empty(), "an install is no session");

    // No catalog row offers a terminal install any more.
    let (_, list) = request(&state, Method::GET, "/api/v1/agents", None).await;
    for row in list.as_array().unwrap() {
        assert!(row.get("installation").is_none(), "{row}");
        assert_eq!(row["managed_install"], row["id"] != "gemini", "{row}");
    }

    for (uri, expected) in [
        (
            "/api/v1/agents/codex/install",
            StatusCode::METHOD_NOT_ALLOWED,
        ),
        ("/api/v1/agents/codex/update", StatusCode::NOT_FOUND),
    ] {
        let (status, body) = request(
            &state,
            Method::POST,
            uri,
            Some(serde_json::json!({"workspace_id": ws_id})),
        )
        .await;
        assert_eq!(status, expected, "{uri}: {body}");
    }
}

/// Settings opened from Home has no workspace: setup and sign-in then target
/// the host this daemon runs on. An absent or null `workspace_id` passes the
/// workspace gate: setup stops at the next gate (the user's own copy), never
/// at "no such workspace", and a sign-in starts with a null `workspace_id`
/// on its record. A named workspace that is gone still answers 404, and auth
/// still applies.
#[tokio::test]
async fn setup_and_sign_in_need_no_workspace() {
    let state = test_state();
    preset_agent(
        &state,
        agents::AgentKind::Codex,
        Ok(PathBuf::from("/usr/local/bin/codex")),
        Some("codex-cli 0.144.1"),
    );
    for body in [
        serde_json::json!({"action": "update", "request_id": "req-home-1"}),
        serde_json::json!({"workspace_id": null, "action": "update", "request_id": "req-home-2"}),
    ] {
        let (status, body) = request(
            &state,
            Method::POST,
            "/api/v1/agents/codex/setup",
            Some(body),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(
            body["error"].as_str().unwrap().contains("its own copy"),
            "{body}"
        );
    }

    // A preset path that does not exist: the login fails to start without
    // ever reaching an agent CLI on the test host.
    let missing = test_dir("signin-no-workspace").join("claude");
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(missing),
        Some("9.9.9 (Claude Code)"),
    );
    let (status, body) = request(
        &state,
        Method::POST,
        "/api/v1/agents/claude/sign-in",
        Some(serde_json::json!({"workspace_id": "w-00000000", "request_id": "r-home-0"})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, started) = request(
        &state,
        Method::POST,
        "/api/v1/agents/claude/sign-in",
        Some(serde_json::json!({"request_id": "r-home-1"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{started}");
    assert_eq!(started["id"], "r-home-1");
    assert!(started["workspace_id"].is_null(), "{started}");
    let _ = request(
        &state,
        Method::DELETE,
        "/api/v1/agents/claude/sign-in/r-home-1",
        None,
    )
    .await;

    for uri in [
        "/api/v1/agents/codex/setup",
        "/api/v1/agents/claude/sign-in",
    ] {
        let res = app(state.clone())
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(uri)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"action":"install","request_id":"r-0"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED, "{uri}");
    }
}

/// The scheme theme fills the gap in the generated claude settings —
/// and steps aside when the user's own settings.json picks a theme.
#[tokio::test]
async fn claude_theme_fills_gap_in_generated_settings() {
    let user_settings_dir = test_dir("user-claude");
    let data = test_dir("data");
    let config = data.join("config");
    let mut state = AppState::new(
        "test-token".to_string(),
        "testhost".to_string(),
        4242,
        0,
        data,
        config,
    );
    state.claude_settings_path = user_settings_dir.join("settings.json");
    let state = Arc::new(state);
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(sleeping_agent("theme-bin")),
        None,
    );
    let ws_id = make_workspace(&state, "theme-root").await;

    let generated_settings = |session: &serde_json::Value| -> serde_json::Value {
        let id = session["id"].as_str().unwrap();
        let path = state
            .runtime_dir()
            .join("agents")
            .join(format!("{id}-settings.json"));
        let value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        state.sessions.kill(id).ok();
        value
    };

    // No user theme anywhere: the client scheme lands in the settings.
    let (status, session) = request(
        &state,
        Method::POST,
        "/api/v1/sessions",
        Some(serde_json::json!({
            "workspace_id": ws_id, "kind": "agent", "theme": "light",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{session}");
    let value = generated_settings(&session);
    assert_eq!(value["theme"], "light");
    assert_eq!(
        value["hooks"]["Stop"][0]["hooks"][0]["type"], "http",
        "the theme merges into the SAME file the hooks ride"
    );

    // No theme in the body: the default scheme is dark.
    let (_, session) = request(
        &state,
        Method::POST,
        "/api/v1/sessions",
        Some(serde_json::json!({"workspace_id": ws_id, "kind": "agent"})),
    )
    .await;
    assert_eq!(generated_settings(&session)["theme"], "dark");

    // The user set a theme in their own settings.json: hands off.
    std::fs::write(
        &state.claude_settings_path,
        r#"{"theme": "dark", "tui": "fullscreen"}"#,
    )
    .unwrap();
    let (_, session) = request(
        &state,
        Method::POST,
        "/api/v1/sessions",
        Some(serde_json::json!({
            "workspace_id": ws_id, "kind": "agent", "theme": "light",
        })),
    )
    .await;
    assert!(
        generated_settings(&session).get("theme").is_none(),
        "an explicit user theme is never overridden"
    );
}

/// GET /api/v1/agents flags managed installs: `managed: true` when the
/// resolved binary lives under ~/.chimaera/agents, and
/// `managed_install` says whether POST install has a curated recipe.
#[tokio::test]
async fn agents_rows_flag_managed_installs() {
    let state = test_state();
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(PathBuf::from("/Users/u/.local/bin/claude")),
        Some("2.1.202 (Claude Code)"),
    );
    // A managed codex: resolved through the ~/.chimaera/agents/bin swap.
    preset_agent(
        &state,
        agents::AgentKind::Codex,
        Ok(state.managed_root.join("bin/codex")),
        Some("codex-cli 0.142.5"),
    );
    preset_agent(
        &state,
        agents::AgentKind::Gemini,
        Err("gemini not found (test)".to_string()),
        None,
    );
    preset_agent(
        &state,
        agents::AgentKind::Antigravity,
        Err("agy not found (test)".to_string()),
        None,
    );

    let (status, list) = request(&state, Method::GET, "/api/v1/agents", None).await;
    assert_eq!(status, StatusCode::OK);
    let list = list.as_array().unwrap();
    let row = |id: &str| {
        list.iter()
            .find(|a| a["id"] == id)
            .unwrap_or_else(|| panic!("{id} row missing"))
            .clone()
    };

    // The user's own claude: installed, not managed. Every platform,
    // Windows included, offers the managed install.
    let claude = row("claude");
    assert_eq!(claude["installed"], true);
    assert!(!claude.as_object().unwrap().contains_key("managed"));
    assert_eq!(claude["managed_install"], true);
    // The managed codex: flagged per the pinned API contract.
    let codex = row("codex");
    assert_eq!(codex["installed"], true);
    assert_eq!(codex["managed"], true);
    assert_eq!(codex["managed_install"], true);
    assert!(
        list.iter().all(|a| a["id"] != "gemini"),
        "legacy Gemini must not reappear in the new-agent picker"
    );
    assert_eq!(row("grok")["managed_install"], true);
    assert_eq!(row("agy")["managed_install"], true);

    // Sign-in (additive): the CLI's own verdict, unknown for a preset path
    // that runs no status command, null when not installed; every row says
    // how it signs in from the app.
    assert!(claude["signed_in"].is_null());
    assert_eq!(claude["sign_in"]["how"], "browser");
    assert_eq!(claude["sign_in"]["accepts_code"], true);
    assert_eq!(claude["sign_in"]["command"], "claude auth login");
    assert!(claude["sign_in"]["operation"].is_null());
    assert_eq!(codex["sign_in"]["how"], "browser");
    assert_eq!(codex["sign_in"]["command"], "codex login --device-auth");
    assert_eq!(row("agy")["sign_in"]["how"], "browser");
    assert_eq!(row("agy")["sign_in"]["accepts_code"], true);
    assert!(row("agy")["signed_in"].is_null());
    assert_eq!(row("cursor")["sign_in"]["command"], "cursor-agent login");
}

/// A chat that died at startup for want of a login is started again, in
/// place, when that agent's sign-in lands — the same session id, a second
/// life in the same journal — and a chat of another agent is left alone.
#[tokio::test]
async fn a_landed_sign_in_relaunches_the_chats_that_waited_on_it() {
    let state = test_state();
    let ws = make_workspace(&state, "signin-relaunch").await;
    // Signed out: the fake refuses at startup with claude's own words.
    let bin = FakeAgent {
        fail_with: Some("Not logged in · Please run /login".into()),
        ..Default::default()
    }
    .write("signin-relaunch-bin");
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(bin.clone()),
        Some("9.9.9-fake"),
    );
    let (status, row) = request(
        &state,
        Method::POST,
        "/api/v1/sessions",
        Some(serde_json::json!({"workspace_id": ws, "kind": "agent", "ui": "chat"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{row}");
    let id = row["id"].as_str().unwrap().to_string();
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            let dead = state.chat.get(&id).is_some_and(|c| !c.alive);
            let flagged = lock(&state.agents)
                .get(&id)
                .is_some_and(|r| r.signed_out_at_start);
            if dead && flagged {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the startup failure settles and is read as a sign-in one");

    // The login lands: the same executable now answers the handshake.
    FakeAgent::default().rewrite(&bin);
    assert_eq!(
        chat::relaunch_after_sign_in(state.clone(), agents::AgentKind::Claude).await,
        1
    );
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while !state.chat.get(&id).is_some_and(|c| c.alive) {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the chat lives again under the same id");
    assert!(
        !lock(&state.agents).get(&id).unwrap().signed_out_at_start,
        "the relaunch clears the mark"
    );
    // Nothing waits any more: a second landing does nothing.
    assert_eq!(
        chat::relaunch_after_sign_in(state.clone(), agents::AgentKind::Claude).await,
        0
    );
    assert_eq!(
        chat::relaunch_after_sign_in(state.clone(), agents::AgentKind::Codex).await,
        0
    );
}

/// A live chat that waited on a sign-in is started again in place when the
/// login lands; one mid-turn is not interrupted but relaunches when that
/// turn ends; a chat spawned while the cached verdict said signed out
/// carries the mark from the start.
#[tokio::test]
async fn a_live_chat_that_waited_on_a_sign_in_is_relaunched_now_or_after_its_turn() {
    let state = test_state();
    let ws = make_workspace(&state, "signin-live").await;
    let bin = write_fake_claude("signin-live-fake");
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(bin.clone()),
        Some("9.9.9-fake"),
    );
    // The CLI said signed out a moment ago: the chat is marked at spawn.
    agent_auth::preset_verdict(&state, agents::AgentKind::Claude, &bin, Some(false));
    let (status, row) = request(
        &state,
        Method::POST,
        "/api/v1/sessions",
        Some(serde_json::json!({"workspace_id": ws, "kind": "agent", "ui": "chat"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{row}");
    let id = row["id"].as_str().unwrap().to_string();
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while !state.chat.get(&id).is_some_and(|c| c.alive) {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the fake handshakes");
    assert!(
        lock(&state.agents).get(&id).unwrap().signed_out_at_start,
        "spawned while the verdict said signed out"
    );
    let first = state.chat.get(&id).unwrap().created_at_ms;

    // Mid-turn (a real turn through the session's own pump): not
    // interrupted, but due once the turn ends.
    use chimaera_agent::model::{AgentEvent, Usage};
    state
        .chat
        .annotate(
            &id,
            AgentEvent::TurnStarted {
                turn_id: "t1".into(),
            },
        )
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !state
            .chat
            .input_activity(&id)
            .is_some_and(|(carry, _)| carry.turn_in_flight)
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the turn is in flight");
    assert_eq!(
        chat::relaunch_after_sign_in(state.clone(), agents::AgentKind::Claude).await,
        0
    );
    {
        let agents = lock(&state.agents);
        let record = agents.get(&id).unwrap();
        assert!(!record.signed_out_at_start);
        assert!(record.relaunch_after_turn, "due when the turn ends");
    }
    assert_eq!(
        state.chat.get(&id).unwrap().created_at_ms,
        first,
        "not respawned mid-turn"
    );
    state
        .chat
        .annotate(
            &id,
            AgentEvent::TurnCompleted {
                turn_id: "t1".into(),
                usage: Usage::default(),
            },
        )
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while !state
            .chat
            .get(&id)
            .is_some_and(|c| c.alive && c.created_at_ms != first)
        {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("relaunched in place once the turn ended");
    assert!(!lock(&state.agents).get(&id).unwrap().relaunch_after_turn);
    let first = state.chat.get(&id).unwrap().created_at_ms;

    // Idle and marked again: a second life under the same id.
    lock(&state.agents).get_mut(&id).unwrap().state = agent_state::AgentState::Finished;
    lock(&state.agents)
        .get_mut(&id)
        .unwrap()
        .signed_out_at_start = true;
    assert_eq!(
        chat::relaunch_after_sign_in(state.clone(), agents::AgentKind::Claude).await,
        1
    );
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while !state
            .chat
            .get(&id)
            .is_some_and(|c| c.alive && c.created_at_ms != first)
        {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("relaunched alive under the same id");
    assert!(!lock(&state.agents).get(&id).unwrap().signed_out_at_start);
}

/// A chat whose agent says its account's limit is reached is signed in the
/// whole time, so nothing marked it as waiting on a login. A sign-in that
/// lands (another account, from any card) starts it again in place all the
/// same, and the journal says the new life is a sign-in's — the marker the
/// chat reads to drop what the old process said about its account. A chat
/// under no limit is left running.
#[tokio::test]
async fn a_landed_sign_in_relaunches_a_chat_stalled_at_its_limit() {
    use chimaera_agent::model::{AgentEvent, SessionUi};
    let state = test_state();
    let ws = make_workspace(&state, "signin-limit").await;
    let bin = write_fake_claude("signin-limit-fake");
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(bin.clone()),
        Some("9.9.9-fake"),
    );
    agent_auth::preset_verdict(&state, agents::AgentKind::Claude, &bin, Some(true));
    let mut ids = Vec::new();
    for _ in 0..2 {
        let (status, row) = request(
            &state,
            Method::POST,
            "/api/v1/sessions",
            Some(serde_json::json!({"workspace_id": ws, "kind": "agent", "ui": "chat"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{row}");
        ids.push(row["id"].as_str().unwrap().to_string());
    }
    let (stalled, fine) = (ids[0].clone(), ids[1].clone());
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while !ids
            .iter()
            .all(|id| state.chat.get(id).is_some_and(|c| c.alive))
        {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the fakes handshake");
    assert!(
        !lock(&state.agents)
            .get(&stalled)
            .unwrap()
            .signed_out_at_start
    );
    let first = state.chat.get(&stalled).unwrap().created_at_ms;
    let untouched = state.chat.get(&fine).unwrap().created_at_ms;

    // The agent's own telemetry, through the session's pump.
    let limit = |limit_reached| AgentEvent::RateLimit {
        utilization: if limit_reached { 100.0 } else { 12.0 },
        // Far ahead: the limit is still in force when the sign-in lands.
        resets_at: Some("99999999999".into()),
        label: Some("session limit".into()),
        limit_reached,
        windows: Vec::new(),
    };
    state.chat.annotate(&stalled, limit(true)).unwrap();
    // Reached, then a request that went through: latest wins, not stalled.
    state.chat.annotate(&fine, limit(true)).unwrap();
    state.chat.annotate(&fine, limit(false)).unwrap();
    // Off the reactor: a replay that reaches the journal file waits on its
    // writer.
    let journal = |id: &str| {
        let (state, id) = (state.clone(), id.to_string());
        async move {
            tokio::task::spawn_blocking(move || {
                state
                    .chat
                    .attach(&id, 0)
                    .map(|a| a.replay)
                    .unwrap_or_default()
            })
            .await
            .unwrap()
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let seen = journal(&fine)
                .await
                .iter()
                .filter(|e| matches!(e.ev, AgentEvent::RateLimit { .. }))
                .count()
                == 2;
            if seen && lock(&state.agents).get(&stalled).unwrap().limit_reached {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the limit folds onto the records");
    assert!(!lock(&state.agents).get(&fine).unwrap().limit_reached);

    assert_eq!(
        chat::relaunch_after_sign_in(state.clone(), agents::AgentKind::Claude).await,
        1,
        "only the chat at its limit"
    );
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while !state
            .chat
            .get(&stalled)
            .is_some_and(|c| c.alive && c.created_at_ms != first)
        {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("relaunched alive under the same id");
    {
        let agents = lock(&state.agents);
        let record = agents.get(&stalled).unwrap();
        assert!(
            !record.limit_reached,
            "the new process has said nothing yet"
        );
        assert!(!record.relaunch_for_sign_in, "one-shot");
    }
    let replay = journal(&stalled).await;
    assert!(
        replay.iter().any(|e| matches!(
            e.ev,
            AgentEvent::ModeSwitch {
                to: SessionUi::Chat,
                sign_in: true
            }
        )),
        "the relaunch is journaled as a sign-in's"
    );
    assert_eq!(
        state.chat.get(&fine).unwrap().created_at_ms,
        untouched,
        "a chat under no limit keeps its process"
    );
    assert!(journal(&fine)
        .await
        .iter()
        .all(|e| !matches!(e.ev, AgentEvent::ModeSwitch { .. })));
}

#[cfg(unix)]
/// The sign-in routes' happy path against a scripted CLI: start answers
/// running, the page shows up, a repeated start joins, cancel ends it, and
/// the catalog row names the operation throughout.
#[tokio::test]
async fn sign_in_routes_show_the_page_join_a_repeat_and_cancel() {
    use std::os::unix::fs::PermissionsExt;
    let state = test_state();
    let ws = make_workspace(&state, "signin-routes").await;
    let bin = test_dir("signin-routes-bin").join("claude");
    std::fs::write(
        &bin,
        "#!/bin/sh\ncase \"$1 $2\" in\n'auth status') echo '{\"loggedIn\": false}'; exit 1 ;;\n'auth login') echo 'visit: https://claude.com/cai/oauth/authorize?code=true&state=t'; sleep 60 ;;\n*) echo '9.9.9 (Claude Code)' ;;\nesac\n",
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(bin.clone()),
        Some("9.9.9 (Claude Code)"),
    );
    let (status, started) = request(
        &state,
        Method::POST,
        "/api/v1/agents/claude/sign-in",
        Some(serde_json::json!({"workspace_id": ws, "request_id": "r-1"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{started}");
    assert_eq!(started["phase"], "running");
    assert_eq!(started["accepts_code"], true);
    let page = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            let (_, now) =
                request(&state, Method::GET, "/api/v1/agents/claude/sign-in", None).await;
            if now["operation"]["url"].is_string() {
                return now;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the login's page reaches the wire");
    assert_eq!(
        page["operation"]["url"],
        "https://claude.com/cai/oauth/authorize?code=true&state=t"
    );
    assert!(
        page["operation"].get("output").is_none(),
        "raw output never reaches the wire"
    );
    // A repeated click joins. Asked from a chat (`/login` while the login
    // runs), that chat waits on the login too.
    lock(&state.agents).insert(
        "s-join".into(),
        agent_state::AgentRecord::new("key".into(), agents::AgentKind::Claude),
    );
    let (_, again) = request(
        &state,
        Method::POST,
        "/api/v1/agents/claude/sign-in",
        Some(serde_json::json!({"workspace_id": ws, "request_id": "r-2", "session_id": "s-join"})),
    )
    .await;
    assert_eq!(again["id"], "r-1");
    assert!(
        lock(&state.agents)
            .get("s-join")
            .unwrap()
            .signed_out_at_start
    );
    let (_, list) = request(&state, Method::GET, "/api/v1/agents", None).await;
    let claude = list
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == "claude")
        .unwrap();
    assert_eq!(claude["sign_in"]["operation"]["id"], "r-1");
    assert_eq!(claude["sign_in"]["operation"]["running"], true);
    // Cancel ends it, generation-scoped.
    let (status, _) = request(
        &state,
        Method::DELETE,
        "/api/v1/agents/claude/sign-in/r-2",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, cancelled) = request(
        &state,
        Method::DELETE,
        "/api/v1/agents/claude/sign-in/r-1",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cancelled["phase"], "cancelling");
    let done = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            let (_, now) =
                request(&state, Method::GET, "/api/v1/agents/claude/sign-in", None).await;
            if now["operation"]["phase"] == "cancelled" {
                return now;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("cancel settles");
    assert!(
        done["operation"]["url"].is_null(),
        "a finished page is stale"
    );
    assert!(
        state.sessions.list().is_empty(),
        "a sign-in is never a session"
    );
}

/// A sign-in is one bounded operation per agent behind
/// `/agents/{id}/sign-in`: unknown agents 404, a start needs an installed
/// agent and an open workspace, and the catalog row names the operation.
#[tokio::test]
async fn sign_in_routes_refuse_what_they_must_and_the_catalog_names_the_operation() {
    let state = test_state();
    preset_agent(
        &state,
        agents::AgentKind::Cursor,
        Err("cursor-agent not found (test)".to_string()),
        None,
    );
    let (status, _) = request(&state, Method::GET, "/api/v1/agents/nope/sign-in", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, body) = request(&state, Method::GET, "/api/v1/agents/cursor/sign-in", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["installed"], false);
    assert!(body["signed_in"].is_null());
    assert_eq!(body["how"], "browser");
    assert!(body["operation"].is_null());

    // No such workspace: refused before anything runs.
    let (status, body) = request(
        &state,
        Method::POST,
        "/api/v1/agents/cursor/sign-in",
        Some(serde_json::json!({"workspace_id": "missing", "request_id": "r-1"})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body["error"].as_str().unwrap().contains("workspace"));
    let (status, _) = request(
        &state,
        Method::POST,
        "/api/v1/agents/cursor/sign-in",
        Some(serde_json::json!({"workspace_id": "missing", "request_id": "bad id!"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = request(
        &state,
        Method::DELETE,
        "/api/v1/agents/cursor/sign-in/r-1",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "nothing to cancel yet");
    let (status, _) = request(
        &state,
        Method::POST,
        "/api/v1/agents/cursor/sign-in/r-1/code",
        Some(serde_json::json!({"code": "ABCD-1234"})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "no sign-in reads a code yet");
}

/// Rebuilding the shims (after an install) keeps every agent's found
/// executable: a dropped hit is re-probed through the login shell, and on a
/// slow host one install made every agent read "couldn't check".
#[test]
fn a_shim_rebuild_keeps_every_found_executable() {
    let state = test_state();
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok("/fixture/claude".into()),
        None,
    );
    runtimes::regenerate_shims(&state);
    assert!(lock(&state.agent_bins).contains_key(&agents::AgentKind::Claude));
}

#[cfg(unix)]
/// A detection miss is served for a short window, to the catalog read only:
/// a spawn probes, a refresh probes, a hit is never shadowed, and a refresh
/// whose probe misses keeps a hit that still validates.
#[tokio::test]
async fn a_cached_miss_serves_only_catalog_reads_and_never_shadows_a_hit() {
    use std::os::unix::fs::PermissionsExt;
    let state = test_state();
    let kind = agents::AgentKind::Grok;
    let stamp = |state: &Arc<AppState>, reason: &str, at: std::time::Instant| {
        lock(&state.agent_misses).insert(kind, (reason.into(), at));
    };

    // The catalog read serves it, with the recorded reason.
    stamp(&state, "grok not found (test)", std::time::Instant::now());
    let miss = launcher::detect_for_catalog(&state, kind, false).await;
    assert_eq!(
        miss.path.as_ref().err().map(String::as_str),
        Some("grok not found (test)")
    );
    assert!(miss.version.is_none() && !miss.managed && !miss.explicit);
    // A spawn's read probes instead (whatever this host has, never the stamp).
    let probed = launcher::detect(&state, kind, false).await;
    assert_ne!(
        probed.path.as_ref().err().map(String::as_str),
        Some("grok not found (test)"),
        "a spawn never acts on a cached miss"
    );
    // A refresh sees past it too.
    stamp(&state, "stale", std::time::Instant::now());
    lock(&state.agent_bins).remove(&kind);
    let refreshed = launcher::detect_for_catalog(&state, kind, true).await;
    assert_ne!(
        refreshed.path.as_ref().err().map(String::as_str),
        Some("stale")
    );
    // An expired stamp is not served either.
    stamp(
        &state,
        "expired",
        std::time::Instant::now()
            .checked_sub(launcher::MISS_TTL)
            .unwrap_or_else(std::time::Instant::now),
    );
    lock(&state.agent_bins).remove(&kind);
    let later = launcher::detect_for_catalog(&state, kind, false).await;
    assert_ne!(
        later.path.as_ref().err().map(String::as_str),
        Some("expired")
    );

    // A hit is never shadowed by a stamp, and a refresh whose probe misses
    // (the login shell can't see this fake) keeps the still-valid hit and
    // records no miss over it.
    let dir = test_dir("miss-hit");
    let bin = dir.join("grok");
    std::fs::write(&bin, "#!/bin/sh\necho 'grok 9.9.9'\n").unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    preset_agent(&state, kind, Ok(bin.clone()), Some("grok 9.9.9"));
    stamp(&state, "shadow", std::time::Instant::now());
    let hit = launcher::detect_for_catalog(&state, kind, false).await;
    assert_eq!(hit.path.as_deref().ok(), Some(bin.as_path()));
    lock(&state.agent_misses).remove(&kind);
    let kept = launcher::detect_for_catalog(&state, kind, true).await;
    assert!(
        kept.path.is_ok(),
        "a refresh never turns a valid hit into a miss"
    );
    assert!(
        lock(&state.agent_misses).get(&kind).is_none(),
        "no miss is stamped while a validating hit exists"
    );
}

/// The two explicit "look again" moments forget every cached miss: a changed
/// `agents.<id>.path` through the settings route, and Extensions' re-check.
#[tokio::test]
async fn a_changed_agent_path_and_an_extensions_recheck_forget_cached_misses() {
    let state = test_state();
    let kind = agents::AgentKind::Grok;
    lock(&state.agent_misses).insert(kind, ("x".into(), std::time::Instant::now()));
    let (status, _) = request(
        &state,
        Method::PUT,
        "/api/v1/settings",
        Some(serde_json::json!({"agents.grok.path": "/nonexistent/grok"})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(
        lock(&state.agent_misses).is_empty(),
        "the settings route forgets misses"
    );

    lock(&state.agent_misses).insert(kind, ("x".into(), std::time::Instant::now()));
    agent_probe::refresh_probes(&state).await;
    assert!(
        lock(&state.agent_misses).is_empty(),
        "Check again forgets misses"
    );
}

#[tokio::test]
async fn create_codex_agent_is_plain_tui_with_agent_kind() {
    let state = test_state();
    preset_agent(&state, agents::AgentKind::Codex, Ok(quick_exit_bin()), None);
    let root = test_dir("codex-spawn");
    let (_, ws) = request(
        &state,
        Method::POST,
        "/api/v1/workspaces",
        Some(serde_json::json!({"root": root.to_string_lossy()})),
    )
    .await;
    let (status, session) = request(
        &state,
        Method::POST,
        "/api/v1/sessions",
        Some(serde_json::json!({
            "workspace_id": ws["id"], "kind": "agent",
            "agent": "codex", "model": "o4-mini",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{session}");
    assert_eq!(session["kind"], "agent");
    assert_eq!(session["agent_kind"], "codex");
    // Hook-driven state is claude-only: codex reads as the honest
    // unknown dot, named after its binary until an OSC title lands.
    assert_eq!(session["agent_state"], "unknown");
    assert_eq!(session["display_name"], "codex");
    // No hook settings file was generated (hooks are claude-only).
    let id = session["id"].as_str().unwrap();
    let settings_path = state
        .runtime_dir()
        .join("agents")
        .join(format!("{id}-settings.json"));
    assert!(!settings_path.exists(), "codex must not get hook settings");
}

/// An Antigravity terminal resumes by id (`--conversation`) and carries its
/// session settings; its statusLine names the conversation, and once it has
/// one, and chat runs `agy acp` (from AGY_CLI_CHAT_MIN), the row offers the
/// switch to chat. The fake agy records its argv.
#[cfg(unix)] // a sh stand-in for agy
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agy_terminal_resumes_by_id_and_switches_once_its_conversation_is_known() {
    use std::os::unix::fs::PermissionsExt;
    let state = test_state();
    let dir = test_dir("agy-terminal-resume");
    let argv_file = dir.join("argv.txt");
    let fake = dir.join("agy");
    std::fs::write(
        &fake,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}.tmp'\nmv '{0}.tmp' '{0}'\nexec sleep 600\n",
            argv_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    preset_agent(
        &state,
        agents::AgentKind::Antigravity,
        Ok(fake.clone()),
        Some("1.5.18"),
    );
    let (_, ws) = request(
        &state,
        Method::POST,
        "/api/v1/workspaces",
        Some(serde_json::json!({"root": dir.to_string_lossy()})),
    )
    .await;
    let argv_of = || async {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            if let Ok(argv) = std::fs::read_to_string(&argv_file) {
                let _ = std::fs::remove_file(&argv_file);
                break argv.lines().map(str::to_string).collect::<Vec<_>>();
            }
            assert!(tokio::time::Instant::now() < deadline, "agy never started");
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    };

    let (status, session) = request(
        &state,
        Method::POST,
        "/api/v1/sessions",
        Some(serde_json::json!({
            "workspace_id": ws["id"], "kind": "agent", "agent": "agy",
            "resume": "conv-1",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{session}");
    let id = session["id"].as_str().unwrap().to_string();
    let argv = argv_of().await;
    let settings = agents::settings_path(&state.runtime_dir(), &id);
    assert_eq!(
        argv,
        [
            "--settings".to_string(),
            settings.to_string_lossy().into_owned(),
            "--conversation".into(),
            "conv-1".into(),
        ]
    );
    let written: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
    assert_eq!(written["statusLine"]["stack_with_default"], true);
    // Resumed: the id is known, and `agy acp` serves chat at 1.5.18.
    assert_eq!(session_entry(&state, &id).await["view_switchable"], true);

    // A fresh terminal: no id until its statusLine names one.
    let (_, session) = request(
        &state,
        Method::POST,
        "/api/v1/sessions",
        Some(serde_json::json!({"workspace_id": ws["id"], "kind": "agent", "agent": "agy"})),
    )
    .await;
    let fresh = session["id"].as_str().unwrap().to_string();
    assert!(!argv_of().await.iter().any(|a| a == "--conversation"));
    assert_eq!(
        session_entry(&state, &fresh).await["view_switchable"],
        false
    );
    let key = crate::lock(&state.agents)[&fresh].key.clone();
    let statusline = |conversation: &str| {
        serde_json::json!({
            "conversation_id": conversation,
            "transcript_path": "/h/.gemini/antigravity/brain/.system_generated/logs/transcript.jsonl",
            "model": {"id": "Gemini 4 Neon (High)", "display_name": "Gemini 4 Neon (High)"},
            "context_window": {"used_percentage": 3},
        })
    };
    let (status, _) = request(
        &state,
        Method::POST,
        &format!("/api/v1/agent-events/{fresh}?key={key}&event=statusline"),
        Some(statusline("")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        session_entry(&state, &fresh).await["view_switchable"],
        false
    );
    request(
        &state,
        Method::POST,
        &format!("/api/v1/agent-events/{fresh}?key={key}&event=statusline"),
        Some(statusline("conv-2")),
    )
    .await;
    let row = session_entry(&state, &fresh).await;
    assert_eq!(row["view_switchable"], true);
    assert_eq!(row["usage"]["context_pct"], 3);
    let record = crate::lock(&state.agents)[&fresh].clone();
    assert_eq!(record.resume_id().as_deref(), Some("conv-2"));
    // agy's transcript_path is not a per-conversation file: never recorded.
    assert_eq!(record.transcript_path, None);

    // Below AGY_CLI_CHAT_MIN chat runs the standalone server, which keeps
    // its own store: no switch, id or not.
    preset_agent(
        &state,
        agents::AgentKind::Antigravity,
        Ok(fake.clone()),
        Some("1.5.12"),
    );
    let (_, session) = request(
        &state,
        Method::POST,
        "/api/v1/sessions",
        Some(serde_json::json!({
            "workspace_id": ws["id"], "kind": "agent", "agent": "agy",
            "resume": "conv-3",
        })),
    )
    .await;
    let old = session["id"].as_str().unwrap().to_string();
    argv_of().await;
    assert_eq!(session_entry(&state, &old).await["view_switchable"], false);
    for id in [id, fresh, old] {
        let _ = state.sessions.kill(&id);
    }
}

#[tokio::test]
async fn create_agent_validates_agent_model_and_resume() {
    let state = test_state();
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(quick_exit_bin()),
        None,
    );
    preset_agent(&state, agents::AgentKind::Codex, Ok(quick_exit_bin()), None);
    let root = test_dir("agent-validate");
    let (_, ws) = request(
        &state,
        Method::POST,
        "/api/v1/workspaces",
        Some(serde_json::json!({"root": root.to_string_lossy()})),
    )
    .await;
    let sessions_body = |extra: serde_json::Value| {
        let mut body = serde_json::json!({"workspace_id": ws["id"], "kind": "agent"});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        body
    };

    // Unknown agent id: 400.
    let (status, err) = request(
        &state,
        Method::POST,
        "/api/v1/sessions",
        Some(sessions_body(serde_json::json!({"agent": "pi"}))),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(err["error"].as_str().unwrap().contains("unknown agent"));

    // Codex resume is supported too: the launcher maps it to the native
    // `codex resume <thread-id>` subcommand.
    let (status, session) = request(
        &state,
        Method::POST,
        "/api/v1/sessions",
        Some(sessions_body(
            serde_json::json!({"agent": "codex", "resume": "abc"}),
        )),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{session}");
    assert_eq!(session["agent_kind"], "codex");

    // Agents with no native resume contract are still rejected before binary
    // lookup, with a capability-specific explanation.
    let (status, err) = request(
        &state,
        Method::POST,
        "/api/v1/sessions",
        Some(sessions_body(
            serde_json::json!({"agent": "gemini", "resume": "abc"}),
        )),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(err["error"].as_str().unwrap().contains("not supported"));

    // Flag-shaped model/resume values: 400, never argv.
    for field in ["model", "resume"] {
        let (status, err) = request(
            &state,
            Method::POST,
            "/api/v1/sessions",
            Some(sessions_body(
                serde_json::json!({field: "--dangerously-skip-permissions"}),
            )),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}");
        assert!(
            err["error"].as_str().unwrap().contains("invalid"),
            "{field}"
        );
    }

    // A not-installed agent is a 409 with its own install hint.
    preset_agent(
        &state,
        agents::AgentKind::Codex,
        Err("codex not found via login shell (test)".to_string()),
        None,
    );
    let (status, err) = request(
        &state,
        Method::POST,
        "/api/v1/sessions",
        Some(sessions_body(serde_json::json!({"agent": "codex"}))),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(err["error"].as_str().unwrap().contains("codex not found"));

    // Valid model + resume for claude spawns (argv is unit-tested in
    // launcher::tests; the API can't observe the child's argv).
    let (status, session) = request(
        &state,
        Method::POST,
        "/api/v1/sessions",
        Some(sessions_body(serde_json::json!({
            "model": "opus",
            "resume": "5e0d64b2-abcd-abcd-abcd-000000000000",
        }))),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{session}");
    assert_eq!(session["agent_kind"], "claude");
    let settings_path = state
        .runtime_dir()
        .join("agents")
        .join(format!("{}-settings.json", session["id"].as_str().unwrap()));
    assert!(settings_path.exists(), "claude keeps hook injection");
    std::fs::remove_file(&settings_path).ok();
}

#[tokio::test]
async fn agent_events_rejects_bad_key_and_unknown_session() {
    let state = test_state();
    let id = inject_agent(&state, "right-key");

    let payload = serde_json::json!({"hook_event_name": "Stop"});
    assert_eq!(
        post_hook(&state, &id, "wrong-key", payload.clone()).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post_hook(&state, &id, "", payload.clone()).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post_hook(&state, "s-00000000", "right-key", payload.clone()).await,
        StatusCode::NOT_FOUND
    );
    // A bad key must not change state.
    assert_eq!(session_entry(&state, &id).await["agent_state"], "unknown");
    // The right key works.
    assert_eq!(
        post_hook(&state, &id, "right-key", payload).await,
        StatusCode::OK
    );
    assert_eq!(session_entry(&state, &id).await["agent_state"], "finished");
    state.sessions.kill(&id).ok();
}

/// The cluster context rides the session's own SessionStart: once at a
/// start, again after a compaction or a clear (which lose it), never for a
/// subagent's hook, and not again at the next prompt once delivered.
#[tokio::test]
async fn the_cluster_context_rides_session_start_once_and_after_a_lost_context() {
    let state = test_state();
    state.compute.assume_login_node();
    let id = inject_agent(&state, "kc");
    let context = |payload: serde_json::Value| {
        let (state, id) = (state.clone(), id.clone());
        async move {
            let (status, out) = request(
                &state,
                Method::POST,
                &format!("/api/v1/agent-events/{id}?key=kc"),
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
    let start =
        |source: &str| serde_json::json!({"hook_event_name": "SessionStart", "source": source});
    let login_node = "shared login node";

    // A subagent's SessionStart takes nothing of the session's.
    let mut sub = start("startup");
    sub["agent_id"] = "sub-1".into();
    sub["agent_type"] = "Explore".into();
    assert_eq!(context(sub).await, "");
    assert!(!lock(&state.agents)[&id].compute_ctx_delivered);

    assert!(context(start("startup")).await.contains(login_node));
    assert!(lock(&state.agents)[&id].compute_ctx_delivered);
    assert_eq!(context(start("resume")).await, "");
    assert_eq!(
        context(serde_json::json!({"hook_event_name": "UserPromptSubmit", "prompt": "go"})).await,
        ""
    );
    assert!(context(start("compact")).await.contains(login_node));
    assert!(context(start("clear")).await.contains(login_node));
    state.sessions.kill(&id).ok();
}

/// A chat's turn ends are the protocol's: the `Interrupt` hook it also
/// fires (through the same `--settings`) is no turn end there, since it can
/// land after a Send now's next turn opened. It moves no state and clears
/// none of what that turn is doing; other hooks still do.
#[tokio::test]
async fn interrupt_hook_moves_only_a_terminals_state() {
    let state = test_state();
    let id = "s-chat-only".to_string();
    lock(&state.agents).insert(
        id.clone(),
        agents::AgentRecord::new("k".into(), agents::AgentKind::Claude),
    );
    // The next turn under way: a prompt, a subagent, a tool it waits on.
    for hook in [
        serde_json::json!({"hook_event_name": "UserPromptSubmit", "prompt": "go"}),
        serde_json::json!({"hook_event_name": "SubagentStart",
            "agent_id": "a-1", "agent_type": "Explore"}),
        serde_json::json!({"hook_event_name": "PreToolUse", "tool_name": "Bash",
            "tool_use_id": "toolu_1", "tool_input": {"command": "ls"}}),
    ] {
        assert_eq!(post_hook(&state, &id, "k", hook).await, StatusCode::OK);
    }
    let snapshot = |state: &Arc<AppState>| {
        let agents = lock(&state.agents);
        let r = &agents[&id];
        (
            r.state,
            r.subagents.len(),
            r.main_calls.len(),
            r.turn_started_ms,
            r.now_line.clone(),
        )
    };
    let before = snapshot(&state);
    assert_eq!(before.0, agent_state::AgentState::Running);
    assert_eq!((before.1, before.2), (1, 1));
    assert!(before.3.is_some() && before.4.is_some());
    let interrupt = serde_json::json!({
        "hook_event_name": "Interrupt", "source": "user",
        "reason": "stop", "via": "client",
    });
    assert_eq!(post_hook(&state, &id, "k", interrupt).await, StatusCode::OK);
    assert_eq!(snapshot(&state), before);
    let stop = serde_json::json!({"hook_event_name": "Stop"});
    assert_eq!(post_hook(&state, &id, "k", stop).await, StatusCode::OK);
    let after = snapshot(&state);
    assert_eq!(after.0, agent_state::AgentState::Finished);
    assert_eq!((after.1, after.2, after.3, after.4), (0, 0, None, None));
}

#[tokio::test]
async fn agent_events_state_transitions() {
    let state = test_state();
    let id = inject_agent(&state, "k");

    let cases = [
        // A start is not a turn: the session stays as it was.
        (
            serde_json::json!({"hook_event_name": "SessionStart", "source": "startup"}),
            "unknown",
        ),
        (
            serde_json::json!({
                "hook_event_name": "Notification",
                "notification_type": "permission_prompt",
                "message": "Claude needs your permission to use Bash",
            }),
            "needs_permission",
        ),
        (
            serde_json::json!({"hook_event_name": "PreToolUse", "tool_name": "Bash"}),
            "running",
        ),
        (
            serde_json::json!({
                "hook_event_name": "Notification",
                "notification_type": "idle_prompt",
                "message": "Claude is waiting for your input",
            }),
            "idle_prompt",
        ),
        (
            serde_json::json!({"hook_event_name": "UserPromptSubmit", "prompt": "go"}),
            "running",
        ),
        (serde_json::json!({"hook_event_name": "Stop"}), "finished"),
        // Esc in a terminal (captured, claude 2.1.341): the stopped turn
        // fires `Interrupt` and no `Stop` (Pass 85).
        (
            serde_json::json!({"hook_event_name": "UserPromptSubmit", "prompt": "go"}),
            "running",
        ),
        (
            serde_json::json!({
                "hook_event_name": "Interrupt", "source": "user",
                "reason": "stop", "via": "terminal",
            }),
            "finished",
        ),
        // A `/compact` on the idle session (captured, claude 2.1.332): its
        // compaction fork's typeless SubagentStop, then the `compact`
        // SessionStart, and no Stop. The session stays finished, as it does
        // for a background subagent's stop after the Stop.
        (
            serde_json::json!({
                "hook_event_name": "SubagentStop",
                "agent_id": "aeed33fa446d963dd",
                "agent_type": "",
                "stop_hook_active": false,
                "last_assistant_message": "<analysis>",
            }),
            "finished",
        ),
        (
            serde_json::json!({"hook_event_name": "SessionStart", "source": "compact"}),
            "finished",
        ),
        (
            serde_json::json!({
                "hook_event_name": "SubagentStop",
                "agent_id": "a7a00b4632c568637",
                "agent_type": "general-purpose",
            }),
            "finished",
        ),
        (
            serde_json::json!({"hook_event_name": "StopFailure", "error_type": "rate_limit"}),
            "rate_limited",
        ),
        (
            serde_json::json!({"hook_event_name": "StopFailure", "error_type": "server_error"}),
            "errored",
        ),
        // SessionEnd keeps the last state.
        (
            serde_json::json!({"hook_event_name": "SessionEnd", "reason": "other"}),
            "errored",
        ),
    ];
    for (payload, expected) in cases {
        let event = payload["hook_event_name"].as_str().unwrap().to_string();
        assert_eq!(post_hook(&state, &id, "k", payload).await, StatusCode::OK);
        assert_eq!(
            session_entry(&state, &id).await["agent_state"],
            *expected,
            "after {event}"
        );
    }
    state.sessions.kill(&id).ok();
}

/// The v0.2 status-feed ingest end to end over the route: SubagentStart/Stop
/// build the live roster + a delegation now-line, PostToolUse replaces the
/// now-line, the statusline heartbeat (`?event=statusline`) lands quantized
/// usage, and Stop clears the turn-scoped fields while usage (session
/// telemetry, not turn state) survives.
#[tokio::test]
async fn agent_events_track_subagents_now_line_and_statusline_usage() {
    let state = test_state();
    let id = inject_agent(&state, "k");

    // Before any hook the state is unknown: `stalled` isn't checkable.
    assert_eq!(
        session_entry(&state, &id).await["stalled"],
        serde_json::Value::Null
    );

    // SubagentStart: identity on the row, plus a delegation now-line.
    let status = post_hook(
        &state,
        &id,
        "k",
        serde_json::json!({
            "hook_event_name": "SubagentStart",
            "agent_id": "sub-1",
            "agent_type": "Explore",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let row = session_entry(&state, &id).await;
    let subs = row["subagents"].as_array().unwrap();
    assert_eq!(subs.len(), 1);
    assert_eq!(subs[0]["id"], "sub-1");
    assert_eq!(subs[0]["label"], "Explore");
    assert!(subs[0]["started_at"].as_u64().unwrap() > 0);
    assert_eq!(row["now_line"], "delegating to Explore");
    // Running + a just-spawned (still chatty) PTY: checkable, not stalled.
    assert_eq!(row["agent_state"], "running");
    assert_eq!(row["stalled"], false);

    // A SubagentStart without identity is logged and dropped, never an error.
    let status = post_hook(
        &state,
        &id,
        "k",
        serde_json::json!({"hook_event_name": "SubagentStart", "unexpected": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let row = session_entry(&state, &id).await;
    assert_eq!(row["subagents"].as_array().unwrap().len(), 1);

    // PostToolUse replaces the now-line with the tool summary.
    post_hook(
        &state,
        &id,
        "k",
        serde_json::json!({
            "hook_event_name": "PostToolUse",
            "tool_name": "Edit",
            "tool_input": {"file_path": "/w/src/lib.rs"},
        }),
    )
    .await;
    assert_eq!(
        session_entry(&state, &id).await["now_line"],
        "edited lib.rs"
    );

    // SubagentStop drops the entry; an empty roster reads null on the wire.
    post_hook(
        &state,
        &id,
        "k",
        serde_json::json!({"hook_event_name": "SubagentStop", "agent_id": "sub-1"}),
    )
    .await;
    assert_eq!(
        session_entry(&state, &id).await["subagents"],
        serde_json::Value::Null
    );

    // The statusline heartbeat authenticates like any hook delivery.
    let (status, _) = request(
        &state,
        Method::POST,
        &format!("/api/v1/agent-events/{id}?key=wrong&event=statusline"),
        Some(serde_json::json!({"cost": {"total_cost_usd": 1.0}})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // A good heartbeat lands quantized usage without touching the state.
    let (status, _) = request(
        &state,
        Method::POST,
        &format!("/api/v1/agent-events/{id}?key=k&event=statusline"),
        Some(serde_json::json!({
            "hook_event_name": "Status",
            "model": {"id": "claude-opus-4", "display_name": "Opus"},
            "context_window": {"used_percentage": 41.7},
            "cost": {"total_cost_usd": 0.1249},
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let row = session_entry(&state, &id).await;
    assert_eq!(
        row["usage"],
        serde_json::json!({"model": "Opus", "context_pct": 42, "cost_usd": 0.12})
    );
    assert_eq!(row["agent_state"], "running");

    // Stop clears the turn-scoped fields; usage survives the turn.
    post_hook(
        &state,
        &id,
        "k",
        serde_json::json!({"hook_event_name": "Stop"}),
    )
    .await;
    let row = session_entry(&state, &id).await;
    assert_eq!(row["now_line"], serde_json::Value::Null);
    assert_eq!(row["usage"]["model"], "Opus");
    // Finished ≠ a working claim: stalled is null again.
    assert_eq!(row["stalled"], serde_json::Value::Null);

    state.sessions.kill(&id).ok();
}

/// The statusline curl keeps the session key OFF its argv (F1) by sending it
/// as `Authorization: Bearer` instead of `?key=` — /proc/<pid>/cmdline is
/// world-readable on the shared login nodes. The ingest route accepts that
/// channel (no query key at all), and a wrong bearer is still rejected.
#[tokio::test]
async fn statusline_ingest_accepts_the_bearer_key_channel() {
    let state = test_state();
    let id = inject_agent(&state, "k");

    let post = |auth: &'static str| {
        let state = state.clone();
        let id = id.clone();
        async move {
            app(state)
                .oneshot(
                    Request::builder()
                        .method(Method::POST)
                        // No ?key= — the key rides the Bearer header only.
                        .uri(format!("/api/v1/agent-events/{id}?event=statusline"))
                        .header(header::AUTHORIZATION, auth)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            serde_json::json!({"cost": {"total_cost_usd": 0.2}}).to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap()
                .status()
        }
    };

    // The real channel: no query key, the session key in the Bearer header.
    assert_eq!(post("Bearer k").await, StatusCode::OK);
    // The header is really authenticating — a wrong bearer is forbidden.
    assert_eq!(post("Bearer wrong").await, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn agent_title_tail_polls_transcript() {
    let state = test_state();
    let id = inject_agent(&state, "k");
    agents::spawn_agent_watch(state.clone(), id.clone(), crate::history::StartedBy::You);

    // Synthetic SessionStart pointing transcript_path at a fixture file.
    let transcript = test_dir("transcript").join("session.jsonl");
    std::fs::write(&transcript, "{\"type\":\"message\"}\n").unwrap();
    let status = post_hook(
        &state,
        &id,
        "k",
        serde_json::json!({
            "hook_event_name": "SessionStart",
            "source": "startup",
            "session_id": "5e0d64b2-abcd-abcd-abcd-000000000000",
            "transcript_path": transcript.to_string_lossy(),
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let wait_for_title = |expected: &'static str| {
        let state = state.clone();
        let id = id.clone();
        async move {
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                let title = session_entry(&state, &id).await["agent_title"].clone();
                if title == expected {
                    return;
                }
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "agent_title stuck at {title}, want {expected}"
                );
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        }
    };

    // An appended ai-title record becomes the title...
    let mut line = serde_json::json!(
        {"type": "ai-title", "aiTitle": "Fix the flaky tests", "sessionId": "x"}
    )
    .to_string();
    line.push('\n');
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&transcript)
        .unwrap();
    std::io::Write::write_all(&mut file, line.as_bytes()).unwrap();
    wait_for_title("Fix the flaky tests").await;

    // ...and a later customTitle record wins over it.
    let mut line = serde_json::json!({"type": "custom-title", "customTitle": "My run"}).to_string();
    line.push('\n');
    std::io::Write::write_all(&mut file, line.as_bytes()).unwrap();
    wait_for_title("My run").await;

    state.sessions.kill(&id).ok();
}

/// A resumed session's first pass is a bulk catch-up over a multi-MB
/// transcript: it must not stream the file into RSS, but the title records
/// near its HEAD (a previous run's ai-title, a `/rename`) must still land.
#[tokio::test]
async fn agent_title_tail_bulk_catchup_keeps_head_titles() {
    let state = test_state();
    let id = inject_agent(&state, "k");
    agents::spawn_agent_watch(state.clone(), id.clone(), crate::history::StartedBy::You);

    let transcript = test_dir("transcript-bulk").join("session.jsonl");
    let mut body = String::new();
    body.push_str(&serde_json::json!({"type": "ai-title", "aiTitle": "Head title"}).to_string());
    body.push('\n');
    let filler = serde_json::json!({"type": "message", "text": "x".repeat(4000)}).to_string();
    for _ in 0..200 {
        body.push_str(&filler);
        body.push('\n');
    }
    body.push_str(
        &serde_json::json!({"type": "custom-title", "customTitle": "Pinned run"}).to_string(),
    );
    body.push('\n');
    for _ in 0..200 {
        body.push_str(&filler);
        body.push('\n');
    }
    assert!(
        body.len() > 1024 * 1024,
        "fixture must exceed the bulk threshold"
    );
    std::fs::write(&transcript, &body).unwrap();

    let status = post_hook(
        &state,
        &id,
        "k",
        serde_json::json!({
            "hook_event_name": "SessionStart",
            "source": "resume",
            "session_id": "5e0d64b2-abcd-abcd-abcd-000000000001",
            "transcript_path": transcript.to_string_lossy(),
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let wait_for_title = |expected: &'static str| {
        let state = state.clone();
        let id = id.clone();
        async move {
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                let title = session_entry(&state, &id).await["agent_title"].clone();
                if title == expected {
                    return;
                }
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "agent_title stuck at {title}, want {expected}"
                );
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        }
    };
    // The pinned title from the middle of the bulk region wins.
    wait_for_title("Pinned run").await;

    // Normal tailing continues after the catch-up.
    let mut line = serde_json::json!({"type": "custom-title", "customTitle": "Later"}).to_string();
    line.push('\n');
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&transcript)
        .unwrap();
    std::io::Write::write_all(&mut file, line.as_bytes()).unwrap();
    wait_for_title("Later").await;

    state.sessions.kill(&id).ok();
}

#[tokio::test]
async fn agent_first_prompt_is_provisional_display_name() {
    let state = test_state();
    // No shell underneath: a shell's title would outrank the prompt.
    let id = inject_silent_agent(&state, "k");
    silent_agent_settled(&state, &id).await;

    // No hook data yet: the generic agent name.
    assert_eq!(session_entry(&state, &id).await["display_name"], "claude");

    // The first UserPromptSubmit becomes the provisional title,
    // truncated near 60 chars at a word boundary.
    let prompt = "please refactor the entire qc pipeline so the reports land in \
                      results/qc and nothing downstream breaks";
    let status = post_hook(
        &state,
        &id,
        "k",
        serde_json::json!({"hook_event_name": "UserPromptSubmit", "prompt": prompt}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let entry = session_entry(&state, &id).await;
    let display = entry["display_name"].as_str().unwrap();
    assert!(
        display.starts_with("please refactor the entire qc pipeline"),
        "{display}"
    );
    assert!(display.ends_with('…'), "{display}");
    assert!(display.chars().count() <= 61, "{display}");
    assert_eq!(entry["agent_state"], "running");

    // A later prompt does not displace the first.
    let status = post_hook(
        &state,
        &id,
        "k",
        serde_json::json!({"hook_event_name": "UserPromptSubmit", "prompt": "and again"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        session_entry(&state, &id).await["display_name"],
        display,
        "first prompt must stay the provisional title"
    );

    state.sessions.kill(&id).ok();
}

#[tokio::test]
async fn agent_files_touched_builds_from_post_tool_use_hooks() {
    let state = test_state();
    let id = inject_agent(&state, "k");

    // A fresh agent has an empty list (never null — the UI renders a
    // quiet zero-files chip row, not a missing field).
    assert_eq!(
        session_entry(&state, &id).await["files_touched"],
        serde_json::json!([])
    );

    // Every file-writing tool contributes; non-writing tools do not.
    for (tool, field, path) in [
        ("Write", "file_path", "/w/a.rs"),
        ("Edit", "file_path", "/w/b.rs"),
        ("MultiEdit", "file_path", "/w/c.rs"),
        ("NotebookEdit", "notebook_path", "/w/d.ipynb"),
        ("Bash", "command", "cargo test"),
        ("Read", "file_path", "/w/read-only.rs"),
    ] {
        assert_eq!(
            post_hook(&state, &id, "k", touch_payload(tool, field, path)).await,
            StatusCode::OK
        );
    }
    assert_eq!(
        session_entry(&state, &id).await["files_touched"],
        serde_json::json!(["/w/a.rs", "/w/b.rs", "/w/c.rs", "/w/d.ipynb"])
    );

    // Re-touching an older path moves it to the end: dedupe, newest last.
    post_hook(
        &state,
        &id,
        "k",
        touch_payload("Edit", "file_path", "/w/a.rs"),
    )
    .await;
    assert_eq!(
        session_entry(&state, &id).await["files_touched"],
        serde_json::json!(["/w/b.rs", "/w/c.rs", "/w/d.ipynb", "/w/a.rs"])
    );

    // State changes clear nothing; the list lives as long as the session.
    post_hook(
        &state,
        &id,
        "k",
        serde_json::json!({"hook_event_name": "Stop"}),
    )
    .await;
    let entry = session_entry(&state, &id).await;
    assert_eq!(entry["agent_state"], "finished");
    assert_eq!(
        entry["files_touched"],
        serde_json::json!(["/w/b.rs", "/w/c.rs", "/w/d.ipynb", "/w/a.rs"])
    );

    // The cap keeps the newest 100, oldest dropped first.
    for i in 0..105 {
        post_hook(
            &state,
            &id,
            "k",
            touch_payload("Write", "file_path", &format!("/w/f{i}.rs")),
        )
        .await;
    }
    let entry = session_entry(&state, &id).await;
    let touched = entry["files_touched"].as_array().unwrap();
    assert_eq!(touched.len(), 100);
    // 4 pre-existing + 105 new = 109; the 9 oldest fell off.
    assert_eq!(touched.first().unwrap(), "/w/f5.rs");
    assert_eq!(touched.last().unwrap(), "/w/f104.rs");

    state.sessions.kill(&id).ok();
}

/// End-to-end against the real `claude` binary: spawn kind=agent, watch
/// the TUI come up in the PTY, and wait for a real hook POST to flip the
/// agent state. Gated behind CHIMAERA_TEST_CLAUDE=1 so CI without claude
/// (or without a subscription) stays green.
#[tokio::test]
async fn real_claude_agent_session() {
    if std::env::var("CHIMAERA_TEST_CLAUDE").as_deref() != Ok("1") {
        eprintln!("skipping real_claude_agent_session (set CHIMAERA_TEST_CLAUDE=1)");
        return;
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let state = test_state_with_port(port);
    let router = app(state.clone());
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    let root = test_dir("claude-agent");
    let (_, ws) = request(
        &state,
        Method::POST,
        "/api/v1/workspaces",
        Some(serde_json::json!({"root": root.to_string_lossy()})),
    )
    .await;
    let (status, session) = request(
        &state,
        Method::POST,
        "/api/v1/sessions",
        Some(serde_json::json!({"workspace_id": ws["id"], "kind": "agent"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "agent spawn failed: {session}");
    assert_eq!(session["kind"], "agent");
    let id = session["id"].as_str().unwrap().to_string();

    // 1. The claude TUI comes up in the PTY.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        assert!(
            tokio::time::Instant::now() < deadline,
            "claude TUI never appeared in the PTY snapshot"
        );
        let text = match state.sessions.attach(&id) {
            Ok(att) => String::from_utf8_lossy(&att.snapshot).to_string(),
            Err(_) => String::new(),
        };
        if text.to_lowercase().contains("claude") {
            eprintln!("TUI is up (snapshot contains 'claude')");
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }

    // 2. A real hook POST flips the state away from "unknown". Nudge the
    // TUI if needed: Enter dismisses a possible trust dialog, then a tiny
    // prompt guarantees a UserPromptSubmit hook.
    let attachment = state.sessions.attach(&id).expect("attach for input");
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(120);
    let mut nudges = 0u32;
    loop {
        let entry = session_entry(&state, &id).await;
        let agent_state = entry["agent_state"].as_str().unwrap_or("").to_string();
        if agent_state != "unknown" {
            eprintln!("hook flipped agent_state to {agent_state}");
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no hook POST ever flipped the state"
        );
        let elapsed = 120 - (deadline - tokio::time::Instant::now()).as_secs();
        if elapsed > 10 && nudges == 0 {
            eprintln!("nudge: Enter (possible trust dialog)");
            attachment.input.send(bytes::Bytes::from("\r")).await.ok();
            nudges = 1;
        } else if elapsed > 20 && nudges == 1 {
            eprintln!("nudge: submitting a tiny prompt");
            attachment
                .input
                .send(bytes::Bytes::from("reply with just: ok\r"))
                .await
                .ok();
            nudges = 2;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }

    // Bonus observation (not asserted): the title tail-poll may pick up
    // claude's ai-title record.
    for _ in 0..30 {
        let entry = session_entry(&state, &id).await;
        if let Some(title) = entry["agent_title"].as_str() {
            eprintln!("observed agent_title from transcript: {title}");
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    let final_entry = session_entry(&state, &id).await;
    eprintln!(
        "final session entry: state={} title={}",
        final_entry["agent_state"], final_entry["agent_title"]
    );

    let (status, _) = request(
        &state,
        Method::DELETE,
        &format!("/api/v1/sessions/{id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

/// Writes `name` in `dir`, last changed `days` ago.
fn runtime_file(dir: &std::path::Path, name: &str, days: u64) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, "x").unwrap();
    age_file(&path, days * 24 * 60 * 60);
    path
}

/// The sweep's name table covers every file a session has
/// (`session_file_paths`), with the Unix script names on every platform.
#[test]
fn every_runtime_file_names_its_session() {
    let runtime = test_dir("runtime-names");
    let sid = agents::fresh_session_id();
    for path in agents::session_file_paths(&runtime, &sid) {
        let name = path.file_name().unwrap().to_str().unwrap();
        assert_eq!(
            agents::runtime_file_session(name),
            Some(sid.as_str()),
            "{name}"
        );
    }
    for suffix in ["statusline.sh", "hook.sh"] {
        let name = format!("{sid}-{suffix}");
        assert_eq!(agents::runtime_file_session(&name), Some(sid.as_str()));
    }
    // No released daemon wrote a PowerShell script per session.
    for suffix in ["statusline.ps1", "hook.ps1"] {
        let name = format!("{sid}-{suffix}");
        assert_eq!(agents::runtime_file_session(&name), None);
    }
    assert_eq!(agents::runtime_file_session("notes.txt"), None);
    assert_eq!(agents::runtime_file_session("-settings.json"), None);
}

/// A session's runtime files go as one set, once all of them are stale;
/// nothing else in the folder is touched.
#[test]
fn stale_runtime_files_go_by_session() {
    let dir = test_dir("runtime-sweep");
    let max_age = agents::STALE_RUNTIME_FILE_AGE;
    let stale = [
        "s-old-settings.json",
        "s-old-mcp.json",
        "s-old-statusline.user",
        "s-old-statusline.hdr",
        "s-old-statusline.stamp",
    ]
    .map(|name| runtime_file(&dir, name, 4));
    // A refreshed settings file keeps its session's older statusline: a
    // respawn would reuse the settings and find no script.
    let refreshed = [
        runtime_file(&dir, "s-live-settings.json", 0),
        runtime_file(&dir, "s-live-statusline.sh", 4),
        runtime_file(&dir, "s-live-statusline.hdr", 4),
    ];
    let foreign = runtime_file(&dir, "notes.txt", 4);
    let folder = dir.join("s-dir-settings.json");
    std::fs::create_dir(&folder).unwrap();

    let now = std::time::SystemTime::now();
    assert_eq!(
        agents::sweep_stale_runtime_files(&dir, max_age, now),
        stale.len()
    );
    assert!(stale.iter().all(|path| !path.exists()));
    assert!(refreshed.iter().all(|path| path.exists()));

    // Days later that set is stale too; the others still stay.
    let later = now + max_age * 2;
    assert_eq!(
        agents::sweep_stale_runtime_files(&dir, max_age, later),
        refreshed.len()
    );
    assert!(refreshed.iter().all(|path| !path.exists()));
    assert!(foreign.exists());
    assert!(folder.is_dir());
    assert_eq!(
        agents::sweep_stale_runtime_files(&dir.join("absent"), max_age, later),
        0
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// The daemon sweeps at start only where no OS scrub does it: on Windows.
/// On Unix the runtime dir stays the OS's to clear.
#[tokio::test]
async fn startup_sweep_runs_on_windows_only() {
    let runtime = test_dir("runtime-sweep-start");
    let path = agents::settings_path(&runtime, &agents::fresh_session_id());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "{}").unwrap();
    age_file(&path, agents::STALE_RUNTIME_FILE_AGE.as_secs() + 3600);
    let swept = runtime.clone();
    agents::sweep_runtime_files_at_start(move || swept).await;
    assert_eq!(path.exists(), cfg!(unix));
    std::fs::remove_dir_all(&runtime).ok();
}

/// A file another process holds open without delete sharing can't be
/// removed on Windows: the sweep takes the rest of its set and leaves that
/// one for the next start.
#[cfg(windows)]
#[test]
fn a_held_runtime_file_waits_for_the_next_sweep() {
    use std::os::windows::fs::OpenOptionsExt;

    let dir = test_dir("runtime-sweep-held");
    let max_age = agents::STALE_RUNTIME_FILE_AGE;
    let settings = runtime_file(&dir, "s-held-settings.json", 4);
    let script = runtime_file(&dir, "s-held-statusline.hdr", 4);
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&script)
        .unwrap();
    let now = std::time::SystemTime::now();
    assert_eq!(agents::sweep_stale_runtime_files(&dir, max_age, now), 1);
    assert!(!settings.exists());
    assert!(script.exists());
    drop(held);
    assert_eq!(agents::sweep_stale_runtime_files(&dir, max_age, now), 1);
    assert!(!script.exists());
    std::fs::remove_dir_all(&dir).ok();
}

/// The process-wide runtime dir is the developer's real one, shared with a
/// running daemon: a test's state must never resolve to it.
#[tokio::test]
async fn a_test_state_has_a_runtime_dir_of_its_own() {
    let data = test_dir("data");
    let state = test_state_with_data_dir(0, data.clone());
    let runtime = state.runtime_dir();
    assert_eq!(runtime, data.join("run"));
    // Mode bits are Unix's; on Windows the agents folder's own DACL is the
    // privacy (`agents::owner_only`).
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&runtime).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700, "private, like the real one");
    }
    assert!(agents::settings_path(&runtime, "s-own").starts_with(&data));
}

/// Settings → Agents and the chat's mode picker read each agent's command
/// sandbox here. Off Windows nothing is reported (the agents' sandboxes are
/// built in); on Windows every chat agent has a row, and only Codex has a
/// setup the app can run.
#[tokio::test]
async fn agent_sandbox_report_is_windows_only_and_authed() {
    let state = test_state();
    let res = app(state.clone())
        .oneshot(
            Request::builder()
                .uri("/api/v1/agents/sandbox")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    let (status, report) = request(&state, Method::GET, "/api/v1/agents/sandbox", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(report["os"], std::env::consts::OS);
    let rows = report["agents"].as_array().unwrap();
    if cfg!(windows) {
        let ids: Vec<&str> = rows.iter().map(|r| r["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["claude", "codex", "agy", "cursor"]);
        assert_eq!(rows[0]["state"], "not_offered");
        assert_eq!(rows[3]["state"], "not_offered");
        // The registry always names this Windows.
        assert!(report["os_name"].is_string());
        assert!(["on", "unavailable"].contains(&rows[2]["state"].as_str().unwrap()));
    } else {
        assert!(rows.is_empty());
    }

    let (status, _) = request(
        &state,
        Method::POST,
        "/api/v1/agents/claude/sandbox/setup",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    if !cfg!(windows) {
        let (status, _) = request(
            &state,
            Method::POST,
            "/api/v1/agents/codex/sandbox/setup",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
    }
}

/// Selecting a normal mode while a mid-turn launch-gated Full access relaunch
/// is queued cancels the pending bypass relaunch and forwards the normal mode
/// to the driver (without disturbing a separate deferred sign-in relaunch).
/// Symmetrically, re-selecting Full access while an exit relaunch is queued
/// cancels the exit without forwarding the synthetic mode id to the wire.
#[tokio::test]
async fn pending_bypass_relaunch_cancels_or_replaces_before_turn_end() {
    use chimaera_agent::model::{AgentEvent, ACP_BYPASS_MODE};

    let state = test_state();
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(write_fake_claude("mode-relaunch-cancel")),
        Some("9.9.9-fake"),
    );
    let workspace_id = make_workspace(&state, "mode-relaunch-cancel-ws").await;
    let (status, created) = request(
        &state,
        Method::POST,
        "/api/v1/sessions",
        Some(serde_json::json!({
            "kind": "agent",
            "agent": "claude",
            "ui": "chat",
            "workspace_id": workspace_id,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let id = created["id"].as_str().unwrap().to_string();

    // Mark the session as an `agy acp` chat mid-turn, with a separate deferred
    // sign-in relaunch already pending.
    {
        let mut agents = lock(&state.agents);
        let rec = agents.get_mut(&id).unwrap();
        rec.kind = agents::AgentKind::Antigravity;
        rec.shares_conversations = true;
        rec.state = agent_state::AgentState::Running;
        rec.relaunch_after_turn = true;
    }
    let set_live_mode = |state: Arc<AppState>, id: String, mode: &'static str| async move {
        state
            .chat
            .annotate(
                &id,
                AgentEvent::ModeChanged {
                    mode_id: mode.into(),
                    chosen: false,
                },
            )
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while state.chat.get(&id).and_then(|c| c.current_mode).as_deref() != Some(mode) {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("mode_changed absorbed");
    };
    set_live_mode(state.clone(), id.clone(), "default").await;

    // Queue Full access mid-turn, then pick a safer normal mode before turn end.
    assert_eq!(
        chat::handle_mode_command(&state, &id, ACP_BYPASS_MODE).await,
        Some(Ok(()))
    );
    assert_eq!(
        lock(&state.agents)
            .get(&id)
            .unwrap()
            .relaunch_mode
            .as_deref(),
        Some(ACP_BYPASS_MODE)
    );
    assert!(
        chat::handle_mode_command(&state, &id, "plan")
            .await
            .is_none(),
        "normal mode still forwards to the live driver"
    );
    {
        let agents = lock(&state.agents);
        let rec = agents.get(&id).unwrap();
        assert_eq!(rec.relaunch_mode, None, "pending bypass relaunch cancelled");
        assert!(
            rec.relaunch_after_turn,
            "separate deferred sign-in relaunch must remain intact"
        );
    }

    // Symmetrically, while active in Full access mid-turn: queue exit to
    // `default`, replace with `plan`, then cancel back to Full access.
    set_live_mode(state.clone(), id.clone(), ACP_BYPASS_MODE).await;
    assert_eq!(
        chat::handle_mode_command(&state, &id, "default").await,
        Some(Ok(()))
    );
    assert_eq!(
        lock(&state.agents)
            .get(&id)
            .unwrap()
            .relaunch_mode
            .as_deref(),
        Some("default")
    );
    assert_eq!(
        chat::handle_mode_command(&state, &id, "plan").await,
        Some(Ok(()))
    );
    assert_eq!(
        lock(&state.agents)
            .get(&id)
            .unwrap()
            .relaunch_mode
            .as_deref(),
        Some("plan")
    );
    assert_eq!(
        chat::handle_mode_command(&state, &id, ACP_BYPASS_MODE).await,
        Some(Ok(())),
        "synthetic bypass id is absorbed rather than forwarded to the ACP wire"
    );
    assert_eq!(lock(&state.agents).get(&id).unwrap().relaunch_mode, None);

    state.chat.kill(&id);
}

/// An idle chat is put to sleep through its route, stays in the roster as
/// the same session, wakes on the next message anyone sends it, and closes
/// into Recents straight from its sleep.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sleeping_chat_stays_open_wakes_on_a_message_and_closes() {
    use chimaera_agent::model::{AgentCommand, AgentEvent, ContentBlock};
    let state = test_state();
    let ws = make_workspace(&state, "sleep-wake").await;
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(write_fake_claude("sleep-wake-bin")),
        Some("9.9.9-fake"),
    );
    let (status, row) = request(
        &state,
        Method::POST,
        "/api/v1/sessions",
        Some(serde_json::json!({"workspace_id": ws, "kind": "agent", "ui": "chat"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{row}");
    let id = row["id"].as_str().unwrap().to_string();
    let settle = |what: &'static str, done: Box<dyn Fn() -> bool + Send>| async move {
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            while !done() {
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
    };
    let (s, i) = (state.clone(), id.clone());
    settle("the handshake", Box::new(move || s.chat.busy(&i).is_none())).await;

    // A pending approval card and a turn each keep it awake, in their own words.
    let set_state = |to: crate::agent_state::AgentState| {
        lock(&state.agents).get_mut(&id).expect("record").state = to;
    };
    set_state(crate::agent_state::AgentState::NeedsPermission);
    let probe = "/api/v1/sessions?for_update=true";
    let (status, blocked) = request(&state, Method::GET, probe, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(blocked[0]["id"], id);
    assert_eq!(
        chat::sleep::sleep(&state, &id).await,
        Err("it is waiting for an answer".to_string())
    );
    set_state(crate::agent_state::AgentState::Running);
    let (_, blocked) = request(&state, Method::GET, probe, None).await;
    assert_eq!(blocked[0]["id"], id);
    assert_eq!(
        chat::sleep::sleep(&state, &id).await,
        Err("it is working".to_string())
    );
    set_state(crate::agent_state::AgentState::Finished);
    #[cfg(unix)]
    {
        let (_, idle) = request(&state, Method::GET, probe, None).await;
        assert_eq!(idle, serde_json::json!([]));
    }
    assert!(state.chat.get(&id).is_some_and(|c| c.has_process()));

    let sleep_path = format!("/api/v1/sessions/{id}/sleep");
    let (status, body) = request(&state, Method::POST, &sleep_path, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (s, i) = (state.clone(), id.clone());
    settle("the sleep", Box::new(move || s.chat.is_asleep(&i))).await;
    let info = state.chat.get(&id).expect("still a chat");
    assert!(info.alive && info.asleep);
    let (_, idle) = request(&state, Method::GET, probe, None).await;
    assert_eq!(idle, serde_json::json!([]));
    assert!(lock(&state.agents).contains_key(&id), "its identity stays");
    assert!(lock(&state.chat_recipes).contains_key(&id));
    // Nothing runs from the agent's package while it sleeps: the spawn's
    // lease is let go, and the wake takes its own.
    assert!(!crate::runtime_retention::in_use(&state, &id));
    let (_, sessions) = request(&state, Method::GET, "/api/v1/sessions", None).await;
    let listed = sessions["sessions"]
        .as_array()
        .or(sessions.as_array())
        .and_then(|rows| rows.iter().find(|r| r["id"] == id.as_str()))
        .cloned()
        .expect("still in the roster");
    assert_eq!(listed["asleep"], true);
    assert_eq!(listed["alive"], true);
    // Already asleep: a repeat Sleep succeeds quietly and changes nothing.
    let journal_len = state.chat.attach(&id, 0).expect("attach").replay.len();
    let (status, body) = request(&state, Method::POST, &sleep_path, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert!(state.chat.is_asleep(&id));
    assert_eq!(
        state.chat.attach(&id, 0).expect("attach").replay.len(),
        journal_len,
        "no second asleep event"
    );
    // Also while it is being woken: the update probe counts that chat as
    // busy, a Sleep still has nothing to do.
    lock(&state.chat_waking).insert(id.clone());
    assert_eq!(chat::sleep::sleep(&state, &id).await, Ok(()));
    assert!(chat::sleep::can_sleep(&state, &id).await.is_err());
    lock(&state.chat_waking).remove(&id);

    // Any sender's message starts the process again.
    state
        .chat
        .command_as(
            &id,
            AgentCommand::Send {
                blocks: vec![ContentBlock::Text {
                    text: "are you there".into(),
                }],
            },
            None,
        )
        .await
        .expect("a sleeping chat takes the message");
    let (s, i) = (state.clone(), id.clone());
    settle(
        "the wake",
        Box::new(move || {
            let Ok(att) = s.chat.attach(&i, 0) else {
                return false;
            };
            let Some(slept) = att
                .replay
                .iter()
                .position(|e| matches!(e.ev, AgentEvent::Asleep))
            else {
                return false;
            };
            att.replay[slept..]
                .iter()
                .any(|e| matches!(e.ev, AgentEvent::Init { .. }))
        }),
    )
    .await;
    let info = state.chat.get(&id).expect("the same chat");
    assert!(info.has_process());
    assert!(crate::runtime_retention::in_use(&state, &id));
    assert!(
        !state
            .chat
            .attach(&id, 0)
            .expect("attach")
            .replay
            .iter()
            .any(|e| matches!(e.ev, AgentEvent::Exited { .. })),
        "a sleep is not an exit"
    );

    // Closed while asleep: no process will report an exit, so the close
    // retires it itself.
    let second = {
        let (status, row) = request(
            &state,
            Method::POST,
            "/api/v1/sessions",
            Some(serde_json::json!({"workspace_id": ws, "kind": "agent", "ui": "chat"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{row}");
        row["id"].as_str().unwrap().to_string()
    };
    let (s, i) = (state.clone(), second.clone());
    settle(
        "the second handshake",
        Box::new(move || s.chat.busy(&i).is_none()),
    )
    .await;
    chat::sleep::sleep(&state, &second).await.expect("sleep");
    let (s, i) = (state.clone(), second.clone());
    settle("the second sleep", Box::new(move || s.chat.is_asleep(&i))).await;
    let (status, _) = request(
        &state,
        Method::DELETE,
        &format!("/api/v1/sessions/{second}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(state.chat.get(&second).is_none());
    assert!(!lock(&state.agents).contains_key(&second));
    assert!(!lock(&state.chat_recipes).contains_key(&second));
    state.chat.kill(&id);
}

/// A ledger entry for a chat the previous daemon held, `asleep` as it was.
fn asleep_chat_entry(
    id: &str,
    workspace_id: &str,
    cwd: &std::path::Path,
    kind: agents::AgentKind,
    resume: &str,
    transcript: Option<std::path::PathBuf>,
    asleep: bool,
) -> ledger::LedgerEntry {
    ledger::LedgerEntry {
        id: id.to_string(),
        workspace_id: workspace_id.to_string(),
        cwd: cwd.to_path_buf(),
        pinned_name: None,
        cols: 120,
        rows: 40,
        theme: "dark".to_string(),
        created_at: 0,
        shell: None,
        agent: Some(ledger::LedgerAgent {
            kind,
            resume: Some(resume.to_string()),
            transcript,
            title: "slept by hand".to_string(),
            ui: chimaera_agent::model::SessionUi::Chat,
            model: None,
            carryover: Some(Default::default()),
            lineage: Default::default(),
            asleep,
        }),
    }
}

/// A chat of an agent that sleeps only when asked (Cursor everywhere,
/// Antigravity on Windows), asleep at the stop, comes back asleep: no agent
/// process starts, its row says `asleep`, and the next ledger keeps it so.
#[tokio::test]
async fn a_chat_slept_by_hand_comes_back_asleep_after_a_restart() {
    let state = test_state();
    let ws = make_workspace(&state, "asleep-restart").await;
    let root = lock(&state.workspaces).get(&ws).unwrap().root;
    // Never started: a start would fail on this stand-in and end the chat.
    preset_agent(
        &state,
        agents::AgentKind::Cursor,
        Ok(write_fake_claude("asleep-restart-bin")),
        Some("9.9.9-fake"),
    );
    let boot = ledger::BootLedger {
        sessions: vec![asleep_chat_entry(
            "s-slept",
            &ws,
            &root,
            agents::AgentKind::Cursor,
            "cursor-conv-1",
            None,
            true,
        )],
        links: std::collections::HashMap::new(),
        written_at: 0,
    };
    state.restored.send_replace(false);
    ledger::consume_boot(&state, boot).await;

    let info = state.chat.get("s-slept").expect("restored");
    assert!(info.alive && info.asleep && !info.has_process());
    assert!(state.chat.is_asleep("s-slept"));
    assert_eq!(
        state.chat.process_group("s-slept"),
        None,
        "no agent process"
    );
    assert!(
        lock(&state.chat_recipes).contains_key("s-slept"),
        "it can wake"
    );
    let (_, sessions) = request(&state, Method::GET, "/api/v1/sessions", None).await;
    let row = sessions["sessions"]
        .as_array()
        .or(sessions.as_array())
        .and_then(|rows| rows.iter().find(|r| r["id"] == "s-slept"))
        .cloned()
        .expect("in the roster");
    assert_eq!(row["asleep"], true);
    assert_eq!(row["alive"], true);
    let (entries, _) = ledger::snapshot(&state);
    let entry = entries
        .iter()
        .find(|e| e.id == "s-slept")
        .expect("ledgered");
    assert!(
        entry.agent.as_ref().unwrap().asleep,
        "asleep at the next stop too"
    );
    state.chat.kill("s-slept");
}

/// With `agents.sleepAfterMinutes` at 0 nothing sleeps by itself, but a
/// chat that was asleep at the stop still comes back asleep, and the first
/// message wakes it as it wakes a swept one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sleeping_chat_stays_asleep_across_a_restart_with_sleeping_off() {
    use chimaera_agent::model::{AgentCommand, AgentEvent, ContentBlock};
    let state = test_state();
    let ws = make_workspace(&state, "asleep-restart-off").await;
    let root = lock(&state.workspaces).get(&ws).unwrap().root;
    let (status, body) = request(
        &state,
        Method::PUT,
        "/api/v1/settings",
        Some(serde_json::json!({"agents.sleepAfterMinutes": 0})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert!(lock(&state.settings).sleep_after().is_none());
    preset_agent(
        &state,
        agents::AgentKind::Claude,
        Ok(write_fake_claude("asleep-restart-off-bin")),
        Some("9.9.9-fake"),
    );
    // Claude resumes only a conversation whose transcript is on disk.
    let transcripts = test_dir("asleep-restart-off-transcripts");
    let conv = "0193a1b2-0000-7000-8000-00000000a51e";
    let transcript = transcripts.join(format!("{conv}.jsonl"));
    std::fs::write(&transcript, "{}\n").unwrap();
    let boot = ledger::BootLedger {
        sessions: vec![asleep_chat_entry(
            "s-slept-off",
            &ws,
            &root,
            agents::AgentKind::Claude,
            conv,
            Some(transcript),
            true,
        )],
        links: std::collections::HashMap::new(),
        written_at: 0,
    };
    state.restored.send_replace(false);
    ledger::consume_boot(&state, boot).await;
    let info = state.chat.get("s-slept-off").expect("restored");
    assert!(info.alive && info.asleep && !info.has_process());

    state
        .chat
        .command_as(
            "s-slept-off",
            AgentCommand::Send {
                blocks: vec![ContentBlock::Text {
                    text: "are you there".into(),
                }],
            },
            None,
        )
        .await
        .expect("a sleeping chat takes the message");
    let s = state.clone();
    tokio::time::timeout(std::time::Duration::from_secs(20), async move {
        loop {
            let woke = s.chat.get("s-slept-off").is_some_and(|c| c.has_process())
                && s.chat.attach("s-slept-off", 0).is_ok_and(|att| {
                    att.replay
                        .iter()
                        .any(|e| matches!(e.ev, AgentEvent::Init { .. }))
                });
            if woke {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("the first message wakes it");
    state.chat.kill("s-slept-off");
}
