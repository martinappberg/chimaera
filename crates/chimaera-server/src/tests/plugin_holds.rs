//! Held files (`plugins::holds`): the native app's `POST /api/v1/fs/hold`,
//! the walk beneath the workspace that never follows a link, and the worker
//! that tells a waiting plugin once a hold ends. Owner-file
//! detection and the registry's caps are unit-tested in `plugins/holds.rs`.

use std::sync::atomic::Ordering;
use std::time::Duration;

use super::support::*;
use crate::plugins::holds::{self, HoldBy};
use crate::{app, AppState};

async fn hold(state: &Arc<AppState>, path: &str, held: bool) -> (StatusCode, serde_json::Value) {
    request(
        state,
        Method::POST,
        "/api/v1/fs/hold",
        Some(serde_json::json!({"path": path, "held": held})),
    )
    .await
}

fn deck(dir: &std::path::Path, name: &str) -> String {
    let path = dir.join(name);
    std::fs::write(&path, b"PK").unwrap();
    path.to_string_lossy().into_owned()
}

fn root_of(state: &Arc<AppState>, ws: &str) -> PathBuf {
    crate::lock(&state.workspaces).get(ws).unwrap().root
}

fn held(state: &Arc<AppState>, root: &std::path::Path, rel: &str) -> Option<HoldBy> {
    holds::held_blocking(state, root, std::path::Path::new(rel))
}

fn delivered(state: &Arc<AppState>) -> Vec<(String, String, String)> {
    crate::lock(&state.plugin_platform.holds.delivered).clone()
}

