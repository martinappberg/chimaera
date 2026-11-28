//! A plugin's status above a file (`status/1`, API 0.5), proven with the
//! package fixture (`plugins/test-package`, built into `plugins/dist-test`
//! by `scripts/build-plugins.sh`): its `pkg_status` tool publishes the
//! status, the surface route reads the one above a file, a button comes
//! back through `status-actions` to its `on-action` (recorded, `pkg_log`),
//! a withdrawn button or a stale file is refused, and switching the plugin
//! off takes its statuses with it.

use serde_json::{json, Value};

use super::support::*;
use crate::AppState;

const PID: &str = "test-package";

fn fixture() -> Arc<crate::plugins::Manifest> {
    use crate::plugins::test_catalog::{add, dist_test_bytes, dist_test_text};
    add(
        &dist_test_text("test-package/plugin.toml"),
        dist_test_bytes("test-package/plugin.wasm"),
    )
}

async fn switch(state: &Arc<AppState>, ws: &str, on: bool) {
    let (status, body) = request(
        state,
        Method::PUT,
        &format!("/api/v1/workspaces/{ws}/plugins/{PID}"),
        Some(json!({"on": on})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// A fixture tool's answer: its text parsed as JSON, or `{"error": text}`
/// when the call failed (the host's words).
async fn tool(state: &Arc<AppState>, ws: &str, name: &str, args: Value) -> Value {
    let m = fixture();
    let answer = state
        .plugin_runtime
        .call_tool(state, &m, ws, "s-status", name, &args)
        .await;
    let text = answer["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    if answer["isError"] == true {
        return json!({"error": text});
    }
    serde_json::from_str(&text).unwrap_or(Value::String(text))
}

async fn status_of(state: &Arc<AppState>, ws: &str, file: &str) -> Vec<Value> {
    let (status, body) = request(
        state,
        Method::GET,
        &format!("/api/v1/workspaces/{ws}/surfaces/status/1?file={file}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["items"].as_array().cloned().unwrap_or_default()
}

async fn press(state: &Arc<AppState>, ws: &str, action: &str, file: &str) -> (StatusCode, Value) {
    request(
        state,
        Method::POST,
        &format!("/api/v1/workspaces/{ws}/plugins/{PID}/status-actions/{action}"),
        Some(json!({"file": file})),
    )
    .await
}

#[tokio::test]
async fn a_status_shows_above_its_file_and_its_buttons_reach_the_plugin() {
    fixture();
    let state = test_state();
    let ws = make_workspace(&state, "status-chip").await;
    switch(&state, &ws, true).await;
    let mut mark = state.plugin_runtime.events_head();

    let published = tool(
        &state,
        &ws,
        "pkg_status",
        json!({"path": "talks/a.pptx", "text": "2 changes waiting until PowerPoint closes",
               "tone": "warn", "detail": "Slides 3 and 4.\nThey apply when the deck closes.",
               "actions": [{"id": "apply", "label": "Apply now", "tone": "primary"},
                           {"id": "discard", "label": "Discard", "tone": "danger"},
                           {"id": "show", "label": "Show"}]}),
    )
    .await;
    assert!(published.get("error").is_none(), "{published}");

    // The one above that file, kept with only the keys the client draws.
    let items = status_of(&state, &ws, "talks/a.pptx").await;
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0]["plugin"], PID);
    assert_eq!(items[0]["key"], "talks/a.pptx");
    let data = &items[0]["data"];
    assert_eq!(data["text"], "2 changes waiting until PowerPoint closes");
    assert_eq!(data["tone"], "warn");
    assert_eq!(
        data["actions"][1],
        json!({"id": "discard", "label": "Discard", "tone": "danger"})
    );
    // Another file shows nothing.
    assert!(status_of(&state, &ws, "talks/b.pptx").await.is_empty());

    // Windows on this workspace are told which file's status changed.
    let frames: Vec<Value> = state
        .plugin_runtime
        .events_since(&mut mark, Some(&ws))
        .iter()
        .map(|f| serde_json::from_str(f).unwrap())
        .collect();
    assert!(
        frames.iter().any(|f| f["type"] == "surface"
            && f["surface"] == "status/1"
            && f["key"] == "talks/a.pptx"),
        "{frames:?}"
    );

    // A button: on-action("", id, {"file", "status": true}), answered as a
    // file action is.
    let (status, answer) = press(&state, &ws, "apply", "talks/a.pptx").await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["message"], "apply on talks/a.pptx");
    let log = tool(&state, &ws, "pkg_log", json!({})).await;
    assert!(log.to_string().contains("apply"), "{log}");
    assert!(log.to_string().contains("talks/a.pptx"), "{log}");

    // A button it does not show, a file it shows no status above, a path
    // outside what it acts on, a malformed id: refused in words.
    let (status, body) = press(&state, &ws, "rename", "talks/a.pptx").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(body["error"].as_str().unwrap().contains("no longer offers"));
    let (status, _) = press(&state, &ws, "apply", "talks/b.pptx").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = press(&state, &ws, "apply", "notes.txt").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = press(&state, &ws, "apply", "../a.pptx").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = press(&state, &ws, "Apply", "talks/a.pptx").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // The plugin withdraws Discard: a chip drawn before cannot fire it.
    let republished = tool(
        &state,
        &ws,
        "pkg_status",
        json!({"path": "talks/a.pptx", "text": "Applying…", "tone": "busy",
               "actions": [{"id": "show", "label": "Show"}]}),
    )
    .await;
    assert!(republished.get("error").is_none(), "{republished}");
    let (status, _) = press(&state, &ws, "discard", "talks/a.pptx").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = press(&state, &ws, "show", "talks/a.pptx").await;
    assert_eq!(status, StatusCode::OK);

    // Publishing above a file it neither acts on nor claims, or a line
    // past its cap, is the tool's error in the host's words.
    let refused = tool(
        &state,
        &ws,
        "pkg_status",
        json!({"path": "notes.txt", "text": "hello"}),
    )
    .await;
    assert!(
        refused["error"]
            .as_str()
            .unwrap_or_default()
            .contains("no file action or file kind"),
        "{refused}"
    );
    let refused = tool(
        &state,
        &ws,
        "pkg_status",
        json!({"path": "talks/a.pptx", "text": "x".repeat(121)}),
    )
    .await;
    assert!(
        refused["error"]
            .as_str()
            .unwrap_or_default()
            .contains("1–120 characters"),
        "{refused}"
    );

    // No text removes it.
    let removed = tool(&state, &ws, "pkg_status", json!({"path": "talks/a.pptx"})).await;
    assert!(removed.get("error").is_none(), "{removed}");
    assert!(status_of(&state, &ws, "talks/a.pptx").await.is_empty());
    let (status, _) = press(&state, &ws, "show", "talks/a.pptx").await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Switched off, its statuses go with it, and its buttons answer 409.
    tool(
        &state,
        &ws,
        "pkg_status",
        json!({"path": "deck.pptx", "text": "1 change waiting", "actions": [{"id": "apply", "label": "Apply now"}]}),
    )
    .await;
    assert_eq!(status_of(&state, &ws, "deck.pptx").await.len(), 1);
    switch(&state, &ws, false).await;
    assert!(status_of(&state, &ws, "deck.pptx").await.is_empty());
    let (status, _) = press(&state, &ws, "apply", "deck.pptx").await;
    assert_eq!(status, StatusCode::CONFLICT);
    switch(&state, &ws, true).await;
    assert!(
        status_of(&state, &ws, "deck.pptx").await.is_empty(),
        "switching back on starts over"
    );
}

/// What needs no component: a plugin the catalog does not know cannot
/// publish or remove a status (its api and its patterns are what allow a
/// key), and the raw cap bounds what is parsed.
#[tokio::test]
async fn a_status_is_refused_before_it_is_kept() {
    fixture();
    let state = test_state();
    let publish = |plugin: &'static str, text: String| {
        let state = state.clone();
        async move {
            crate::plugins::surfaces::publish(&state, plugin, "ws", "status/1", "a.pptx", &text)
                .await
        }
    };
    let err = publish("ghost", r#"{"text":"x"}"#.into())
        .await
        .unwrap_err();
    assert!(err.contains("no plugin ghost"), "{err}");
    let err = publish("ghost", "null".into()).await.unwrap_err();
    assert!(err.contains("no plugin ghost"), "{err}");
    publish(PID, "null".into()).await.unwrap();
    let big = format!(r#"{{"text":"x","pad":"{}"}}"#, "y".repeat(9 << 10));
    let err = publish(PID, big).await.unwrap_err();
    assert!(err.contains("status/1 is at most 8 KiB"), "{err}");
    let err = publish(PID, r#"{"text":""}"#.into()).await.unwrap_err();
    assert!(err.contains("1–120 characters"), "{err}");
}

/// `status/1` came with API 0.5: a plugin pinned at 0.4 (or earlier) whose
/// next release starts publishing one would gain a chip with buttons
/// without its capability digest changing, so it is refused, for the
/// publish and for the button route alike.
#[tokio::test]
async fn a_status_needs_api_0_5() {
    const OLD: &str = "test-status-04";
    crate::plugins::test_catalog::add(
        &format!(
            "id = \"{OLD}\"\nname = \"Old status\"\nversion = \"0.1.0\"\nsummary = \"x\"\n\
             api = \"0.4\"\n[[actions]]\nmatch = [\"*.pptx\"]\nlabel = \"Note\"\n\
             action = \"note\"\n"
        ),
        crate::plugins::test_catalog::fixture_wasm(),
    );
    let state = test_state();
    let ws = make_workspace(&state, "status-old-api").await;
    crate::lock(&state.workspaces)
        .set_plugin_on(&ws, OLD, true)
        .unwrap();

    let err = crate::plugins::surfaces::publish(
        &state,
        OLD,
        &ws,
        "status/1",
        "a.pptx",
        r#"{"text":"1 change waiting","actions":[{"id":"apply","label":"Apply"}]}"#,
    )
    .await
    .unwrap_err();
    assert!(
        err.contains("status/1 needs api = \"0.5\" or later"),
        "{err}"
    );
    assert!(status_of(&state, &ws, "a.pptx").await.is_empty());

    let (status, body) = request(
        &state,
        Method::POST,
        &format!("/api/v1/workspaces/{ws}/plugins/{OLD}/status-actions/apply"),
        Some(json!({"file": "a.pptx"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body["error"]
            .as_str()
            .unwrap_or_default()
            .contains("needs api = \"0.5\" or later"),
        "{body}"
    );
}
