//! Curated plugins (the lock's ids, from the lock's repositories) and the
//! pin moving under them, as a newer chimaera moves it: the lock is the
//! maintainers' approval, so Install, Update, Use previous and the
//! workspace switch never ask, and where a release from a curated
//! repository still asks, it is a click, not a typed name. A build the lock
//! pinned before stays verified by `plugins.history`, the embedded list of
//! past pins — never by anything this host wrote. Each test pins its own id
//! (`pin_for_tests`, `history_for_tests`), so no other test sees it; the
//! builds are LaTeX's pinned release (privileged) or the host's fixture
//! (sandboxed) renamed to that id.

use serde_json::{json, Value};

use super::plugin_updates::*;
use super::support::*;
use crate::plugins::revoke::{Entry, Level};
use crate::plugins::{history_for_tests, parse_manifest, pin_for_tests, Locked, PastPin};
use crate::AppState;

/// `base` with a custom section naming build `n`: a different component
/// (and sha256) per version, as real releases are.
fn build(base: &[u8], n: u8) -> Vec<u8> {
    let mut w = base.to_vec();
    w.extend([0x00, 0x03, 0x01, b'v', n]);
    w
}

/// LaTeX's pinned release as plugin `id` at `version`, released from
/// `acme/<id>`: a privileged plugin (it runs programs).
fn privileged(id: &str, version: &str, n: u8) -> (String, Vec<u8>) {
    let (l, toml, wasm, _) = locked_release("latex");
    let toml = toml
        .replacen("id = \"latex\"", &format!("id = \"{id}\""), 1)
        .replacen(
            &format!("version = \"{}\"", l.version),
            &format!("version = \"{version}\""),
            1,
        )
        .replacen(
            &format!("github = \"{}\"", l.repo),
            &format!("github = \"acme/{id}\""),
            1,
        );
    (toml, build(&wasm, n))
}

/// The fixture as plugin `id` at `version`: sandboxed.
fn sandboxed(id: &str, version: &str, n: u8) -> (String, Vec<u8>) {
    (manifest(false, id, version, ""), build(&v1_wasm(), n))
}

/// Pin this build as the lock's entry for its id (again: the pin moves).
fn pin(toml: &str, wasm: &[u8]) {
    let m = parse_manifest(toml).unwrap();
    pin_for_tests(Locked {
        id: m.id.clone(),
        name: m.name.clone(),
        summary: m.summary.clone(),
        category: "writing".into(),
        version: m.version.clone(),
        repo: format!("acme/{}", m.id),
        sha256_wasm: crate::fs::sha256_hex(wasm),
        sha256_toml: crate::fs::sha256_hex(toml.as_bytes()),
        tier: m.caps.tier().as_str().into(),
        caps: m.caps.digest(),
    });
}

/// The pin moves from `old` to `new`, as a lock bump does: the outgoing pin
/// joins the history.
fn move_pin(old: &(String, Vec<u8>), new: &(String, Vec<u8>)) {
    let m = parse_manifest(&old.0).unwrap();
    history_for_tests(PastPin {
        id: m.id,
        version: m.version,
        sha256_wasm: crate::fs::sha256_hex(&old.1),
        sha256_toml: crate::fs::sha256_hex(old.0.as_bytes()),
    });
    pin(&new.0, &new.1);
}

/// Publish a build as its repository's latest release.
fn publish(fake: &FakeReleases, toml: &str, wasm: &[u8]) {
    let m = parse_manifest(toml).unwrap();
    fake.publish(&format!("acme/{}", m.id), &m.version, toml, wasm);
}