/// Wait up to 3 s for `n` deliveries.
async fn wait_delivered(state: &Arc<AppState>, n: usize) {
    for _ in 0..60 {
        if delivered(state).len() >= n {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("expected {n} deliveries, got {:?}", delivered(state));
}

#[tokio::test]
async fn the_hold_route_needs_the_bearer() {
    let state = test_state();
    let dir = test_dir("hold-auth");
    let path = deck(&dir, "a.pptx");
    let response = app(state.clone())
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/fs/hold")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({"path": path, "held": true}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(held(&state, &dir, "a.pptx"), None, "nothing registered");
}

#[tokio::test]
async fn the_hold_route_refuses_what_the_app_never_opens() {
    let state = test_state();
    let dir = test_dir("hold-refuse");
    let pptx = deck(&dir, "a.pptx");
    let macro_deck = deck(&dir, "m.pptm");
    let doc = deck(&dir, "d.docx");
    std::fs::create_dir(dir.join("folder.pptx")).unwrap();
    for (path, why) in [
        ("relative/a.pptx".to_string(), "absolute"),
        (format!("/{}.pptx", "x".repeat(4100)), "absolute"),
        (format!("{pptx}\0.pptx"), "absolute"),
        (macro_deck, "PowerPoint"),
        (doc, "PowerPoint"),
        (
            dir.join("gone.pptx").to_string_lossy().into_owned(),
            "not a file",
        ),
        (
            dir.join("folder.pptx").to_string_lossy().into_owned(),
            "not a file",
        ),
    ] {
        let (status, body) = hold(&state, &path, true).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path:.80}: {body}");
        assert!(body["error"].as_str().unwrap().contains(why), "{body}");
    }
    // A release of a path never held (or since deleted) is fine.
    let (status, _) = hold(&state, &dir.join("gone.pptx").to_string_lossy(), false).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    // Case-insensitive extension, like the app's.
    let upper = deck(&dir, "B.PPTX");
    assert_eq!(hold(&state, &upper, true).await.0, StatusCode::NO_CONTENT);
    assert_eq!(hold(&state, &pptx, true).await.0, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn an_app_hold_is_seen_by_its_canonical_path_until_released() {
    let state = test_state();
    let dir = test_dir("hold-app");
    let path = deck(&dir, "talk.pptx");
    std::fs::create_dir(dir.join("sub")).unwrap();
    assert_eq!(held(&state, &dir, "talk.pptx"), None);
    // The app names it through `sub/..`; the workspace names it plainly.
    let roundabout = dir.join("sub/../talk.pptx").to_string_lossy().into_owned();
    assert_eq!(
        hold(&state, &roundabout, true).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(held(&state, &dir, "talk.pptx"), Some(HoldBy::App));
    // An app hold wins over an owner file.
    std::fs::write(dir.join("~$talk.pptx"), b"name").unwrap();
    assert_eq!(held(&state, &dir, "talk.pptx"), Some(HoldBy::App));
    assert_eq!(hold(&state, &path, false).await.0, StatusCode::NO_CONTENT);
    assert_eq!(held(&state, &dir, "talk.pptx"), Some(HoldBy::Office));
    std::fs::remove_file(dir.join("~$talk.pptx")).unwrap();
    assert_eq!(held(&state, &dir, "talk.pptx"), None);
}

#[tokio::test]
async fn the_app_holds_at_most_its_cap() {
    let state = test_state();
    let dir = test_dir("hold-cap");
    let paths: Vec<String> = (0..=holds::APP_MAX)
        .map(|n| deck(&dir, &format!("{n}.pptx")))
        .collect();
    for path in &paths[..holds::APP_MAX] {
        assert_eq!(hold(&state, path, true).await.0, StatusCode::NO_CONTENT);
    }
    let (status, body) = hold(&state, &paths[holds::APP_MAX], true).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("close one"),
        "{body}"
    );
    // A refresh still goes through, and a release makes room.
    assert_eq!(
        hold(&state, &paths[0], true).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        hold(&state, &paths[0], false).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        hold(&state, &paths[holds::APP_MAX], true).await.0,
        StatusCode::NO_CONTENT
    );
}

#[tokio::test]
async fn a_watch_hears_once_when_the_owner_file_goes() {
    let state = test_state();
    state
        .plugin_platform
        .holds
        .assume_active
        .store(true, Ordering::SeqCst);
    let ws = make_workspace(&state, "hold-office").await;
    let root = root_of(&state, &ws);
    deck(&root, "a.pptx");
    std::fs::write(root.join("~$a.pptx"), b"name").unwrap();
    holds::watch(&state, "p", &ws, "a.pptx").unwrap();
    holds::watch(&state, "p", &ws, "a.pptx").unwrap();
    // Still held across several checks: nothing.
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(delivered(&state).is_empty());
    std::fs::remove_file(root.join("~$a.pptx")).unwrap();
    wait_delivered(&state, 1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        delivered(&state),
        vec![("p".to_string(), ws.clone(), "a.pptx".to_string())],
        "once"
    );
}

#[tokio::test]
async fn a_watch_hears_at_once_when_the_app_lets_go() {
    let state = test_state();
    state
        .plugin_platform
        .holds
        .assume_active
        .store(true, Ordering::SeqCst);
    let ws = make_workspace(&state, "hold-app-watch").await;
    let root = root_of(&state, &ws);
    let path = deck(&root, "b.pptx");
    assert_eq!(hold(&state, &path, true).await.0, StatusCode::NO_CONTENT);
    holds::watch(&state, "p", &ws, "b.pptx").unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(delivered(&state).is_empty());
    assert_eq!(hold(&state, &path, false).await.0, StatusCode::NO_CONTENT);
    wait_delivered(&state, 1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        delivered(&state),
        vec![("p".to_string(), ws.clone(), "b.pptx".to_string())]
    );
}

#[tokio::test]
async fn a_watch_whose_plugin_or_workspace_went_is_dropped_silently() {
    let state = test_state();
    let ws = make_workspace(&state, "hold-gone").await;
    let root = root_of(&state, &ws);
    deck(&root, "c.pptx");
    // Not active there (nothing is switched on): dropped, never delivered,
    // and its slot is free again.
    holds::watch(&state, "p", &ws, "c.pptx").unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(delivered(&state).is_empty());
    for n in 0..holds::WATCH_PER_PLUGIN {
        holds::watch(&state, "p", &ws, &format!("{n}.pptx")).unwrap();
    }
    // Forgetting the workspace clears its watches too.
    holds::forget_workspace(&state, &ws);
    holds::forget_plugin(&state, "p");
    for n in 0..holds::WATCH_PER_PLUGIN {
        holds::watch(&state, "p", "elsewhere", &format!("{n}.pptx")).unwrap();
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(delivered(&state).is_empty());
}

/// A link anywhere in the path answers "not held" for both halves: a
/// plugin cannot learn through `held` whether a deck outside the workspace
/// is open (by an owner file there, or by the app).
// Symlinks need privileges on Windows.
#[cfg(unix)]
#[tokio::test]
async fn a_hold_is_never_looked_up_through_a_symlink() {
    let state = test_state();
    let root = test_dir("hold-link-root");
    let outside = test_dir("hold-link-outside");
    let target = deck(&outside, "x.pptx");
    std::fs::write(outside.join("~$x.pptx"), b"name").unwrap();
    std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
    std::os::unix::fs::symlink(&target, root.join("y.pptx")).unwrap();
    std::fs::create_dir(root.join("real")).unwrap();
    std::os::unix::fs::symlink(&outside, root.join("real/deeper")).unwrap();
    // Seen from where it is, it is held.
    assert_eq!(held(&state, &outside, "x.pptx"), Some(HoldBy::Office));
    // Through a linked folder, at any depth, or as a linked file: not.
    assert_eq!(held(&state, &root, "link/x.pptx"), None);
    assert_eq!(held(&state, &root, "real/deeper/x.pptx"), None);
    assert_eq!(held(&state, &root, "y.pptx"), None);
    // The app's hold on it is not seen through the links either.
    assert_eq!(hold(&state, &target, true).await.0, StatusCode::NO_CONTENT);
    assert_eq!(held(&state, &outside, "x.pptx"), Some(HoldBy::App));
    assert_eq!(held(&state, &root, "link/x.pptx"), None);
    assert_eq!(held(&state, &root, "y.pptx"), None);
    // Not a plain relative path: nothing.
    assert_eq!(held(&state, &root, "../x.pptx"), None);
    assert_eq!(held(&state, &root, ""), None);
}

/// The route's look at the path is file work like any other: it waits for
/// a `fs::FILESYSTEM_WORK` permit, so a stalled mount cannot pile up
/// blocked threads one app refresh at a time.
#[tokio::test]
async fn the_hold_route_waits_for_the_file_work_limiter() {
    let state = test_state();
    let dir = test_dir("hold-limiter");
    let path = deck(&dir, "a.pptx");
    let all = crate::fs::FILESYSTEM_WORK.acquire_many(8).await.unwrap();
    let call = {
        let state = state.clone();
        let path = path.clone();
        tokio::spawn(async move { hold(&state, &path, true).await.0 })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!call.is_finished(), "it waited for a permit");
    drop(all);
    assert_eq!(call.await.unwrap(), StatusCode::NO_CONTENT);
    assert_eq!(held(&state, &dir, "a.pptx"), Some(HoldBy::App));
}
