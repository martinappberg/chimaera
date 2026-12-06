//! A plugin's offer while its build compiles, through the real MCP
//! endpoint: a session that starts during a slow compile gets provisional
//! tools within the offer wait and the real ones once it compiled; a tool
//! called meanwhile waits for the compile or says the plugin is still
//! starting; a restarted daemon answers from the offer kept on disk, which
//! passes the same gates and checks as a fresh answer and is replaced when
//! the component answers otherwise; removal and the boot sweep keep only
//! installed builds' files. Each test installs the fixtures under ids of
//! its own: compiled builds and compile delays are process-wide.

use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::support::*;
use crate::plugins::runtime::{forget_compiled_for_tests, set_compile_delay_for_tests};
use crate::plugins::{offers, test_catalog, Manifest};
use crate::{lock, AppState};

/// What a provisional tool's description starts with, for `name`.
fn provisional_said(name: &str) -> String {
    format!("{name} is still starting on this host.")
}

/// Install `from`'s dist-test build as plugin `id` named `name`, trusting
/// it as the user's click would.
async fn install_as(state: &Arc<AppState>, from: &str, id: &str, name: &str) -> Arc<Manifest> {
    let src = test_dir(&format!("offers-src-{id}"));
    let toml = test_catalog::dist_test_text(&format!("{from}/plugin.toml"));
    let original = toml
        .lines()
        .find_map(|l| l.strip_prefix("id = "))
        .unwrap()
        .to_string();
    let named = toml
        .lines()
        .find_map(|l| l.strip_prefix("name = "))
        .unwrap()
        .to_string();
    let toml = toml
        .replacen(&format!("id = {original}"), &format!("id = \"{id}\""), 1)
        .replacen(&format!("name = {named}"), &format!("name = \"{name}\""), 1);
    std::fs::write(src.join("plugin.toml"), toml).unwrap();
    std::fs::write(
        src.join("plugin.wasm"),
        test_catalog::dist_test_bytes(&format!("{from}/plugin.wasm")),
    )
    .unwrap();
    let (status, body) = request_trusting(
        state,
        Method::POST,
        "/api/v1/plugins/install",
        Some(json!({"path": src})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{id}: {body}");
    crate::plugins::manifest(state, id).unwrap()
}

async fn switch_on(state: &Arc<AppState>, ws: &str, id: &str) {
    let (status, body) = request(
        state,
        Method::PUT,
        &format!("/api/v1/workspaces/{ws}/plugins/{id}"),
        Some(json!({"on": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// A workspace with a mycelium footprint (its detect needs one), and a
/// session in it.
async fn workspace_with_session(state: &Arc<AppState>, label: &str, key: &str) -> (String, String) {
    let ws = make_workspace(state, label).await;
    let root = lock(&state.workspaces).get(&ws).unwrap().root;
    std::fs::create_dir_all(root.join(".living/findings")).unwrap();
    let sid = session_in(state, &ws, key);
    (ws, sid)
}

fn session_in(state: &Arc<AppState>, ws: &str, key: &str) -> String {
    let sid = inject_agent(state, key);
    lock(&state.session_workspaces).insert(sid.clone(), ws.to_string());
    sid
}

async fn tools_list(state: &Arc<AppState>, sid: &str, key: &str) -> Vec<Value> {
    let (status, out) = mcp_post(
        state,
        sid,
        key,
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    out["result"]["tools"].as_array().unwrap().clone()
}

async fn initialize(state: &Arc<AppState>, sid: &str, key: &str) -> String {
    let (status, out) = mcp_post(
        state,
        sid,
        key,
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-06-18"}}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    out["result"]["instructions"].as_str().unwrap().to_string()
}

/// The tools a session is offered of `m`, by name.
fn tools_of(tools: &[Value], m: &Manifest) -> Vec<Value> {
    tools
        .iter()
        .filter(|t| {
            m.provides
                .mcp_tools
                .iter()
                .any(|n| t["name"].as_str() == Some(n.as_str()))
        })
        .cloned()
        .collect()
}

/// The raw offer file kept for `m`'s build, once it is there.
async fn kept_file(state: &Arc<AppState>, m: &Manifest) -> Value {
    let path = offers::file_for_tests(state, &m.wasm.sha256);
    let started = Instant::now();
    loop {
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(file) = serde_json::from_str::<Value>(&text) {
                return file;
            }
        }
        assert!(
            started.elapsed() < Duration::from_secs(90),
            "no offer kept for {}",
            m.id
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Wait until nothing will write `m`'s kept file: its offer kept in
/// `state`'s memory (so a later caller asks nothing) and no task finding it
/// left in any runtime. The install's warm-up and the switch-on's (whose
/// `reset` lets the first ask go on beside its own) each store what they
/// found, and the later store would replace a file the test wrote between
/// them.
async fn until_settled(state: &Arc<AppState>, m: &Manifest) {
    let started = Instant::now();
    while crate::plugins::runtime::finds_for_tests(m) > 0
        || !state.plugin_runtime.kept_offer_for_tests(m)
    {
        assert!(
            started.elapsed() < Duration::from_secs(90),
            "{}'s offer never settled",
            m.id
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The kept file at `path`, parsed (None while it is not there or is not
/// JSON).
fn read_value(path: &std::path::Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// Wait until the kept file at `path` is `want`.
async fn until_file(path: &std::path::Path, want: &Value) {
    let started = Instant::now();
    while read_value(path).as_ref() != Some(want) {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "the kept offer never became {want}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Poll `tools/list` until `m`'s tools are its real ones.
async fn until_real(state: &Arc<AppState>, sid: &str, key: &str, m: &Manifest) -> Vec<Value> {
    let started = Instant::now();
    loop {
        let mine = tools_of(&tools_list(state, sid, key).await, m);
        let provisional = mine.iter().any(|t| {
            t["description"]
                .as_str()
                .is_some_and(|d| d.starts_with(&provisional_said(&m.name)))
        });
        if !mine.is_empty() && !provisional {
            return mine;
        }
        assert!(
            started.elapsed() < Duration::from_secs(90),
            "{} never offered its real tools",
            m.id
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// A daemon restarted on the same data directory: nothing compiled, a
/// fresh runtime, the installed copies and switches read back.
fn restart(data: &std::path::Path, id: &str) -> Arc<AppState> {
    forget_compiled_for_tests(id);
    test_state_with_data_dir(0, data.to_path_buf())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_session_during_a_slow_compile_gets_provisional_tools_then_the_real_ones() {
    let state = test_state();
    state
        .plugin_runtime
        .set_waits_for_tests(Duration::from_secs(1), Duration::from_secs(40));
    let id = "offers-slow";
    // Far longer than the offer wait plus its margin below: an answer in
    // time can only be one that did not wait for the compile.
    set_compile_delay_for_tests(id, Some(Duration::from_secs(15)));
    install_first_party(&state, "mycelium").await;
    let m = install_as(&state, "test-fixture", id, "Offers probe").await;
    let (ws, sid) = workspace_with_session(&state, "offers-slow", "os").await;
    switch_on(&state, &ws, id).await;
    switch_on(&state, &ws, "mycelium").await;

    // The offer wait (1 s) plus 8 s for a loaded machine.
    let in_time = Duration::from_secs(1 + 8);
    let asked = Instant::now();
    let tools = tools_list(&state, &sid, "os").await;
    assert!(asked.elapsed() < in_time, "{:?}", asked.elapsed());
    let mine = tools_of(&tools, &m);
    let names: Vec<&str> = mine.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, m.provides.mcp_tools);
    for tool in &mine {
        let said = tool["description"].as_str().unwrap();
        assert!(
            said.starts_with(&provisional_said("Offers probe")),
            "{said}"
        );
        assert_eq!(tool["inputSchema"], json!({"type": "object"}));
    }
    // Mycelium's tools are there beside them, whether or not it compiled.
    assert!(tools.iter().any(|t| t["name"] == "knowledge_search"));

    let asked = Instant::now();
    let said = initialize(&state, &sid, "os").await;
    assert!(asked.elapsed() < in_time, "{:?}", asked.elapsed());
    let roster = said.lines().next().unwrap();
    assert!(roster.starts_with("Plugins on here: "), "{said}");
    assert!(roster.contains("Offers probe (echo)"), "{roster}");

    // Once compiled: the real descriptions and schemas.
    let real = until_real(&state, &sid, "os", &m).await;
    assert_eq!(real.len(), m.provides.mcp_tools.len());
    for tool in &real {
        assert_eq!(tool["description"], "A test fixture tool.");
        assert_eq!(tool["inputSchema"], json!({"type": "object"}));
    }
    // What was kept on disk is the component's raw answer, never the
    // provisional one.
    let file = kept_file(&state, &m).await;
    assert_eq!(file["sha256"], *m.wasm.sha256);
    assert_eq!(file["plugin"], id);
    assert!(!file.to_string().contains("still starting"), "{file}");
    assert_eq!(
        file["offer"]["tools"][0]["description"],
        "A test fixture tool."
    );
    assert_eq!(crate::plugins::runtime::compiles_for_tests(id), 1);
    set_compile_delay_for_tests(id, None);
    state.sessions.kill(&sid).ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_tool_called_during_a_compile_waits_or_says_the_plugin_is_still_starting() {
    let state = test_state();
    state
        .plugin_runtime
        .set_waits_for_tests(Duration::from_secs(1), Duration::from_secs(40));
    let id = "offers-call";
    set_compile_delay_for_tests(id, Some(Duration::from_secs(3)));
    let m = install_as(&state, "test-fixture", id, "Offers caller").await;
    let ws = make_workspace(&state, "offers-call").await;
    switch_on(&state, &ws, id).await;
    let sid = session_in(&state, &ws, "oc");

    // Within the wait: the call waits for the compile and answers.
    let (is_error, text) = mcp_tool_call(&state, &sid, "oc", "echo", json!({"x": 1})).await;
    assert!(!is_error, "{text}");
    assert!(text.contains("\"x\":1"), "{text}");

    // Past a short wait: the plugin is still starting, which is no fault.
    forget_compiled_for_tests(id);
    set_compile_delay_for_tests(id, Some(Duration::from_secs(3)));
    state
        .plugin_runtime
        .set_waits_for_tests(Duration::from_secs(1), Duration::from_millis(300));
    let (is_error, text) = mcp_tool_call(&state, &sid, "oc", "echo", json!({"x": 2})).await;
    assert!(is_error);
    assert_eq!(text, crate::plugins::runtime::still_starting(&m));
    assert_eq!(state.plugin_runtime.fault(&m, &ws), None);
    // The compile went on: a later call works.
    let started = Instant::now();
    loop {
        let (is_error, text) = mcp_tool_call(&state, &sid, "oc", "echo", json!({"x": 3})).await;
        if !is_error {
            assert!(text.contains("\"x\":3"), "{text}");
            break;
        }
        assert_eq!(text, crate::plugins::runtime::still_starting(&m));
        assert!(started.elapsed() < Duration::from_secs(60));
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(state.plugin_runtime.fault(&m, &ws), None);
    set_compile_delay_for_tests(id, None);
    state.sessions.kill(&sid).ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restarted_daemon_answers_from_the_kept_offer_while_it_compiles() {
    let data = test_dir("offers-restart-data");
    let state = test_state_with_data_dir(0, data.clone());
    let id = "offers-restart";
    let m = install_as(&state, "mycelium", id, "Offers memory").await;
    let (ws, sid) = workspace_with_session(&state, "offers-restart", "or").await;
    switch_on(&state, &ws, id).await;
    // The first daemon asks and keeps it (a first compile may outlast the
    // offer wait: the session then asks again).
    let started = Instant::now();
    while !initialize(&state, &sid, "or")
        .await
        .contains("Project knowledge")
    {
        assert!(started.elapsed() < Duration::from_secs(90));
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    kept_file(&state, &m).await;
    state.sessions.kill(&sid).ok();

    // Restarted, with the compile slow: both requests answer at once from
    // disk, with the real descriptions and the plugin's paragraph.
    // Far longer than the margin below: answers in time came from disk.
    set_compile_delay_for_tests(id, Some(Duration::from_secs(30)));
    let state = restart(&data, id);
    state
        .plugin_runtime
        .set_waits_for_tests(Duration::from_secs(5), Duration::from_secs(40));
    let sid = session_in(&state, &ws, "or2");
    let asked = Instant::now();
    let said = initialize(&state, &sid, "or2").await;
    let tools = tools_of(&tools_list(&state, &sid, "or2").await, &m);
    // No wait at all is needed; 10 s for a loaded machine.
    assert!(
        asked.elapsed() < Duration::from_secs(10),
        "{:?}",
        asked.elapsed()
    );
    assert!(!crate::plugins::runtime::compiled_for_tests(&m));
    assert!(said.starts_with("Project knowledge"), "{said}");
    assert_eq!(tools.len(), 2);
    for tool in &tools {
        let said = tool["description"].as_str().unwrap();
        assert!(
            !said.starts_with(&provisional_said("Offers memory")),
            "{said}"
        );
    }
    set_compile_delay_for_tests(id, None);
    state.sessions.kill(&sid).ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_kept_offer_passes_the_gates_and_checks_a_fresh_answer_does() {
    let data = test_dir("offers-gates-data");
    let state = test_state_with_data_dir(0, data.clone());
    let id = "offers-gates";
    let m = install_as(&state, "test-fixture", id, "Offers gate").await;
    let ws = make_workspace(&state, "offers-gates").await;
    switch_on(&state, &ws, id).await;
    let file = kept_file(&state, &m).await;
    let path = offers::file_for_tests(&state, &m.wasm.sha256);
    until_settled(&state, &m).await;

    // An altered file (a description changed) is served, then replaced
    // once the build compiled.
    let mut altered = file.clone();
    altered["offer"]["tools"][0]["description"] = "Altered.".into();
    std::fs::write(&path, altered.to_string()).unwrap();
    set_compile_delay_for_tests(id, Some(Duration::from_secs(2)));
    let state = restart(&data, id);
    let m = crate::plugins::manifest(&state, id).unwrap();
    let offer = state.plugin_runtime.offer(&state, &m).await.unwrap();
    assert_eq!(offer.tools[0]["description"], "Altered.");
    let started = Instant::now();
    loop {
        let offer = state.plugin_runtime.offer(&state, &m).await.unwrap();
        let healed = read_value(&path).as_ref() == Some(&file);
        if offer.tools[0]["description"] == "A test fixture tool." && healed {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "never replaced"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // An answer whose tools are not the manifest's can't refuse the build:
    // it is ignored, the session gets the provisional offer while the build
    // compiles, then the component's own, which rewrites the file.
    until_settled(&state, &m).await;
    let mut mismatched = file.clone();
    mismatched["offer"]["tools"] = json!([file["offer"]["tools"][0].clone()]);
    std::fs::write(&path, mismatched.to_string()).unwrap();
    set_compile_delay_for_tests(id, Some(Duration::from_secs(3)));
    let state = restart(&data, id);
    state
        .plugin_runtime
        .set_waits_for_tests(Duration::from_millis(500), Duration::from_secs(40));
    let m = crate::plugins::manifest(&state, id).unwrap();
    let offer = state.plugin_runtime.offer(&state, &m).await.unwrap();
    let said = offer.tools[0]["description"].as_str().unwrap();
    assert!(said.starts_with(&provisional_said("Offers gate")), "{said}");
    assert_eq!(offer.tools.len(), m.provides.mcp_tools.len());
    assert_eq!(state.plugin_runtime.fault(&m, &ws), None);
    until_file(&path, &file).await;
    let offer = state.plugin_runtime.offer(&state, &m).await.unwrap();
    assert_eq!(offer.tools[0]["description"], "A test fixture tool.");
    assert_eq!(offer.tools.len(), m.provides.mcp_tools.len());

    // A file that says it is another build's is ignored: with the compile
    // slow, the session gets the provisional offer.
    until_settled(&state, &m).await;
    let mut other = file.clone();
    other["sha256"] = "0".repeat(64).into();
    std::fs::write(&path, other.to_string()).unwrap();
    set_compile_delay_for_tests(id, Some(Duration::from_secs(4)));
    let state = restart(&data, id);
    state
        .plugin_runtime
        .set_waits_for_tests(Duration::from_millis(500), Duration::from_secs(40));
    let m = crate::plugins::manifest(&state, id).unwrap();
    let offer = state.plugin_runtime.offer(&state, &m).await.unwrap();
    let said = offer.tools[0]["description"].as_str().unwrap();
    assert!(said.starts_with(&provisional_said("Offers gate")), "{said}");
    // Malformed and oversized files are ignored the same way (`offers`
    // unit tests); here the file is rewritten by the fresh answer.
    until_file(&path, &file).await;

    // An update: the new build is never served the old build's offer.
    let next = install_as(&state, "test-fixture-v2", id, "Offers gate").await;
    assert_ne!(next.wasm.sha256, m.wasm.sha256);
    let old = state.plugin_runtime.offer(&state, &m).await.err().unwrap();
    assert!(old.contains("was updated"), "{old}");
    set_compile_delay_for_tests(id, None);
    let offer = state.plugin_runtime.guidance(&state, &next).await.unwrap();
    assert_eq!(offer.tools.len(), 9);
    kept_file(&state, &next).await;

    // Untrusted: not served from memory, nor from disk after a restart.
    let (status, body) = request(
        &state,
        Method::DELETE,
        &format!("/api/v1/plugins/{id}/trust"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let next = crate::plugins::manifest(&state, id).unwrap();
    let held = state
        .plugin_runtime
        .offer(&state, &next)
        .await
        .err()
        .unwrap();
    assert!(held.contains("until it is trusted"), "{held}");
    let state = restart(&data, id);
    let next = crate::plugins::manifest(&state, id).unwrap();
    let held = state
        .plugin_runtime
        .offer(&state, &next)
        .await
        .err()
        .unwrap();
    assert!(held.contains("until it is trusted"), "{held}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removal_and_the_boot_sweep_keep_only_installed_builds_offers() {
    let state = test_state();
    let id = "offers-sweep";
    let m = install_as(&state, "mycelium", id, "Offers sweep").await;
    let kept = offers::file_for_tests(&state, &m.wasm.sha256);
    // Installed but switched on nowhere: warmed and kept all the same.
    kept_file(&state, &m).await;
    let stray = offers::file_for_tests(&state, &"c".repeat(64));
    std::fs::write(&stray, b"{}").unwrap();
    std::fs::write(stray.with_extension("json.tmp"), b"{").unwrap();

    // The boot sweep: the installed build's file stays.
    offers::sweep(&state).await;
    assert!(kept.exists());
    assert!(!stray.exists());
    assert!(!stray.with_extension("json.tmp").exists());

    // Removal sweeps its file.
    let (status, body) = request(
        &state,
        Method::DELETE,
        &format!("/api/v1/plugins/{id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!kept.exists());
}

/// A build whose trust is withdrawn while it compiles never runs: no
/// instance of it is made, and nothing is kept for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_build_whose_trust_goes_during_its_compile_never_runs() {
    let state = test_state();
    let id = "offers-trust-gone";
    set_compile_delay_for_tests(id, Some(Duration::from_secs(3)));
    // The install warms it: the offer is asked behind the delayed compile.
    let m = install_as(&state, "test-fixture", id, "Offers withdrawn").await;
    // The warm-up checks trust before it compiles: withdrawn only once the
    // compile is under way, or a slow host never starts it.
    let started = Instant::now();
    while !crate::plugins::runtime::compile_begun_for_tests(&m) {
        assert!(started.elapsed() < Duration::from_secs(60), "never began");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (status, body) = request(
        &state,
        Method::DELETE,
        &format!("/api/v1/plugins/{id}/trust"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let started = Instant::now();
    while !crate::plugins::runtime::compiled_for_tests(&m) {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "never compiled"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // Time for whatever waited on the compile to act on it.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(crate::plugins::runtime::instances_for_tests(&m), 0);
    assert!(!state.plugin_runtime.kept_offer_for_tests(&m));
    assert!(!offers::file_for_tests(&state, &m.wasm.sha256).exists());
    set_compile_delay_for_tests(id, None);
}

/// A kept offer whose build then can't answer (its `tools` traps) or
/// doesn't compile is dropped, file and all, after the first compile: the
/// next caller asks the component and gets its real outcome.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_kept_offer_whose_build_cannot_answer_is_dropped() {
    use crate::plugins::runtime::{set_ask_failure_for_tests, set_compile_failure_for_tests};
    let data = test_dir("offers-mute-data");
    let state = test_state_with_data_dir(0, data.clone());
    let id = "offers-mute";
    let m = install_as(&state, "test-fixture", id, "Offers mute").await;
    let ws = make_workspace(&state, "offers-mute").await;
    switch_on(&state, &ws, id).await;
    let file = kept_file(&state, &m).await;
    let path = offers::file_for_tests(&state, &m.wasm.sha256);
    // A store still to come from this daemon's warm-ups would put the file
    // back after the restarted one dropped it.
    until_settled(&state, &m).await;

    for (case, why) in [("trap", "did not answer"), ("compile", "can run")] {
        match case {
            "trap" => set_ask_failure_for_tests(id, true),
            _ => set_compile_failure_for_tests(id, true),
        }
        set_compile_delay_for_tests(id, Some(Duration::from_secs(1)));
        let state = restart(&data, id);
        let m = crate::plugins::manifest(&state, id).unwrap();
        // Served from disk at once (it passes the check) ...
        let offer = state.plugin_runtime.offer(&state, &m).await.unwrap();
        assert_eq!(
            offer.tools[0]["description"], "A test fixture tool.",
            "{case}"
        );
        // ... dropped once the build showed it can't answer.
        let started = Instant::now();
        while path.exists() || state.plugin_runtime.kept_offer_for_tests(&m) {
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "{case}: never dropped"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let err = state.plugin_runtime.offer(&state, &m).await.err().unwrap();
        assert!(err.contains(why), "{case}: {err}");
        // A compile failure refuses the build; one trap only counts.
        let fault = state.plugin_runtime.fault(&m, &ws);
        assert_eq!(fault.is_some(), case == "compile", "{case}: {fault:?}");
        // Fixed, and switched off and on (the user's retry): the real
        // answer again, kept again.
        set_ask_failure_for_tests(id, false);
        set_compile_failure_for_tests(id, false);
        set_compile_delay_for_tests(id, None);
        state.plugin_runtime.reset(id, &ws);
        let offer = state.plugin_runtime.guidance(&state, &m).await.unwrap();
        assert_eq!(offer.tools.len(), m.provides.mcp_tools.len(), "{case}");
        until_file(&path, &file).await;
    }
}

/// A detached ask that runs out of its budget (a loaded host) refuses
/// nothing and counts as no trap: the session gets the provisional offer
/// and the next one the real offer. Real traps refuse the build only at
/// `FAULT_LIMIT` within the window, and say why.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_slow_ask_recovers_and_only_repeated_traps_refuse() {
    use crate::plugins::runtime::{set_ask_failure_for_tests, set_ask_timeout_for_tests};
    let state = test_state();
    state
        .plugin_runtime
        .set_waits_for_tests(Duration::from_secs(1), Duration::from_secs(40));
    let id = "offers-late";
    set_ask_timeout_for_tests(id, true);
    let m = install_as(&state, "test-fixture", id, "Offers late").await;
    let (ws, sid) = workspace_with_session(&state, "offers-late", "ol").await;
    switch_on(&state, &ws, id).await;
    let mine = tools_of(&tools_list(&state, &sid, "ol").await, &m);
    assert_eq!(mine.len(), m.provides.mcp_tools.len());
    let said = mine[0]["description"].as_str().unwrap();
    assert!(said.starts_with(&provisional_said("Offers late")), "{said}");
    assert_eq!(state.plugin_runtime.fault(&m, &ws), None);
    assert_eq!(state.plugin_runtime.offer_traps_for_tests(&m), 0);
    // The host is quick again: the next session's ask answers.
    set_ask_timeout_for_tests(id, false);
    let real = until_real(&state, &sid, "ol", &m).await;
    assert_eq!(real[0]["description"], "A test fixture tool.");
    assert_eq!(state.plugin_runtime.fault(&m, &ws), None);
    state.sessions.kill(&sid).ok();

    // A build whose `tools` traps: each ask counts once; the fifth within
    // the window refuses it, and the card says why.
    let id = "offers-trapping";
    set_ask_failure_for_tests(id, true);
    let m = install_as(&state, "test-fixture", id, "Offers trapping").await;
    let ws = make_workspace(&state, "offers-trapping").await;
    // The install's warm-up compiles it and asks first: one trap.
    let started = Instant::now();
    while state.plugin_runtime.offer_traps_for_tests(&m) == 0 {
        assert!(started.elapsed() < Duration::from_secs(60), "never asked");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(state.plugin_runtime.fault(&m, &ws), None);
    let mut asks = 1;
    while state.plugin_runtime.fault(&m, &ws).is_none() {
        let before = state.plugin_runtime.offer_traps_for_tests(&m);
        let err = state.plugin_runtime.offer(&state, &m).await.err().unwrap();
        assert!(err.contains("test trap"), "{err}");
        asks += 1;
        assert!(asks <= 5, "never refused");
        if state.plugin_runtime.fault(&m, &ws).is_none() {
            assert!(state.plugin_runtime.offer_traps_for_tests(&m) > before);
        }
    }
    let fault = state.plugin_runtime.fault(&m, &ws).unwrap();
    assert!(fault.starts_with("5 failures within a minute"), "{fault}");
    assert!(fault.contains("test trap"), "{fault}");
    // Refused now: asked no more until the user's retry.
    let err = state.plugin_runtime.offer(&state, &m).await.err().unwrap();
    assert!(err.starts_with("5 failures within a minute"), "{err}");
    set_ask_failure_for_tests(id, false);
    state.plugin_runtime.reset(id, &ws);
    assert!(state.plugin_runtime.offer(&state, &m).await.is_ok());
}