async fn pinned_install(state: &Arc<AppState>, id: &str) -> Value {
    let (status, body) = request(
        state,
        Method::POST,
        &format!("/api/v1/plugins/{id}/install"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["plugin"]["standing"], "verified", "{body}");
    body
}

/// A change as the user's plain click: no trust answer sent.
async fn click(state: &Arc<AppState>, uri: &str) -> (StatusCode, Value) {
    request(state, Method::POST, uri, None).await
}

fn policy(state: &Arc<AppState>, text: &str) {
    let file = test_dir("curated-policy").join("policy.json");
    std::fs::write(&file, text).unwrap();
    state.plugin_guard.set_policy_path_for_tests(file);
}

async fn install_release(state: &Arc<AppState>, id: &str, version: &str) -> (StatusCode, Value) {
    request(
        state,
        Method::POST,
        "/api/v1/plugins/install",
        Some(json!({"github": format!("acme/{id}"), "version": version})),
    )
    .await
}

async fn standing(state: &Arc<AppState>, id: &str) -> Value {
    listed(state, id).await["standing"].clone()
}

/// Cause 1: Update to the version the lock now pins runs the pinned
/// release, verified — never a trust prompt.
#[tokio::test]
async fn an_update_to_the_pinned_release_never_asks() {
    let fake = FakeReleases::start().await;
    let state = state_for(&fake);
    let b1 = privileged("cur-up", "1.0.0", 1);
    let b2 = privileged("cur-up", "1.1.0", 2);
    publish(&fake, &b1.0, &b1.1);
    publish(&fake, &b2.0, &b2.1);
    pin(&b1.0, &b1.1);
    pinned_install(&state, "cur-up").await;
    move_pin(&b1, &b2);
    reload(&state).await;

    let (status, body) = click(&state, "/api/v1/plugins/cur-up/update").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["version"], "1.1.0");
    assert_eq!(body["plugin"]["standing"], "verified");
    assert_eq!(body["plugin"]["first_party"], true);
    assert_eq!(body["plugin"]["update"], Value::Null);
}

/// Cause 2: a build the lock pinned keeps its standing once a newer
/// chimaera pins a later version (the history lists it) — on, switchable,
/// and nothing written on this host for it.
#[tokio::test]
async fn a_build_once_pinned_keeps_its_standing_after_the_pin_moves() {
    let fake = FakeReleases::start().await;
    let state = state_for(&fake);
    let b1 = privileged("cur-keep", "1.0.0", 1);
    let b2 = privileged("cur-keep", "1.1.0", 2);
    publish(&fake, &b1.0, &b1.1);
    pin(&b1.0, &b1.1);
    pinned_install(&state, "cur-keep").await;
    assert!(crate::plugins::trust::records_for_tests(&state).is_empty());
    move_pin(&b1, &b2);
    reload(&state).await;

    let entry = listed(&state, "cur-keep").await;
    assert_eq!(entry["standing"], "verified", "{entry}");
    assert_eq!(entry["hold"], Value::Null, "{entry}");
    let (ws, sid) = workspace_with(&state, "cur-keep", "kc2", &["cur-keep"]).await;
    let on: Vec<String> = crate::plugins::active(&state, &ws)
        .await
        .iter()
        .map(|m| m.id.clone())
        .collect();
    assert_eq!(on, ["cur-keep"]);
    // No trust of the user's to withdraw: the route says so.
    let (status, out) = request(
        &state,
        Method::DELETE,
        "/api/v1/plugins/cur-keep/trust",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{out}");
    assert!(
        out["error"].as_str().unwrap().contains("curated list"),
        "{out}"
    );
    state.sessions.kill(&sid).ok();
}

/// Cause 3 and B: behind the pin, the card offers the pinned version at
/// once (the lock is embedded: no check); at the pin, a release ahead of it
/// that would ask is not offered.
#[tokio::test]
async fn offers_follow_the_pin_and_never_lead_to_a_prompt() {
    let fake = FakeReleases::start().await;
    let state = state_for(&fake);
    let b1 = privileged("cur-offer", "1.0.0", 1);
    let b2 = privileged("cur-offer", "1.1.0", 2);
    let b3 = privileged("cur-offer", "1.2.0", 3);
    publish(&fake, &b1.0, &b1.1);
    publish(&fake, &b2.0, &b2.1);
    pin(&b1.0, &b1.1);
    pinned_install(&state, "cur-offer").await;
    move_pin(&b1, &b2);
    reload(&state).await;
    let hits = fake.hits();
    let entry = listed(&state, "cur-offer").await;
    assert_eq!(entry["update"]["version"], "1.1.0", "{entry}");
    assert_eq!(fake.hits(), hits, "no network for the pinned offer");
    let (status, body) = click(&state, "/api/v1/plugins/cur-offer/check").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["update"]["version"], "1.1.0", "{body}");

    assert_eq!(
        click(&state, "/api/v1/plugins/cur-offer/update").await.0,
        StatusCode::OK
    );
    publish(&fake, &b3.0, &b3.1);
    let (status, body) = click(&state, "/api/v1/plugins/cur-offer/check").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["update"], Value::Null, "{body}");
    assert_eq!(listed(&state, "cur-offer").await["update"], Value::Null);
}

