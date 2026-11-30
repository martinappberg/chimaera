//! What an agent is handed of active plugins' guidance, through the real
//! MCP endpoint and the routes: two plugins on in one workspace are named
//! first and the one with a paragraph leads whole; the guidance route and
//! the no-daemon measurement (`chimaera plugin caps`) report the same
//! build. (A build that may not run is not measured: `plugin_trust.rs`.)

use super::support::*;
use crate::{lock, AppState};

async fn initialize(state: &Arc<AppState>, sid: &str, key: &str) -> String {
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

#[tokio::test]
async fn two_active_plugins_are_named_first_and_the_paragraph_leads_whole() {
    crate::plugins::test_catalog::fixture();
    let state = test_state();
    install_first_party(&state, "mycelium").await;
    let ws = make_workspace(&state, "guidance-two").await;
    let root = lock(&state.workspaces).get(&ws).unwrap().root;
    std::fs::create_dir_all(root.join(".living/findings")).unwrap();
    let sid = inject_agent(&state, "gk");
    lock(&state.session_workspaces).insert(sid.clone(), ws.clone());
    for id in ["mycelium", "test-fixture"] {
        lock(&state.workspaces)
            .set_plugin_on(&ws, id, true)
            .unwrap();
    }
    crate::plugins::refresh_detect(&state, &ws).await;
    // The layout of what is offered, not its timing: both builds have
    // answered (a session asking during a compile past the offer wait gets
    // provisional tools and no paragraph: `plugin_offers.rs`).
    for id in ["mycelium", "test-fixture"] {
        let m = crate::plugins::manifest(&state, id).unwrap();
        state.plugin_runtime.guidance(&state, &m).await.unwrap();
    }

    let said = initialize(&state, &sid, "gk").await;
    // One host-written line names both, each with the tool to start with
    // (neither has a guide tool, so its first tool), inside what Codex
    // shows of a tool description.
    let line = said.lines().next().unwrap();
    assert!(line.starts_with("Plugins on here: "), "{said}");
    assert!(line.contains("Mycelium (knowledge_search)"), "{line}");
    assert!(line.contains("Test fixture (echo)"), "{line}");
    let named = line
        .find("Test fixture (echo)")
        .unwrap()
        .max(line.find("Mycelium").unwrap());
    assert!(named < crate::plugins::lead::CODEX_OPENING, "{line}");
    // Then the one paragraph there is, whole, before chimaera's own text.
    let paragraph = said
        .find("Project knowledge (the mycelium plugin)")
        .unwrap();
    let own = said.find("Chimaera linked terminals").unwrap();
    assert_eq!(paragraph, line.len() + 2, "{said}");
    assert!(paragraph < own);
    assert!(!said.contains("Cut to fit"), "{said}");

    // One plugin on: no line of names, its paragraph opens the instructions.
    lock(&state.workspaces)
        .set_plugin_on(&ws, "test-fixture", false)
        .unwrap();
    crate::plugins::refresh_detect(&state, &ws).await;
    let said = initialize(&state, &sid, "gk").await;
    assert!(
        said.starts_with("Project knowledge (the mycelium plugin)"),
        "{said}"
    );
    state.sessions.kill(&sid).ok();
}

#[tokio::test]
async fn the_guidance_route_and_the_offline_measurement_agree() {
    let state = test_state();
    install_first_party(&state, "mycelium").await;
    let (status, out) = request(
        &state,
        Method::GET,
        "/api/v1/plugins/mycelium/guidance",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["id"], "mycelium");
    let report = &out["guidance"];
    let bytes = report["bytes"].as_u64().unwrap();
    assert!(bytes > 100 && bytes < 1022, "{report}");
    assert_eq!(report["alone"], 2046);
    assert_eq!(report["guide_tool"], serde_json::Value::Null);
    assert!(report["opening"]
        .as_str()
        .unwrap()
        .starts_with("Project knowledge (the mycelium plugin)"));
    // It has no guide tool, and says so; nothing else is wrong with it.
    let warnings = report["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].as_str().unwrap().contains("no guide tool"));

    // `chimaera plugin caps plugin.toml` beside the built component: the
    // same report, with no daemon state at all.
    let dir = crate::plugins::test_catalog::dist_test_dir("mycelium");
    let manifest = std::fs::read_to_string(dir.join("plugin.toml")).unwrap();
    let wasm = std::fs::read(dir.join("plugin.wasm")).unwrap();
    let offline = crate::plugins::lead::measure(&manifest, wasm)
        .await
        .unwrap();
    assert_eq!(&offline, report);
    let lines = crate::plugins::lead::report_lines(&offline);
    assert!(
        lines[0].starts_with(&format!("guidance: {bytes} of 2046 bytes (whole beside")),
        "{lines:?}"
    );

    // A component that is not the manifest's is refused, as a daemon would.
    let other = std::fs::read(
        crate::plugins::test_catalog::dist_test_dir("test-fixture").join("plugin.wasm"),
    )
    .unwrap();
    let refused = crate::plugins::lead::measure(&manifest, other)
        .await
        .unwrap_err();
    assert!(refused.contains("is refused"), "{refused}");
    assert!(
        crate::plugins::lead::measure(&manifest, b"not wasm".to_vec())
            .await
            .is_err()
    );

    let (status, out) = request(&state, Method::GET, "/api/v1/plugins/nope/guidance", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{out}");
}
