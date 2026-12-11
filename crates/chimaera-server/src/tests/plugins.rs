//! Workbench plugins over the wire: the first-party plugins listed as
//! available until installed, the per-workspace switch, footprint
//! detection, and the MCP tools a plugin adds (offered AND gated only where
//! it is active). The daemon carries no plugin, so each test installs the
//! first-party ones it uses by path, from the releases
//! `scripts/build-plugins.sh` laid out in `plugins/dist-test`.

use super::support::*;
use crate::{lock, AppState};

#[cfg(unix)]
/// Exercise the route's exact shell program in a real PTY. A fast success
/// or failure must still be readable by a client attaching after completion.
#[tokio::test]
async fn agent_plugin_install_keeps_success_and_failure_until_acknowledged() {
    use crate::agents::AgentKind;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    for (kind, verb, code) in [
        (AgentKind::Claude, "install", 0),
        (AgentKind::Codex, "add", 7),
    ] {
        let state = test_state();
        install_first_party(&state, "mycelium").await;
        let ws = make_workspace(&state, "plugin-install-result").await;
        let root = root_of(&state, &ws);
        let git_dir = root.join("module-bin");
        std::fs::create_dir(&git_dir).unwrap();
        let git = git_dir.join("git");
        std::fs::write(
            &git,
            "#!/bin/bash\nprintf '%s\\n' '--[no-]shallow-submodules'\n",
        )
        .unwrap();
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o700)).unwrap();
        let git_dir = git_dir.to_string_lossy().replace('\'', "'\"'\"'");
        let (status, _) = request(
            &state,
            Method::PUT,
            "/api/v1/environment",
            Some(serde_json::json!({
                "host": {"text": "export CHIMAERA_TEST_INSTALL_ENV=host"},
                "workspaces": {(&ws): {"text": format!(
                    "export CHIMAERA_TEST_INSTALL_ENV=\"$CHIMAERA_TEST_INSTALL_ENV:workspace\"\nexport PATH='{git_dir}':\"$PATH\""
                )}},
            })),
        ).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let bin = root.join("agent's cli");
        std::fs::write(
            &bin,
            format!(
                "#!/bin/bash\n[ \"$CHIMAERA_TEST_INSTALL_ENV\" = host:workspace ] || exit 90\n\
                 printf '%s\\n' \"$*\" >> calls\n\
                 if [ \"$2\" = marketplace ]; then exit 1; fi\n\
                 printf 'agent install output\\n'\nexit {code}\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        preset_agent(&state, kind, Ok(bin), Some("test"));
        let (status, _) = request(
            &state,
            Method::POST,
            &format!("/api/v1/workspaces/{ws}/plugins/mycelium/install"),
            Some(
                serde_json::json!({"agent": kind.as_str(), "agent_plugin_id": "undeclared@market"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let mut body = serde_json::json!({"agent": kind.as_str()});
        if kind == AgentKind::Codex {
            body["agent_plugin_id"] = serde_json::json!("mycelium@mycelium");
        }
        let (status, result) = request(
            &state,
            Method::POST,
            &format!("/api/v1/workspaces/{ws}/plugins/mycelium/install"),
            Some(body),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{result}");
        let sid = result["session_id"].as_str().unwrap();
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let info = state
                    .sessions
                    .get(sid)
                    .expect("install vanished before acknowledgement");
                if info.title.as_deref() == Some("Plugin installation finished") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("install never finished");
        assert_eq!(
            std::fs::read_to_string(root.join("calls")).unwrap(),
            format!("plugin marketplace add arjunrajlaboratory/mycelium\nplugin {verb} mycelium@mycelium\n")
        );
        let sessions = state.sessions.clone();
        let attach_id = sid.to_string();
        let attachment = tokio::task::spawn_blocking(move || sessions.attach(&attach_id))
            .await
            .unwrap()
            .unwrap();
        let screen = String::from_utf8_lossy(&attachment.snapshot);
        assert!(screen.contains("agent install output"), "{screen}");
        assert!(screen.contains("Press Enter to close"), "{screen}");
        let outcome = if code == 0 {
            "Installed."
        } else {
            "Install failed (exit 7)"
        };
        assert!(screen.contains(outcome), "{screen}");
        attachment
            .input
            .send(bytes::Bytes::from_static(b"\r"))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while state.sessions.get(sid).is_some() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            state.sessions.last_words(sid).unwrap().info.exit_status,
            Some(code)
        );
    }
}

// The install script is bash. On Windows every agent-plugin install runs the
// agent's commands as steps of a background job instead (`agent_install.rs`),
// which these tests don't drive.
#[cfg(unix)]
/// `update: true` runs the agent's own update in the same visible terminal:
/// the marketplace refreshed first (claude `update`, codex `upgrade`), then
/// claude's `plugin update` / codex's `plugin add` again; the completion
/// marker and the closing words as an install's.
#[tokio::test]
async fn agent_plugin_update_runs_the_agents_own_update() {
    use crate::agents::AgentKind;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    for (kind, calls) in [
        (
            AgentKind::Claude,
            "plugin marketplace update mycelium\nplugin update mycelium@mycelium\n",
        ),
        (
            AgentKind::Codex,
            "plugin marketplace upgrade mycelium\nplugin add mycelium@mycelium\n",
        ),
    ] {
        let state = test_state();
        install_first_party(&state, "mycelium").await;
        let ws = make_workspace(&state, "plugin-update-result").await;
        let root = root_of(&state, &ws);
        let bin = root.join("agent");
        std::fs::write(
            &bin,
            "#!/bin/bash\nprintf '%s\\n' \"$*\" >> calls\nprintf 'agent update output\\n'\n",
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        preset_agent(&state, kind, Ok(bin), Some("test"));
        let (status, result) = request(
            &state,
            Method::POST,
            &format!("/api/v1/workspaces/{ws}/plugins/mycelium/install"),
            Some(serde_json::json!({
                "agent": kind.as_str(),
                "agent_plugin_id": "mycelium@mycelium",
                "update": true,
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{result}");
        let sid = result["session_id"].as_str().unwrap();
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let info = state.sessions.get(sid).expect("update vanished");
                if info.title.as_deref() == Some("Plugin update finished") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("update never finished");
        assert_eq!(std::fs::read_to_string(root.join("calls")).unwrap(), calls);
        let sessions = state.sessions.clone();
        let attach_id = sid.to_string();
        let attachment = tokio::task::spawn_blocking(move || sessions.attach(&attach_id))
            .await
            .unwrap()
            .unwrap();
        let screen = String::from_utf8_lossy(&attachment.snapshot);
        assert!(
            screen.contains("Updated. Start a new agent session to load the new version."),
            "{screen}"
        );
        attachment
            .input
            .send(bytes::Bytes::from_static(b"\r"))
            .await
            .unwrap();
    }
}

/// Positional only, like the install: the update's refresh failing is said
/// and the update still runs, with the scope claude reported.
// The install script is bash. On Windows every agent-plugin install runs the
// agent's commands as steps of a background job instead (`agent_install.rs`),
// which these tests don't drive.
#[cfg(unix)]
#[test]
fn agent_plugin_update_script_continues_past_a_failed_refresh() {
    use std::os::unix::fs::PermissionsExt;

    let root = test_dir("plugin-update-script");
    let bin = root.join("agent");
    std::fs::write(
        &bin,
        "#!/bin/bash\nprintf '%s\\n' \"$*\" >> calls\nif [ \"$2\" = marketplace ]; then exit 1; fi\nexit 0\n",
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
    let completion = root.join("completion");
    let output = std::process::Command::new("/bin/bash")
        .args([
            "-c",
            include_str!("../plugins/install-agent.sh"),
            "chimaera-plugin-install",
            "Decks $(touch injected)",
            "claude",
            bin.to_str().unwrap(),
            "martinappberg/chimaera-plugin-pptx",
            "decks@chimaera-plugin-pptx",
            "update",
            completion.to_str().unwrap(),
            "",
            "update",
            "update",
            "chimaera-plugin-pptx",
            "project",
        ])
        .current_dir(&root)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let screen = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{screen}");
    assert_eq!(
        std::fs::read_to_string(root.join("calls")).unwrap(),
        "plugin marketplace update chimaera-plugin-pptx\nplugin update decks@chimaera-plugin-pptx -s project\n"
    );
    assert!(screen.contains("Marketplace refresh failed"), "{screen}");
    assert!(
        screen.contains("Updated. Start a new agent session"),
        "{screen}"
    );
    assert_eq!(std::fs::read(&completion).unwrap(), b"1");
    assert!(!root.join("injected").exists());
}

// The install script is bash. On Windows every agent-plugin install runs the
// agent's commands as steps of a background job instead (`agent_install.rs`),
// which these tests don't drive.
#[cfg(unix)]
#[test]
fn agent_plugin_install_treats_names_as_data() {
    let root = test_dir("plugin-install-quoting");
    let completion = root.join("completion");
    let name = "Mycelium's $(touch injected) `touch injected-too`";
    let output = std::process::Command::new("/bin/bash")
        .args([
            "-c",
            include_str!("../plugins/install-agent.sh"),
            "chimaera-plugin-install",
            name,
            "claude",
            "/usr/bin/true",
            "arjunrajlaboratory/mycelium",
            "mycelium@mycelium",
            "install",
            completion.to_str().unwrap(),
        ])
        .current_dir(&root)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains(name));
    assert_eq!(std::fs::read(&completion).unwrap(), b"1");
    assert!(!root.join("injected").exists());
    assert!(!root.join("injected-too").exists());
}

#[cfg(unix)]
#[test]
fn agent_plugin_install_explains_claude_git_without_blocking_cached_installs() {
    use std::os::unix::fs::PermissionsExt;

    for (agent, git_help, expected, hint) in [
        ("claude", Some("usage: git clone [--recursive]"), 1, true),
        ("claude", None, 1, true),
        ("claude", Some("usage: git clone [--recursive]"), 0, true),
        ("codex", Some("usage: git clone [--recursive]"), 0, false),
        ("claude", Some("--[no-]shallow-submodules"), 0, false),
    ] {
        let root = test_dir("plugin-install-git");
        let bin = root.join("agent");
        std::fs::write(&bin, format!("#!/bin/bash\nprintf '%s\\n' \"$*\" >> calls\nif [ \"$2\" = marketplace ]; then exit 1; fi\nexit {expected}\n")).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        if let Some(help) = git_help {
            let git = root.join("git");
            std::fs::write(&git, format!(
                "#!/bin/bash\nif [ \"$1\" = --version ]; then printf 'git version 1.8.3.1\\n'; else printf '%s\\n' '{help}'; exit 129; fi\n"
            )).unwrap();
            std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let completion = root.join("completion");
        let output = std::process::Command::new("/bin/bash")
            .args([
                "-c",
                include_str!("../plugins/install-agent.sh"),
                "chimaera-plugin-install",
                "Mycelium",
                agent,
                bin.to_str().unwrap(),
                "arjunrajlaboratory/mycelium",
                "mycelium@mycelium",
                "install",
                completion.to_str().unwrap(),
            ])
            .env("PATH", &root)
            .current_dir(&root)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let screen = String::from_utf8_lossy(&output.stdout);
        assert_eq!(output.status.code(), Some(expected), "{screen}");
        assert_eq!(
            std::fs::read_to_string(root.join("calls"))
                .unwrap()
                .lines()
                .count(),
            2
        );
        assert_eq!(screen.contains("Settings > Environment"), hint, "{screen}");
        if hint && git_help.is_some() {
            assert!(screen.contains("1.8.3.1"), "{screen}");
            assert!(screen.contains("--shallow-submodules"), "{screen}");
        }
        assert_eq!(std::fs::read(completion).unwrap(), b"1");
    }
}

#[cfg(unix)]
/// The Git binary path setting's git reaches the agent's plugin manager
/// ahead of an old system git — seen on a login node
/// whose /usr/bin/git is 1.8.3 while the setting pointed at a module's 2.45.
#[test]
fn agent_plugin_install_puts_the_resolved_git_first_on_path() {
    use std::os::unix::fs::PermissionsExt;

    let root = test_dir("plugin-install-git-dir");
    let exe = |path: &std::path::Path, body: &str| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    };
    exe(
        &root.join("old/git"),
        "#!/bin/bash\nprintf 'usage: git clone [--recursive]\\n'; exit 129\n",
    );
    exe(
        &root.join("new/git"),
        "#!/bin/bash\nprintf '%s\\n' '--[no-]shallow-submodules'; exit 129\n",
    );
    let bin = root.join("agent");
    exe(
        &bin,
        "#!/bin/bash\ncommand -v git >> seen\nif [ \"$2\" = marketplace ]; then exit 1; fi\nexit 0\n",
    );
    let completion = root.join("completion");
    let output = std::process::Command::new("/bin/bash")
        .args([
            "-c",
            include_str!("../plugins/install-agent.sh"),
            "chimaera-plugin-install",
            "Mycelium",
            "claude",
            bin.to_str().unwrap(),
            "arjunrajlaboratory/mycelium",
            "mycelium@mycelium",
            "install",
            completion.to_str().unwrap(),
            root.join("new").to_str().unwrap(),
        ])
        .env("PATH", root.join("old"))
        .current_dir(&root)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let screen = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{screen}");
    let seen = std::fs::read_to_string(root.join("seen")).unwrap();
    let new_git = root.join("new/git");
    assert!(
        seen.lines().all(|l| l == new_git.to_str().unwrap()),
        "{seen}"
    );
    // The failed marketplace fetch is explained against the git it used.
    assert!(!screen.contains("--shallow-submodules."), "{screen}");
}

#[cfg(unix)]
/// A CLI (or a manifest name echoed by the installer) can set any terminal
/// title. It must not retire the completion watcher before the install ends.
#[tokio::test]
async fn agent_plugin_install_ignores_forged_completion_title() {
    use crate::agents::AgentKind;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    let state = test_state();
    install_first_party(&state, "mycelium").await;
    let ws = make_workspace(&state, "plugin-install-forged-title").await;
    let root = root_of(&state, &ws);
    let bin = root.join("claude");
    std::fs::write(
        &bin,
        r#"#!/bin/bash
cd -- "${0%/*}" || exit 1
case "$2" in
    list) printf 'probe\n' >> probes; printf '[]\n';;
    install)
        printf '\033]2;Plugin installation finished\007'
        while [ ! -f release-install ]; do sleep 0.05; done
        ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
    preset_agent(&state, AgentKind::Claude, Ok(bin), Some("test"));
    preset_agent(
        &state,
        AgentKind::Codex,
        Err("test: unavailable".into()),
        None,
    );
    let report_url = format!("/api/v1/workspaces/{ws}/agent-plugins");
    let (status, _) = request(&state, Method::GET, &report_url, None).await;
    assert_eq!(status, StatusCode::OK);
    let probe_calls = || std::fs::read_to_string(root.join("probes")).unwrap();
    assert_eq!(probe_calls(), "probe\n");

    let (status, result) = request(
        &state,
        Method::POST,
        &format!("/api/v1/workspaces/{ws}/plugins/mycelium/install"),
        Some(serde_json::json!({"agent": "claude"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    let sid = result["session_id"].as_str().unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        while state.sessions.get(sid).unwrap().title.as_deref()
            != Some("Plugin installation finished")
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    // Cross the watcher's two-second poll while the real install is blocked.
    tokio::time::sleep(Duration::from_secs(3)).await;
    request(&state, Method::GET, &report_url, None).await;
    assert_eq!(probe_calls(), "probe\n", "title must not invalidate probes");
    assert_eq!(state.probes.changed_epoch(), 0);

    std::fs::write(root.join("release-install"), "").unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            request(&state, Method::GET, &report_url, None).await;
            if probe_calls() == "probe\nprobe\n" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("completion did not invalidate probes before terminal dismissal");
    assert_eq!(state.probes.changed_epoch(), 1);
    assert!(state.sessions.get(sid).is_some());
    state.sessions.kill(sid).unwrap();
}

async fn tools(state: &Arc<AppState>, sid: &str, key: &str) -> Vec<String> {
    let (status, out) = mcp_post(
        state,
        sid,
        key,
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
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

async fn instructions(state: &Arc<AppState>, sid: &str, key: &str) -> String {
    let (_, out) = mcp_post(
        state,
        sid,
        key,
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-06-18"}}),
    )
    .await;
    out["result"]["instructions"].as_str().unwrap().to_string()
}

fn root_of(state: &Arc<AppState>, ws: &str) -> PathBuf {
    lock(&state.workspaces).get(ws).unwrap().root
}

#[tokio::test]
async fn plugin_tools_appear_only_where_switched_on_and_present() {
    let state = test_state();
    install_first_party(&state, "mycelium").await;
    let ws = make_workspace(&state, "plugins-gate").await;
    let worker = inject_agent(&state, "wk");
    lock(&state.session_workspaces).insert(worker.clone(), ws.clone());
    let base = tools(&state, &worker, "wk").await;

    // A tool of an installed plugin that isn't on is refused at the call
    // gate too.
    let (status, out) = mcp_post(
        &state,
        &worker,
        "wk",
        serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": "knowledge_search", "arguments": {"query": "hi"}}}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        out["error"]["message"]
            .as_str()
            .unwrap()
            .contains("isn't switched on"),
        "{out}"
    );

    // Switched on, no footprint yet: nothing changes.
    let (status, _) = request(
        &state,
        Method::PUT,
        &format!("/api/v1/workspaces/{ws}/plugins/mycelium"),
        Some(serde_json::json!({"on": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tools(&state, &worker, "wk").await, base);

    // The footprint appears (mycelium set up): the tools and the paragraph
    // arrive on the very next connect — no cold-cache miss.
    std::fs::create_dir_all(root_of(&state, &ws).join(".living/findings")).unwrap();
    crate::plugins::refresh_detect(&state, &ws).await;
    let with = tools(&state, &worker, "wk").await;
    assert!(with.contains(&"knowledge_search".to_string()), "{with:?}");
    assert!(with.contains(&"knowledge_get".to_string()));
    // Within the first 4 KB: Claude Code truncates a server's instructions
    // past that, and chimaera's own text alone is longer.
    let said = instructions(&state, &worker, "wk").await;
    let at = said.find("Project knowledge (the mycelium plugin)");
    assert!(at.is_some_and(|i| i < 1_000), "{said}");

    // Switched back off: back to exactly the base list.
    request(
        &state,
        Method::PUT,
        &format!("/api/v1/workspaces/{ws}/plugins/mycelium"),
        Some(serde_json::json!({"on": false})),
    )
    .await;
    assert_eq!(tools(&state, &worker, "wk").await, base);
    state.sessions.kill(&worker).ok();
}

#[tokio::test]
async fn workspace_plugins_route_reports_on_detected_active() {
    let state = test_state();
    install_first_party(&state, "mycelium").await;
    let ws = make_workspace(&state, "plugins-route").await;
    std::fs::write(root_of(&state, &ws).join("MYCELIUM.md"), "# protocol").unwrap();
    lock(&state.workspaces)
        .set_plugin_on(&ws, "mycelium", true)
        .unwrap();
    let (status, out) = request(
        &state,
        Method::GET,
        &format!("/api/v1/workspaces/{ws}/plugins"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let myc = out["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "mycelium")
        .unwrap()
        .clone();
    assert_eq!(myc["on"], true);
    assert_eq!(myc["detected"], true);
    assert_eq!(myc["active"], true);
    assert!(!myc["adds"]["agents"].as_array().unwrap().is_empty());
    assert_eq!(myc["source"], "installed");
    assert_eq!(myc["first_party"], true);
    assert_eq!(myc["verified"], true, "{myc}");
    let other = crate::plugins::lock_entries()
        .iter()
        .find(|l| l.id != "mycelium")
        .expect("another first-party plugin");
    let available = out["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == other.id.as_str())
        .unwrap()
        .clone();
    assert_eq!(
        available["source"], "available",
        "not installed here: {available}"
    );
    assert_eq!(available["active"], false);
    assert_eq!(available["requires"], serde_json::json!([]));
    assert_eq!(available["recommends"], serde_json::json!([]));
}

/// The author's own words reach the card: the description, and the sentence
/// about the agent-side plugin it recommends (beside the agents' rows).
#[tokio::test]
async fn the_card_carries_the_authors_description_and_agent_plugin_summary() {
    crate::plugins::test_catalog::fixture();
    let state = test_state();
    let ws = make_workspace(&state, "plugins-words").await;
    let (status, out) = request(
        &state,
        Method::GET,
        &format!("/api/v1/workspaces/{ws}/plugins"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let card = out["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "test-fixture")
        .unwrap()
        .clone();
    assert!(
        card["description"]
            .as_str()
            .unwrap()
            .starts_with("A plugin that exists only for chimaera's own tests."),
        "{card}"
    );
    assert!(card["recommends_summary"]
        .as_str()
        .unwrap()
        .starts_with("The fixture's agent-side helper"));
    assert_eq!(card["requires_summary"], serde_json::Value::Null);
    assert_eq!(
        card["recommends"],
        serde_json::json!([{
            "agent": "claude",
            "id": "fixture-helper@fixture",
            "marketplace": "acme/fixture-helper",
            "source": null,
            "version": null,
            "installable": true,
        }])
    );
    // The catalog route says the same.
    let (_, all) = request(&state, Method::GET, "/api/v1/plugins", None).await;
    let listed = all["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "test-fixture")
        .unwrap()
        .clone();
    assert_eq!(listed["description"], card["description"]);
    assert_eq!(listed["recommends_summary"], card["recommends_summary"]);
}

/// Nothing ships inside the daemon: each first-party plugin is listed as
/// available (the lock's name, summary, pinned version and repository),
/// can't be switched on, and becomes an ordinary installed plugin when
/// installed — and available again when removed.
#[tokio::test]
async fn first_party_plugins_are_available_until_installed() {
    let state = test_state();
    let ws = make_workspace(&state, "plugins-available").await;
    let worker = inject_agent(&state, "kav");
    lock(&state.session_workspaces).insert(worker.clone(), ws.clone());
    let base = tools(&state, &worker, "kav").await;
    let entry = |state: &Arc<AppState>, id: &'static str| {
        let state = state.clone();
        async move {
            let (status, out) = request(&state, Method::GET, "/api/v1/plugins", None).await;
            assert_eq!(status, StatusCode::OK);
            out["plugins"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["id"] == id)
                .cloned()
                .unwrap()
        }
    };
    for l in crate::plugins::lock_entries() {
        let id = l.id.as_str();
        let (_, out) = request(&state, Method::GET, "/api/v1/plugins", None).await;
        let e = out["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == id)
            .cloned()
            .unwrap();
        assert_eq!(
            e,
            serde_json::json!({
                "id": id,
                "name": l.name,
                "summary": l.summary,
                "description": null,
                "homepage": null,
                "category": l.category,
                "adds": {"ui": [], "agents": []},
                "provides": {"knowledge": null, "mcp_tools": [], "views": []},
                "setup": null,
                "detect": [],
                "requires_summary": null,
                "recommends_summary": null,
                "version": l.version,
                "api": null,
                "tier": l.tier,
                "caps": l.caps,
                "can": [],
                "standing": "verified",
                "hold": null,
                "source": "available",
                "installed": false,
                "first_party": true,
                "verified": false,
                "repo": l.repo,
                "pinned_version": l.version,
            })
        );
    }

    // Nothing to switch on yet; switching off is harmless.
    let put = |on: bool| {
        let (state, ws) = (state.clone(), ws.clone());
        async move {
            request(
                &state,
                Method::PUT,
                &format!("/api/v1/workspaces/{ws}/plugins/mycelium"),
                Some(serde_json::json!({"on": on})),
            )
            .await
        }
    };
    let (status, body) = put(true).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "Mycelium isn't installed — install it first");
    assert_eq!(put(false).await.0, StatusCode::OK);
    for route in ["update", "check", "rollback"] {
        let (status, body) = request(
            &state,
            Method::POST,
            &format!("/api/v1/plugins/mycelium/{route}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{route}: {body}");
    }
    let (status, _) = request(&state, Method::DELETE, "/api/v1/plugins/mycelium", None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = request(&state, Method::POST, "/api/v1/plugins/nothing/check", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(tools(&state, &worker, "kav").await, base);

    // Installed (by path, with the release's SHA256SUMS): an ordinary
    // plugin, first-party and verified, whose switch now holds (its
    // footprint is here, so switched on it is active).
    std::fs::write(root_of(&state, &ws).join("MYCELIUM.md"), "# protocol").unwrap();
    install_first_party(&state, "mycelium").await;
    let e = entry(&state, "mycelium").await;
    let l = crate::plugins::lock_entry("mycelium").unwrap();
    assert_eq!(e["source"], "installed");
    assert_eq!(e["installed"], true);
    assert_eq!(e["first_party"], true);
    assert_eq!(e["verified"], true, "{e}");
    assert_eq!(e["sha256_wasm"], l.sha256_wasm.as_str());
    assert_eq!(e["pinned_version"], l.version.as_str());
    assert_eq!(e["repo"], l.repo.as_str());
    assert!(e["local_path"]
        .as_str()
        .unwrap()
        .ends_with("dist-test/mycelium"));
    let dir = state.plugin_catalog.root.join("mycelium").join(&l.version);
    for file in ["plugin.toml", "plugin.wasm", "SHA256SUMS", "local-path"] {
        assert!(dir.join(file).is_file(), "{file}");
    }
    assert_eq!(put(true).await.0, StatusCode::OK);
    let with = tools(&state, &worker, "kav").await;
    assert!(with.contains(&"knowledge_search".to_string()), "{with:?}");

    // Removed: available again, its tools gone, its switch kept for later.
    let (status, body) = request(&state, Method::DELETE, "/api/v1/plugins/mycelium", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["plugin"]["source"], "available");
    assert_eq!(entry(&state, "mycelium").await["source"], "available");
    assert_eq!(tools(&state, &worker, "kav").await, base);
    assert!(lock(&state.workspaces)
        .get(&ws)
        .unwrap()
        .plugins_on
        .contains(&"mycelium".to_string()));
    install_first_party(&state, "mycelium").await;
    assert!(
        tools(&state, &worker, "kav")
            .await
            .contains(&"knowledge_search".to_string()),
        "reinstalled, a plugin left on is active again"
    );
    state.sessions.kill(&worker).ok();
}

#[tokio::test]
async fn worker_settings_pre_allow_only_active_plugin_tools() {
    let tools = vec!["knowledge_search".to_string(), "knowledge_get".to_string()];
    let path = crate::agents::write_settings(
        &test_dir("run"),
        "s-plugin-allow",
        "K",
        1,
        None,
        None,
        None,
        Some(&tools),
        crate::agents::Compaction::default(),
        None,
        false,
    )
    .unwrap();
    let value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(
        value["permissions"]["allow"],
        serde_json::json!([
            "mcp__chimaera__notify",
            "mcp__chimaera__highlight_result",
            "mcp__chimaera__document_guide",
            "mcp__chimaera__check_document",
            "mcp__chimaera__open_browser",
            "mcp__chimaera__update_plan",
            "mcp__chimaera__open_items",
            "mcp__chimaera__suggest_thread",
            "mcp__chimaera__browser_snapshot",
            "mcp__chimaera__browser_screenshot",
            "mcp__chimaera__browser_inspect",
            "mcp__chimaera__browser_source",
            "mcp__chimaera__browser_console",
            "mcp__chimaera__browser_network",
            "mcp__chimaera__browser_wait",
            "mcp__chimaera__browser_show",
            "mcp__chimaera__browser_close",
            "mcp__chimaera__browser_pages",
            "mcp__chimaera__knowledge_search",
            "mcp__chimaera__knowledge_get"
        ])
    );
    let _ = std::fs::remove_file(path);
}

/// A stub agent for the background install tests: `plugin list` answers the
/// probe (and counts it), `marketplace` and `install`/`add`/`update` are
/// recorded; an install waits for `release-<agent>` and exits with its
/// contents. It refuses to run without the host Environment prelude.
#[cfg(unix)]
fn background_stub(root: &std::path::Path, name: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let bin = root.join(name);
    std::fs::write(
        &bin,
        format!(
            r#"#!/bin/bash
cd -- "${{0%/*}}" || exit 1
[ "$CHIMAERA_TEST_INSTALL_ENV" = host ] || exit 90
case "$2" in
    list) printf 'probe\n' >> probes; printf '[]\n';;
    marketplace) printf '%s\n' "$*" >> calls-{name}; printf 'refreshed\n';;
    install|add|update)
        printf '%s\n' "$*" >> calls-{name}
        while [ ! -f release-{name} ]; do sleep 0.05; done
        printf '\033[31magent install output\033[0m\n'
        printf 'survived\n' >> after-{name}
        exit "$(cat release-{name})"
        ;;
    *) printf '%s\n' "$*" >> other-{name};;
esac
"#
        ),
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
    bin
}

#[cfg(unix)]
async fn background_state(label: &str) -> (Arc<AppState>, String, PathBuf) {
    let state = test_state();
    install_first_party(&state, "mycelium").await;
    let ws = make_workspace(&state, label).await;
    let root = root_of(&state, &ws);
    let (status, _) = request(
        &state,
        Method::PUT,
        "/api/v1/environment",
        Some(serde_json::json!({"host": {"text": "export CHIMAERA_TEST_INSTALL_ENV=host"}})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    (state, ws, root)
}

#[cfg(unix)]
async fn post_background(
    state: &Arc<AppState>,
    ws: &str,
    agent: &str,
    update: bool,
) -> (StatusCode, serde_json::Value) {
    request(
        state,
        Method::POST,
        &format!("/api/v1/workspaces/{ws}/plugins/mycelium/install"),
        Some(serde_json::json!({
            "agent": agent,
            "agent_plugin_id": "mycelium@mycelium",
            "update": update,
            "background": true,
        })),
    )
    .await
}

/// The report's job for `agent` once `done` says so.
#[cfg(unix)]
async fn job_when(
    state: &Arc<AppState>,
    agent: &str,
    done: impl Fn(&serde_json::Value) -> bool,
) -> serde_json::Value {
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            if let Some(job) = crate::plugins::agent_install::report(state)
                .into_iter()
                .find(|j| j["agent"] == agent && done(j))
            {
                return job;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the job never reached the expected state")
}

/// `background: true` runs the terminal path's script, arguments and
/// Environment as a job: no session, the job in the POST's answer and in
/// the report while it runs and after, a second identical click joins, a
/// different one is refused, completion clears the probe cache and advances
/// the epoch, and an acknowledgement takes it out of the report.
// The install script is bash. On Windows every agent-plugin install runs the
// agent's commands as steps of a background job instead (`agent_install.rs`),
// which these tests don't drive.
#[cfg(unix)]
#[tokio::test]
async fn agent_plugin_background_install_runs_without_a_terminal() {
    use crate::agents::AgentKind;
    let (state, ws, root) = background_state("plugin-bg-install").await;
    let bin = background_stub(&root, "claude");
    preset_agent(&state, AgentKind::Claude, Ok(bin), Some("test"));
    preset_agent(
        &state,
        AgentKind::Codex,
        Err("test: unavailable".into()),
        None,
    );
    let report_url = format!("/api/v1/workspaces/{ws}/agent-plugins");
    let probes = || std::fs::read_to_string(root.join("probes")).unwrap_or_default();
    let (status, report) = request(&state, Method::GET, &report_url, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(report["installs"], serde_json::json!([]));
    assert_eq!(probes(), "probe\n");

    let (status, answer) = post_background(&state, &ws, "claude", false).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let job = &answer["job"];
    let id = job["id"].as_str().unwrap().to_string();
    assert_eq!(job["phase"], "running");
    assert_eq!(job["agent"], "claude");
    assert_eq!(job["plugin"], "mycelium");
    assert_eq!(job["agent_plugin_id"], "mycelium@mycelium");
    assert_eq!(job["mode"], "install");
    assert!(job["output"].is_null());
    assert!(state.sessions.list().is_empty(), "no terminal opens");
    // A start is announced without forgetting the agents' answers.
    assert_eq!(state.probes.changed_epoch(), 1);
    let (_, report) = request(&state, Method::GET, &report_url, None).await;
    assert_eq!(report["installs"][0]["id"], id.as_str());
    assert_eq!(report["installs"][0]["phase"], "running");
    assert_eq!(probes(), "probe\n", "a start keeps the probe cache");

    // The same click joins; another job for the agent is refused.
    let (status, again) = post_background(&state, &ws, "claude", false).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(again["job"]["id"], id.as_str());
    let (status, other) = post_background(&state, &ws, "claude", true).await;
    assert_eq!(status, StatusCode::CONFLICT, "{other}");
    assert!(other["error"]
        .as_str()
        .unwrap()
        .contains("already installing"));
    let ack = format!("/api/v1/agent-plugin-installs/claude/{id}/ack");
    let (status, _) = request(&state, Method::POST, &ack, None).await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "a running job can't be acknowledged"
    );

    std::fs::write(root.join("release-claude"), "0").unwrap();
    let done = job_when(&state, "claude", |j| j["phase"] != "running").await;
    assert_eq!(done["phase"], "done");
    assert_eq!(done["exit_status"], 0);
    assert!(done["output"].is_null(), "success shows no output");
    assert!(done["ended_ms"].as_u64().is_some());
    assert!(done["message"].as_str().unwrap().starts_with("Installed."));
    assert_eq!(
        std::fs::read_to_string(root.join("calls-claude")).unwrap(),
        "plugin marketplace add arjunrajlaboratory/mycelium\nplugin install mycelium@mycelium\n"
    );
    // Completion: the cache cleared (an epoch), then the job marked done
    // (another), so a refetch pairs "done" with a fresh answer.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while state.probes.changed_epoch() < 3 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(state.probes.changed_epoch(), 3);
    let (_, report) = request(&state, Method::GET, &report_url, None).await;
    assert_eq!(report["installs"][0]["phase"], "done");
    assert_eq!(
        probes(),
        "probe\nprobe\n",
        "completion cleared the probe cache"
    );
    assert!(state.sessions.list().is_empty());

    let (status, _) = request(&state, Method::POST, &ack, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(state.probes.changed_epoch(), 4);
    let (_, report) = request(&state, Method::GET, &report_url, None).await;
    assert_eq!(report["installs"], serde_json::json!([]));
    let (status, _) = request(&state, Method::POST, &ack, None).await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "acknowledging twice is harmless"
    );
    assert_eq!(state.probes.changed_epoch(), 4);
    let (status, _) = request(
        &state,
        Method::POST,
        "/api/v1/agent-plugin-installs/claude/nope/ack",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// A failure keeps the script's own words and the CLI's output (controls
/// stripped) on the job; an update runs the update arguments.
// The install script is bash. On Windows every agent-plugin install runs the
// agent's commands as steps of a background job instead (`agent_install.rs`),
// which these tests don't drive.
#[cfg(unix)]
#[tokio::test]
async fn agent_plugin_background_failure_carries_its_output() {
    use crate::agents::AgentKind;
    let (state, ws, root) = background_state("plugin-bg-failure").await;
    let bin = background_stub(&root, "codex");
    preset_agent(&state, AgentKind::Codex, Ok(bin), Some("test"));
    std::fs::write(root.join("release-codex"), "7").unwrap();
    let (status, answer) = post_background(&state, &ws, "codex", true).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["job"]["mode"], "update");
    let failed = job_when(&state, "codex", |j| j["phase"] != "running").await;
    assert_eq!(failed["phase"], "failed");
    assert_eq!(failed["exit_status"], 7);
    assert_eq!(failed["message"], "Update failed (exit 7).");
    let output = failed["output"].as_str().unwrap();
    assert!(output.contains("agent install output"), "{output}");
    assert!(output.contains("Update failed (exit 7)"), "{output}");
    assert!(!output.contains('\x1b'), "{output:?}");
    assert!(!output.contains("Press Enter"), "{output}");
    assert_eq!(
        std::fs::read_to_string(root.join("calls-codex")).unwrap(),
        "plugin marketplace upgrade mycelium\nplugin add mycelium@mycelium\n"
    );
    assert!(state.sessions.list().is_empty());
    // The next click replaces the finished job.
    std::fs::write(root.join("release-codex"), "0").unwrap();
    let (status, next) = post_background(&state, &ws, "codex", true).await;
    assert_eq!(status, StatusCode::OK);
    assert_ne!(next["job"]["id"], failed["id"]);
    let done = job_when(&state, "codex", |j| j["phase"] == "done").await;
    assert_eq!(done["id"], next["job"]["id"]);
}

/// Different agents run at once; a cancel stops only its own job and its
/// whole process group; the deadline stops a hung one and says so.
// The install script is bash. On Windows every agent-plugin install runs the
// agent's commands as steps of a background job instead (`agent_install.rs`),
// which these tests don't drive.
#[cfg(unix)]
#[tokio::test]
async fn agent_plugin_background_cancel_and_deadline_stop_the_group() {
    use crate::agents::AgentKind;
    let (state, ws, root) = background_state("plugin-bg-stop").await;
    let claude = background_stub(&root, "claude");
    let codex = background_stub(&root, "codex");
    preset_agent(&state, AgentKind::Claude, Ok(claude), Some("test"));
    preset_agent(&state, AgentKind::Codex, Ok(codex), Some("test"));
    state
        .agent_plugin_installs
        .set_deadline_for_tests(std::time::Duration::from_secs(4));
    let (status, a) = post_background(&state, &ws, "claude", false).await;
    assert_eq!(status, StatusCode::OK, "{a}");
    let (status, b) = post_background(&state, &ws, "codex", false).await;
    assert_eq!(status, StatusCode::OK, "{b}");
    let codex_id = b["job"]["id"].as_str().unwrap();
    // Wait until codex's install is under way, then stop it.
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while !std::fs::read_to_string(root.join("calls-codex"))
            .unwrap_or_default()
            .contains("plugin add")
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let (status, _) = request(
        &state,
        Method::DELETE,
        "/api/v1/agent-plugin-installs/codex/older-card",
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "an old card never stops a newer job"
    );
    let (status, stopping) = request(
        &state,
        Method::DELETE,
        &format!("/api/v1/agent-plugin-installs/codex/{codex_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{stopping}");
    let cancelled = job_when(&state, "codex", |j| j["phase"] != "running").await;
    assert_eq!(cancelled["phase"], "cancelled");
    assert!(cancelled["output"].is_null());

    let timed_out = job_when(&state, "claude", |j| j["phase"] != "running").await;
    assert_eq!(timed_out["phase"], "failed");
    assert!(
        timed_out["message"]
            .as_str()
            .unwrap()
            .contains("took longer than 4 seconds"),
        "{timed_out}"
    );
    // Neither stub got past its wait: the group was killed, not orphaned.
    std::fs::write(root.join("release-claude"), "0").unwrap();
    std::fs::write(root.join("release-codex"), "0").unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(!root.join("after-claude").exists());
    assert!(!root.join("after-codex").exists());
}

/// The terminal path's validation, plus a held plugin's manifest is never
/// acted on.
// The install script is bash. On Windows every agent-plugin install runs the
// agent's commands as steps of a background job instead (`agent_install.rs`),
// which these tests don't drive.
#[cfg(unix)]
#[tokio::test]
async fn agent_plugin_background_refusals() {
    use crate::agents::AgentKind;
    let (state, ws, root) = background_state("plugin-bg-refusals").await;
    let bin = background_stub(&root, "claude");
    preset_agent(&state, AgentKind::Claude, Ok(bin), Some("test"));
    let post = |body: serde_json::Value, ws: String| {
        let state = state.clone();
        async move {
            request(
                &state,
                Method::POST,
                &format!("/api/v1/workspaces/{ws}/plugins/mycelium/install"),
                Some(body),
            )
            .await
            .0
        }
    };
    let undeclared =
        serde_json::json!({"agent": "claude", "agent_plugin_id": "other@m", "background": true});
    assert_eq!(post(undeclared, ws.clone()).await, StatusCode::BAD_REQUEST);
    let fine = serde_json::json!({"agent": "claude", "background": true});
    assert_eq!(
        post(fine.clone(), "nope".into()).await,
        StatusCode::NOT_FOUND
    );
    let (status, _) = request(
        &state,
        Method::POST,
        &format!("/api/v1/workspaces/{ws}/plugins/no-such-plugin/install"),
        Some(fine.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = request(
        &state,
        Method::POST,
        "/api/v1/agent-plugin-installs/nobody/x/ack",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let policy = test_dir("plugin-bg-policy").join("policy.json");
    std::fs::write(&policy, r#"{"plugins": {"blocked": ["mycelium"]}}"#).unwrap();
    state.plugin_guard.set_policy_path_for_tests(policy);
    assert_eq!(post(fine, ws).await, StatusCode::CONFLICT);
    assert!(crate::plugins::agent_install::report(&state).is_empty());
    assert!(!root.join("calls-claude").exists());
}