/// Cause 3 alone: at the pin, GitHub's latest release of a privileged
/// curated plugin could only install through a prompt, so it isn't
/// offered; a sandboxed one's next release with the lock's digest is
/// verified on install, so it is.
#[tokio::test]
async fn a_release_past_the_pin_is_offered_only_when_it_would_not_ask() {
    let fake = FakeReleases::start().await;
    let state = state_for(&fake);
    let b1 = privileged("cur-ahead-offer", "1.0.0", 1);
    let b3 = privileged("cur-ahead-offer", "1.2.0", 3);
    publish(&fake, &b1.0, &b1.1);
    pin(&b1.0, &b1.1);
    pinned_install(&state, "cur-ahead-offer").await;
    publish(&fake, &b3.0, &b3.1);
    let (status, body) = click(&state, "/api/v1/plugins/cur-ahead-offer/check").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["update"], Value::Null, "{body}");
    assert_eq!(
        listed(&state, "cur-ahead-offer").await["update"],
        Value::Null
    );

    let (s1, v1) = sandboxed("cur-offer-sb", "1.0.0", 1);
    let (s2, v2) = sandboxed("cur-offer-sb", "1.0.1", 2);
    publish(&fake, &s1, &v1);
    pin(&s1, &v1);
    pinned_install(&state, "cur-offer-sb").await;
    publish(&fake, &s2, &v2);
    let (status, body) = click(&state, "/api/v1/plugins/cur-offer-sb/check").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["update"]["version"], "1.0.1", "{body}");
    let (status, body) = click(&state, "/api/v1/plugins/cur-offer-sb/update").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["plugin"]["standing"], "verified");
}

/// Cause 4: Use previous to a build the lock pinned before doesn't ask,
/// either way round.
#[tokio::test]
async fn use_previous_to_a_build_once_pinned_never_asks() {
    let fake = FakeReleases::start().await;
    let state = state_for(&fake);
    let b1 = privileged("cur-back", "1.0.0", 1);
    let b2 = privileged("cur-back", "1.1.0", 2);
    publish(&fake, &b1.0, &b1.1);
    publish(&fake, &b2.0, &b2.1);
    pin(&b1.0, &b1.1);
    pinned_install(&state, "cur-back").await;
    move_pin(&b1, &b2);
    reload(&state).await;
    assert_eq!(
        click(&state, "/api/v1/plugins/cur-back/update").await.0,
        StatusCode::OK
    );

    let (status, body) = click(&state, "/api/v1/plugins/cur-back/rollback").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["version"], "1.0.0");
    assert_eq!(body["plugin"]["standing"], "verified", "{body}");
    let (status, body) = click(&state, "/api/v1/plugins/cur-back/rollback").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["version"], "1.1.0");
}

/// Cause 5 and D: a release ahead of the pin from the curated repository
/// still asks (it is not verified), but as a click; a third-party
/// privileged plugin still types its name.
#[tokio::test]
async fn a_curated_release_past_the_pin_is_a_click_and_a_third_party_one_is_typed() {
    let fake = FakeReleases::start().await;
    let state = state_for(&fake);
    let b1 = privileged("cur-ahead", "1.0.0", 1);
    let b3 = privileged("cur-ahead", "1.2.0", 3);
    publish(&fake, &b1.0, &b1.1);
    publish(&fake, &b3.0, &b3.1);
    pin(&b1.0, &b1.1);

    let (status, out) = install_release(&state, "cur-ahead", "1.2.0").await;
    assert_eq!(status, StatusCode::CONFLICT, "{out}");
    let t = &out["trust"];
    assert_eq!(t["tier"], "privileged");
    assert_eq!(t["confirm"], Value::Null, "{out}");
    assert_eq!(t["curated"], true, "{out}");
    assert_eq!(t["checked_version"], "1.0.0", "{out}");
    assert!(
        out["error"]
            .as_str()
            .unwrap()
            .contains("is newer than the version Chimaera has checked (1.0.0)"),
        "{out}"
    );
    let (status, out) = request(
        &state,
        Method::POST,
        "/api/v1/plugins/install",
        Some(json!({"github": "acme/cur-ahead", "version": "1.2.0", "trust": t["caps"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(
        out["plugin"]["standing"], "trusted",
        "a release past the pin is never verified"
    );

    let other = privileged("cur-third", "1.0.0", 1);
    publish(&fake, &other.0, &other.1);
    let (status, out) = request(
        &state,
        Method::POST,
        "/api/v1/plugins/install",
        Some(json!({"github": "acme/cur-third"})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{out}");
    assert_eq!(out["trust"]["confirm"], "LaTeX", "{out}");
    assert_eq!(out["trust"]["curated"], false, "{out}");
}

/// A past pin covers exactly its bytes: an explicit install of it asks
/// nothing, but the same version with another component or another
/// manifest asks, and so does the next release with the same component and
/// the same capabilities.
#[tokio::test]
async fn a_past_pin_covers_its_own_bytes_and_nothing_else() {
    let fake = FakeReleases::start().await;
    let b1 = privileged("cur-same", "1.0.0", 1);
    let b2 = privileged("cur-same", "1.1.0", 2);
    pin(&b1.0, &b1.1);
    move_pin(&b1, &b2);

    // Another component at the past pin's version.
    let state = state_for(&fake);
    publish(&fake, &b1.0, &build(&b1.1[..b1.1.len() - 5], 9));
    let (status, out) = install_release(&state, "cur-same", "1.0.0").await;
    assert_eq!(status, StatusCode::CONFLICT, "another component: {out}");
    // Another manifest at that version, the same component.
    let toml = format!("{}\n# rebuilt\n", b1.0);
    publish(&fake, &toml, &b1.1);
    let (status, out) = install_release(&state, "cur-same", "1.0.0").await;
    assert_eq!(status, StatusCode::CONFLICT, "another manifest: {out}");
    // The past pin itself: verified, no prompt.
    publish(&fake, &b1.0, &b1.1);
    let (status, out) = install_release(&state, "cur-same", "1.0.0").await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["plugin"]["standing"], "verified");
    // The next release: the same component bytes, the same capabilities.
    let next = privileged("cur-same", "1.0.1", 1);
    assert_eq!(next.1, b1.1, "identical component");
    assert_eq!(
        parse_manifest(&next.0).unwrap().caps.digest(),
        parse_manifest(&b1.0).unwrap().caps.digest()
    );
    publish(&fake, &next.0, &next.1);
    let (status, out) = install_release(&state, "cur-same", "1.0.1").await;
    assert_eq!(status, StatusCode::CONFLICT, "{out}");
    assert_eq!(out["trust"]["version"], "1.0.1");
    assert_eq!(out["trust"]["curated"], true);
}

/// The reviewer's case: a curated release the lock never pinned, trusted
/// through the prompt and then withdrawn, stays untrusted — across a
/// restart and a pin moving past it. Nothing on this host can make it
/// verified.
#[tokio::test]
async fn a_withdrawn_curated_release_never_becomes_verified() {
    let fake = FakeReleases::start().await;
    let data = test_dir("cur-withdrawn");
    let b4 = privileged("cur-wd", "0.4.0", 4);
    let b5 = privileged("cur-wd", "0.5.0", 5);
    let b6 = privileged("cur-wd", "0.6.0", 6);
    publish(&fake, &b4.0, &b4.1);
    publish(&fake, &b5.0, &b5.1);
    pin(&b4.0, &b4.1);
    let boot = || {
        let state = test_state_with_data_dir(0, data.clone());
        state.plugin_releases.set_api_for_tests(&fake.api());
        state
            .plugin_releases
            .set_downloads_for_tests(&fake.downloads());
        state
    };
    let state = boot();
    let (status, out) = install_release(&state, "cur-wd", "0.5.0").await;
    assert_eq!(status, StatusCode::CONFLICT, "{out}");
    let (status, out) = request(
        &state,
        Method::POST,
        "/api/v1/plugins/install",
        Some(json!({"github": "acme/cur-wd", "version": "0.5.0", "trust": out["trust"]["caps"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["plugin"]["standing"], "trusted");
    let (status, out) = request(&state, Method::DELETE, "/api/v1/plugins/cur-wd/trust", None).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["plugin"]["standing"], "untrusted");
    drop(state);

    let state = boot();
    assert_eq!(standing(&state, "cur-wd").await, "untrusted");
    drop(state);
    move_pin(&b4, &b6);
    // As an older daemon or a fresh file would leave it: no records at all.
    std::fs::write(
        data.join("plugins/trust.json"),
        r#"{"schema": 1, "records": []}"#,
    )
    .unwrap();
    let state = boot();
    let entry = listed(&state, "cur-wd").await;
    assert_eq!(entry["standing"], "untrusted", "{entry}");
    assert_eq!(entry["hold"]["kind"], "untrusted");
    policy(&state, r#"{"plugins": {"allowPrivileged": "verified"}}"#);
    assert_eq!(listed(&state, "cur-wd").await["hold"]["kind"], "policy");
}

/// A trust file that doesn't parse still trusts nothing the user trusted;
/// a build the lock pins or pinned stays verified (its evidence is the
/// embedded list, not the file).
#[tokio::test]
async fn a_corrupt_trust_file_fails_closed_but_past_pins_stay_verified() {
    let fake = FakeReleases::start().await;
    let data = test_dir("cur-corrupt");
    let b1 = privileged("cur-cor", "1.0.0", 1);
    let b2 = privileged("cur-cor", "1.1.0", 2);
    publish(&fake, &b1.0, &b1.1);
    pin(&b1.0, &b1.1);
    let third = manifest(false, "cur-cor-third", "0.1.0", "");
    fake.publish("acme/cur-cor-third", "0.1.0", &third, &v1_wasm());
    let boot = || {
        let state = test_state_with_data_dir(0, data.clone());
        state.plugin_releases.set_api_for_tests(&fake.api());
        state
            .plugin_releases
            .set_downloads_for_tests(&fake.downloads());
        state
    };
    let state = boot();
    pinned_install(&state, "cur-cor").await;
    assert_eq!(
        install(&state, "acme/cur-cor-third", None).await.0,
        StatusCode::OK
    );
    assert_eq!(standing(&state, "cur-cor-third").await, "trusted");
    drop(state);
    move_pin(&b1, &b2);
    std::fs::write(data.join("plugins/trust.json"), "{ torn").unwrap();
    let state = boot();
    assert!(crate::plugins::trust::broken_for_tests(&state).is_some());
    assert_eq!(standing(&state, "cur-cor-third").await, "untrusted");
    assert_eq!(standing(&state, "cur-cor").await, "verified");
}

/// The policy and the kill switch still win over the history.
#[tokio::test]
async fn policy_blocks_and_revocations_hold_a_past_pin() {
    let fake = FakeReleases::start().await;
    let state = state_for(&fake);
    let b1 = privileged("cur-pol", "1.0.0", 1);
    let b2 = privileged("cur-pol", "1.1.0", 2);
    let b3 = privileged("cur-pol", "1.2.0", 3);
    publish(&fake, &b1.0, &b1.1);
    publish(&fake, &b2.0, &b2.1);
    pin(&b1.0, &b1.1);
    pinned_install(&state, "cur-pol").await;
    move_pin(&b1, &b2);
    reload(&state).await;

    // Programs only when verified: the past pin runs, a release past the
    // pin is refused even with the user's answer.
    policy(&state, r#"{"plugins": {"allowPrivileged": "verified"}}"#);
    assert_eq!(listed(&state, "cur-pol").await["hold"], Value::Null);
    publish(&fake, &b3.0, &b3.1);
    let digest = parse_manifest(&b3.0).unwrap().caps.digest();
    let (status, out) = request(
        &state,
        Method::POST,
        "/api/v1/plugins/install",
        Some(json!({"github": "acme/cur-pol", "version": "1.2.0", "trust": digest})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{out}");

    // No programs at all: held, and its update refused.
    policy(&state, r#"{"plugins": {"allowPrivileged": "none"}}"#);
    assert_eq!(listed(&state, "cur-pol").await["hold"]["kind"], "policy");
    let (status, out) = click(&state, "/api/v1/plugins/cur-pol/update").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{out}");

    // The host's block list.
    policy(&state, r#"{"plugins": {"blocked": ["cur-pol"]}}"#);
    assert_eq!(listed(&state, "cur-pol").await["hold"]["kind"], "blocked");
    policy(&state, "{}");

    // The kill switch, soft and hard.
    for level in [Level::Soft, Level::Hard] {
        crate::plugins::write(&state.plugin_guard.revoked).set_fetched_for_tests(vec![Entry {
            id: "cur-pol".into(),
            versions: vec!["1.0.0".into()],
            sha256: vec![],
            level,
            reason: "it misbehaves".into(),
        }]);
        crate::plugins::revoke::apply(&state).await;
        let entry = listed(&state, "cur-pol").await;
        assert_eq!(entry["hold"]["kind"], "blocked", "{entry}");
    }
}
