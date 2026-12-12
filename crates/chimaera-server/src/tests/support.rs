use crate::*;

pub(super) use std::path::PathBuf;
pub(super) use std::sync::Arc;
pub(super) use tokio::net::TcpListener;

pub(super) use axum::body::Body;
pub(super) use axum::http::{header, Method, Request, StatusCode};
pub(super) use http_body_util::BodyExt;
pub(super) use tower::ServiceExt;

/// Fresh temp directory, unique per call within this test process, removed
/// when the calling test ends (`chimaera_core::test_support`).
pub(super) fn test_dir(label: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    // The pid alone repeats: Windows reuses pids at once, and a test run
    // one per process would find an earlier process's leftovers.
    static RUN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let run = RUN.get_or_init(|| chimaera_core::generate_token()[..6].to_string());
    let dir = chimaera_core::test_support::temp_path(format!(
        "chimaera-server-test-{}-{run}-{label}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// `path` canonicalized the way the daemon does it: no `\\?\` prefix on
/// Windows; exactly `std::fs::canonicalize` on Unix.
pub(super) fn canonical(path: &std::path::Path) -> PathBuf {
    chimaera_core::paths::canonicalize(path).unwrap()
}

/// `path` in the form the daemon sends it to the UI: forward slashes and an
/// upper-case drive on Windows (`C:/…`); the lossy string itself on Unix.
pub(super) fn wire(path: &std::path::Path) -> String {
    chimaera_core::paths::wire_path(path)
}

/// The user's home folder as the daemon finds it (`$HOME` on Unix).
pub(super) fn home() -> PathBuf {
    chimaera_core::paths::home_dir().expect("home directory")
}

/// A stand-in agent binary that stays up whatever its arguments, so its
/// session is not retired under a test that reads what the spawn wrote (a
/// session that ends has its runtime files removed). Unix: `exec sleep 600`.
/// Windows: `cmd.exe`, which runs a command only after `/c` or `/k`, ignores
/// the rest of its command line, and waits on its console (the session's
/// PTY) until the session is killed.
pub(super) fn sleeping_agent(label: &str) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = test_dir(label).join("agent");
        std::fs::write(&path, "#!/bin/sh\nexec sleep 600\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }
    #[cfg(windows)]
    {
        let _ = label;
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        PathBuf::from(root).join(r"System32\cmd.exe")
    }
}

/// Test state with its workspace registry persisted under a temp dir
/// (equivalent to pointing data_dir at a temp HOME, without the global
/// env-var mutation that races across parallel tests).
pub(super) fn test_state() -> Arc<AppState> {
    test_state_with_port(0)
}

pub(super) fn test_state_with_port(port: u16) -> Arc<AppState> {
    test_state_with_data_dir(port, test_dir("data"))
}

pub(super) fn test_state_with_data_dir(port: u16, data_dir: PathBuf) -> Arc<AppState> {
    let config_dir = data_dir.join("config");
    // Never the developer's own agy settings: a statusLine there would
    // change what an agy terminal's session settings hold.
    let agy_settings = data_dir.join("agy-user-settings.json");
    let mut state = AppState::new(
        "test-token".to_string(),
        "testhost".to_string(),
        4242,
        port,
        data_dir,
        config_dir,
    );
    state.agy_settings_path = agy_settings;
    // As a daemon that holds its port on both loopbacks.
    crate::lock(&state.proxies).set_app_origins(true);
    Arc::new(state)
}

/// Test state with the Claude transcript store pointed at a fixture dir
/// (equivalent to pointing HOME at a temp dir, without the global
/// env-var mutation that races across parallel tests).
pub(super) fn test_state_with_claude_store(store: PathBuf) -> Arc<AppState> {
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
    state.claude_projects_dir = store;
    Arc::new(state)
}

/// `request`, answering a trust prompt as the user's Trust click would: a
/// 409 carrying `trust` is sent again with the digest it asked about.
pub(super) async fn request_trusting(
    state: &Arc<AppState>,
    method: Method,
    uri: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value) {
    let (status, out) = request(state, method.clone(), uri, body.clone()).await;
    if status != StatusCode::CONFLICT || !out["trust"].is_object() {
        return (status, out);
    }
    let mut body = body.unwrap_or_else(|| serde_json::json!({}));
    body["trust"] = out["trust"]["caps"].clone();
    request(state, method, uri, Some(body)).await
}

pub(super) async fn request(
    state: &Arc<AppState>,
    method: Method,
    uri: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, "Bearer test-token");
    let body = match body {
        Some(json) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(json.to_string())
        }
        None => Body::empty(),
    };
    let res = app(state.clone())
        .oneshot(builder.body(body).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let json = if bytes.is_empty() {
        serde_json::Value::Null
    } else {
        // Non-JSON bodies (e.g. axum's plain-text extractor rejections)
        // come back as a JSON string so callers can still assert on them.
        serde_json::from_slice(&bytes).unwrap_or_else(|_| {
            serde_json::Value::String(String::from_utf8_lossy(&bytes).into_owned())
        })
    };
    (status, json)
}

/// How long a test waits on a fresh shell to answer: Windows PowerShell
/// takes seconds to start, far longer on an emulated or loaded runner.
pub(super) const SHELL_WAIT: std::time::Duration =
    std::time::Duration::from_secs(if cfg!(windows) { 60 } else { 10 });

/// Next frame from a tungstenite client stream, within [`SHELL_WAIT`].
pub(super) async fn next_ws_frame<S>(socket: &mut S) -> tokio_tungstenite::tungstenite::Message
where
    S: futures::Stream<
            Item = Result<
                tokio_tungstenite::tungstenite::Message,
                tokio_tungstenite::tungstenite::Error,
            >,
        > + Unpin,
{
    use futures::StreamExt;
    tokio::time::timeout(SHELL_WAIT, socket.next())
        .await
        .expect("ws frame timeout")
        .expect("ws stream ended")
        .expect("ws frame error")
}

/// Spawn a real shell session tagged as an agent (synthetic record with a
/// known hook key), without needing a claude binary.
pub(super) fn inject_agent(state: &Arc<AppState>, key: &str) -> String {
    inject_agent_running(state, key, None)
}

/// `inject_agent`, but its PTY runs a process that never writes. A live
/// terminal title outranks the first prompt in `display_name`, and a login
/// shell's rc (Ubuntu's sets `user@host: dir` with every prompt) writes one
/// whenever the shell gets there, so a test reading the name must not have
/// a shell underneath.
pub(super) fn inject_silent_agent(state: &Arc<AppState>, key: &str) -> String {
    #[cfg(unix)]
    let command = vec!["sleep".into(), "600".into()];
    // A Windows console is always titled, with its program's path until the
    // program sets one. Titled `claude`, an agent's own name, it reads as
    // untitled, the way `sleep` leaves a Unix terminal.
    #[cfg(windows)]
    let command = vec![
        "powershell.exe".into(),
        "-NoLogo".into(),
        "-NoProfile".into(),
        "-NonInteractive".into(),
        "-Command".into(),
        "$Host.UI.RawUI.WindowTitle = 'claude'; Start-Sleep -Seconds 600".into(),
    ];
    inject_agent_running(state, key, Some(command))
}

/// Wait until a silent agent's terminal reads as untitled: at once on Unix;
/// on Windows once its PowerShell (seconds to start) titled itself.
pub(super) async fn silent_agent_settled(state: &Arc<AppState>, id: &str) {
    #[cfg(windows)]
    {
        let deadline = tokio::time::Instant::now() + SHELL_WAIT;
        while state.sessions.get(id).and_then(|i| i.title).as_deref() != Some("claude") {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the silent agent never titled itself"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }
    #[cfg(unix)]
    let _ = (state, id);
}

fn inject_agent_running(state: &Arc<AppState>, key: &str, command: Option<Vec<String>>) -> String {
    let info = state
        .sessions
        .spawn(chimaera_pty::SpawnOpts {
            cwd: test_dir("agent-cwd"),
            name: None,
            cols: 80,
            rows: 24,
            command,
            id: None,
            env: Vec::new(),
            env_remove: Vec::new(),
            scrollback: None,
        })
        .expect("spawn session");
    lock(&state.agents).insert(
        info.id.clone(),
        agents::AgentRecord::new(key.to_string(), agents::AgentKind::Claude),
    );
    info.id
}

/// A real program that exits at once whatever its arguments: a stand-in
/// agent binary that still runs the whole spawn path.
pub(super) fn quick_exit_bin() -> PathBuf {
    #[cfg(unix)]
    {
        PathBuf::from("/bin/echo")
    }
    #[cfg(windows)]
    {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        PathBuf::from(root).join(r"System32\whoami.exe")
    }
}

/// Preset the launcher's detection cache for one agent, so tests never
/// hit the real login shell (the same isolation idea as
/// `test_state_with_data_dir`: no global env mutation).
pub(super) fn preset_agent(
    state: &Arc<AppState>,
    kind: agents::AgentKind,
    path: Result<PathBuf, String>,
    version: Option<&str>,
) {
    let managed = path
        .as_ref()
        .is_ok_and(|p| runtimes::is_managed(p, &state.managed_root));
    lock(&state.agent_bins).insert(
        kind,
        launcher::AgentDetection {
            path,
            version: version.map(str::to_string),
            managed,
            explicit: false,
            // No staleness stamp: preset paths are often symbolic
            // (nonexistent), and `mtime: None` entries skip cache validation
            // — presets must never fall through to the real login shell.
            mtime: None,
            unchecked: None,
        },
    );
}

/// The session entry for `id` from GET /api/v1/sessions.
pub(super) async fn session_entry(state: &Arc<AppState>, id: &str) -> serde_json::Value {
    let (status, list) = request(state, Method::GET, "/api/v1/sessions", None).await;
    assert_eq!(status, StatusCode::OK);
    list.as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == id)
        .cloned()
        .unwrap_or_else(|| panic!("session {id} not listed in {list}"))
}

/// Install a first-party plugin as `chimaera plugin add --path` would: the
/// release the lock pins, which `scripts/build-plugins.sh` laid out in
/// `plugins/dist-test/<id>` (its SHA256SUMS included, so the copy is
/// verified). The daemon carries no plugin of its own. Already installed:
/// nothing to do.
pub(super) async fn install_first_party(state: &Arc<AppState>, id: &str) {
    if state.plugin_catalog.installed_copy(id).is_some() {
        return;
    }
    let dir = crate::plugins::test_catalog::dist_test_dir(id);
    let (status, body) = request(
        state,
        Method::POST,
        "/api/v1/plugins/install",
        Some(serde_json::json!({"path": dir})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{id}: {body}");
}

/// Register a workspace and return its id.
pub(super) async fn make_workspace(state: &Arc<AppState>, label: &str) -> String {
    let root = test_dir(label);
    let (status, ws) = request(
        state,
        Method::POST,
        "/api/v1/workspaces",
        Some(serde_json::json!({"root": root.to_string_lossy()})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{ws}");
    ws["id"].as_str().unwrap().to_string()
}

/// Plant a dead-session-to-be agent record: the maps hold what the watch
/// loop would see at the death tick (no live PTY needed — retire never
/// touches the session manager).
pub(super) fn plant_agent_record(
    state: &Arc<AppState>,
    session_id: &str,
    workspace_id: &str,
    kind: agents::AgentKind,
    ai_title: Option<&str>,
    transcript: Option<&str>,
) {
    let mut record = agents::AgentRecord::new("k".to_string(), kind);
    record.ai_title = ai_title.map(str::to_string);
    record.transcript_path = transcript.map(PathBuf::from);
    lock(&state.agents).insert(session_id.to_string(), record);
    lock(&state.session_workspaces).insert(session_id.to_string(), workspace_id.to_string());
}

pub(super) async fn recents_of(
    state: &Arc<AppState>,
    workspace_id: &str,
) -> Vec<serde_json::Value> {
    let (status, body) = request(
        state,
        Method::GET,
        &format!("/api/v1/recents?workspace_id={workspace_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body.as_array().unwrap().clone()
}

/// Write one transcript fixture and backdate its mtime.
pub(super) fn write_transcript(dir: &std::path::Path, name: &str, body: &str, secs_ago: u64) {
    let path = dir.join(format!("{name}.jsonl"));
    std::fs::write(&path, body).unwrap();
    let mtime = std::time::SystemTime::now() - std::time::Duration::from_secs(secs_ago);
    let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_times(std::fs::FileTimes::new().set_modified(mtime))
        .unwrap();
}

/// POST a synthetic hook payload to the ingest endpoint.
pub(super) async fn post_hook(
    state: &Arc<AppState>,
    id: &str,
    key: &str,
    payload: serde_json::Value,
) -> StatusCode {
    let (status, _) = request(
        state,
        Method::POST,
        &format!("/api/v1/agent-events/{id}?key={key}"),
        Some(payload),
    )
    .await;
    status
}

/// Spawn a real bash (no rc files, so no OSC titles interfere) at `root`,
/// map it to `workspace_id`, and start the naming watcher — the shell
/// equivalent of `inject_agent`. On Windows: the default PowerShell with
/// its integration, whose OSC 7 is the only way the daemon learns a
/// Windows shell's cwd.
pub(super) fn inject_shell(
    state: &Arc<AppState>,
    root: &std::path::Path,
    workspace_id: &str,
) -> String {
    #[cfg(unix)]
    let (command, env) = (
        vec![
            "/bin/bash".to_string(),
            "--noprofile".to_string(),
            "--norc".to_string(),
        ],
        Vec::new(),
    );
    // The launch's environment too: PowerShell finds its integration
    // script through a variable, never in its argv.
    #[cfg(windows)]
    let (command, env) = {
        let launch = chimaera_core::shellint::shell_launch_for(
            &chimaera_core::login_shell(),
            &test_dir("shell-base"),
        )
        .expect("launch");
        (launch.argv, launch.env)
    };
    let info = state
        .sessions
        .spawn(chimaera_pty::SpawnOpts {
            cwd: root.to_path_buf(),
            name: None,
            cols: 80,
            rows: 24,
            command: Some(command),
            id: None,
            env,
            env_remove: Vec::new(),
            scrollback: None,
        })
        .expect("spawn shell");
    lock(&state.session_workspaces).insert(info.id.clone(), workspace_id.to_string());
    naming::spawn_shell_watch(state.clone(), info.id.clone());
    info.id
}

/// Wait until an `inject_shell` shell drew its first prompt. Windows only:
/// until then ConPTY holds the session's output for a cursor reply that an
/// attached client owes (the headless terminal answers only while none is
/// attached), and only the PowerShell there reports its prompt.
pub(super) async fn shell_ready(state: &Arc<AppState>, id: &str) {
    #[cfg(windows)]
    {
        let marks = state.sessions.marks(id).expect("marks");
        let deadline = tokio::time::Instant::now() + SHELL_WAIT;
        while marks.phase() != chimaera_pty::ShellPhase::Ready {
            assert!(
                tokio::time::Instant::now() < deadline,
                "shell never reached ready"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }
    #[cfg(unix)]
    let _ = (state, id);
}

/// What an idle `inject_shell` shell is named: its program.
pub(super) fn shell_name() -> String {
    #[cfg(unix)]
    {
        "bash".to_string()
    }
    #[cfg(windows)]
    {
        crate::naming::default_shell_name()
    }
}

/// The key that submits a typed line: a ConPTY reads Enter as CR.
pub(super) const ENTER: &str = if cfg!(windows) { "\r" } else { "\n" };

/// Poll GET /api/v1/sessions until the session's display_name matches.
pub(super) async fn wait_display_name(state: &Arc<AppState>, id: &str, expected: &str) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let entry = session_entry(state, id).await;
        if entry["display_name"] == expected {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "display_name stuck at {}, want {expected:?}",
            entry["display_name"]
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// Poll GET /api/v1/sessions until the session's cwd_current matches.
pub(super) async fn wait_cwd_current(state: &Arc<AppState>, id: &str, expected: &std::path::Path) {
    let expected = serde_json::json!(wire(expected));
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let entry = session_entry(state, id).await;
        if entry["cwd_current"] == expected {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "cwd_current stuck at {}, want {expected}",
            entry["cwd_current"]
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

#[cfg(unix)]
/// Spawn an integrated bash with a hermetic HOME and wait for `ready`.
pub(super) async fn spawn_integrated_bash(state: &Arc<AppState>, label: &str) -> String {
    let base = test_dir(&format!("{label}-base"));
    let home = test_dir(&format!("{label}-home"));
    let launch = chimaera_core::shellint::shell_launch_for("/bin/bash", &base).expect("launch");
    let mut env = launch.env;
    env.push(("HOME".to_string(), home.to_string_lossy().into_owned()));
    let info = state
        .sessions
        .spawn(chimaera_pty::SpawnOpts {
            cwd: test_dir(&format!("{label}-cwd")),
            name: None,
            cols: 80,
            rows: 24,
            command: Some(launch.argv),
            id: None,
            env,
            env_remove: Vec::new(),
            scrollback: None,
        })
        .expect("spawn integrated bash");
    let marks = state.sessions.marks(&info.id).expect("marks");
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    while marks.phase() != chimaera_pty::ShellPhase::Ready {
        assert!(
            tokio::time::Instant::now() < deadline,
            "shell never reached ready"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    info.id
}

/// Write a minimal fake `claude` chat binary: answers the stream-json
/// initialize handshake (the driver hardcodes request_id "init") and then
/// stays alive swallowing stdin, so spawn-path route tests run hermetically.
/// Protocol depth lives in chimaera-agent's scripted `fake-claude`; this is
/// just enough for "the driver spawned and registered".
pub(super) fn write_fake_claude(label: &str) -> PathBuf {
    FakeAgent::default().write(label)
}

/// The variable that carries a fake agent's script (a path to its JSON) to
/// [`fake_agent`]; unset, the fixture does nothing.
const FAKE_AGENT_SCRIPT: &str = "CHIMAERA_TEST_FAKE_AGENT";
/// [`fake_agent`]'s full name, run with `--exact` so nothing else runs.
const FAKE_AGENT_FIXTURE: &str = "tests::support::fake_agent";
/// The test binary's arguments ahead of the agent's own (which follow a
/// `--`). `--quiet` because libtest's default format prints `test <name> ...`
/// without a newline before a test runs on one thread, which would prefix
/// the handshake line; its own lines are otherwise whole, and the drivers
/// skip a line that isn't JSON.
const FIXTURE_ARGS: [&str; 5] = [
    "--ignored",
    "--exact",
    FAKE_AGENT_FIXTURE,
    "--nocapture",
    "--quiet",
];

/// A stand-in agent CLI on every OS: this test binary run again as the
/// [`fake_agent`] fixture, behind a launcher named `claude` that adds the
/// fixture's arguments ahead of the agent's own. Unix: an `sh` script that
/// `exec`s the binary. Windows: the daemon's agent shim
/// (`shim/agent_shim.rs`, a real `.exe`, so the agent's arguments never
/// pass through cmd.exe) with a `.shim` that names the binary as the managed
/// install. The script is a file beside it, read at each start, so
/// [`FakeAgent::rewrite`] changes what an existing fake does next time.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct FakeAgent {
    /// Write the folder it started in, canonical, here first.
    #[serde(default)]
    pub(super) cwd_to: Option<PathBuf>,
    /// Signed out: print this on stderr and exit 1 at once.
    #[serde(default)]
    pub(super) fail_with: Option<String>,
    /// Given this argument: print the second on stderr and exit 1.
    #[serde(default)]
    pub(super) refuse_arg: Option<(String, String)>,
    /// Write its environment here, a `NAME=value` line each, whole at once
    /// (through a rename), before anything else it does.
    #[serde(default)]
    pub(super) env_to: Option<PathBuf>,
    /// Answer no handshake: only read stdin until it ends.
    #[serde(default)]
    pub(super) quiet: bool,
}

impl FakeAgent {
    /// A new fake `claude` in a fresh folder; returns the path to spawn.
    pub(super) fn write(&self, label: &str) -> PathBuf {
        let dir = test_dir(label);
        let script = dir.join("fake-agent.json");
        self.write_script(&script);
        let exe = std::env::current_exe().expect("test binary");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let quote =
                |s: &std::path::Path| format!("'{}'", s.to_string_lossy().replace('\'', r"'\''"));
            let path = dir.join("claude");
            std::fs::write(
                &path,
                format!(
                    "#!/bin/sh\n{FAKE_AGENT_SCRIPT}={}\nexport {FAKE_AGENT_SCRIPT}\n\
                     exec {} {} -- \"$@\"\n",
                    quote(&script),
                    quote(&exe),
                    FIXTURE_ARGS.join(" "),
                ),
            )
            .unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path
        }
        #[cfg(windows)]
        {
            const SHIM: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/agent-shim.exe"));
            let path = dir.join("claude.exe");
            std::fs::write(&path, SHIM).unwrap();
            // A name no PATH holds, so the shim runs the managed install.
            let mut config = String::from("name=chimaera-test-fake-agent\n");
            config.push_str(&format!("managed={}\n", exe.display()));
            for arg in FIXTURE_ARGS.into_iter().chain(["--"]) {
                config.push_str(&format!("managed-arg={arg}\n"));
            }
            config.push_str(&format!(
                "managed-env={FAKE_AGENT_SCRIPT}={}\n",
                script.display()
            ));
            std::fs::write(dir.join("claude.shim"), config).unwrap();
            path
        }
    }

    /// Give the fake at `bin` (from [`FakeAgent::write`]) this script from
    /// its next start on.
    pub(super) fn rewrite(&self, bin: &std::path::Path) {
        self.write_script(&bin.parent().unwrap().join("fake-agent.json"));
    }

    fn write_script(&self, path: &std::path::Path) {
        std::fs::write(path, serde_json::to_vec(self).unwrap()).unwrap();
    }

    /// What the agent does; its exit code. The agent's own arguments are
    /// the ones after `--`.
    fn run(&self) -> i32 {
        use std::io::Write as _;
        let args: Vec<String> = std::env::args().skip_while(|a| a != "--").skip(1).collect();
        if let Some(file) = &self.env_to {
            let env: String = std::env::vars_os()
                .map(|(k, v)| format!("{}={}\n", k.to_string_lossy(), v.to_string_lossy()))
                .collect();
            let tmp = file.with_extension("tmp");
            std::fs::write(&tmp, env).unwrap();
            std::fs::rename(&tmp, file).unwrap();
        }
        if let Some(marker) = &self.cwd_to {
            let here = std::env::current_dir().unwrap();
            let here = chimaera_core::paths::canonicalize(&here).unwrap();
            std::fs::write(marker, here.to_string_lossy().as_bytes()).unwrap();
        }
        if let Some(words) = &self.fail_with {
            eprintln!("{words}");
            return 1;
        }
        if let Some((arg, words)) = &self.refuse_arg {
            if args.contains(arg) {
                eprintln!("{words}");
                return 1;
            }
        }
        if !self.quiet {
            let mut out = std::io::stdout().lock();
            writeln!(
                out,
                r#"{{"type":"control_response","response":{{"subtype":"success","request_id":"init","response":{{"commands":[]}}}}}}"#
            )
            .unwrap();
            out.flush().unwrap();
        }
        // Up until the daemon closes its stdin or ends it.
        let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
        0
    }
}

/// The fake agent [`FakeAgent::write`] starts. Run by name only, and only
/// with its script set; it exits the process itself, so libtest's summary
/// never follows the agent's own output.
#[test]
#[ignore = "the fake agent a route test starts"]
fn fake_agent() {
    let Some(script) = std::env::var_os(FAKE_AGENT_SCRIPT) else {
        return;
    };
    let fake: FakeAgent = serde_json::from_slice(&std::fs::read(script).unwrap()).unwrap();
    std::process::exit(fake.run());
}

/// The fake answers the handshake whatever the agent's arguments (quotes
/// and spaces included), ends when its stdin does, and a rewritten script
/// takes over at its next start.
#[test]
fn the_fake_agent_answers_the_handshake_and_follows_its_script() {
    let bin = write_fake_claude("fake-agent-self");
    let out = chimaera_core::proc::command(&bin)
        .args(["-p", "--output-format", "stream-json", r#"say "hi" & go"#])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{out:?}");
    assert!(
        stdout
            .lines()
            .any(|l| l.starts_with('{') && l.contains(r#""request_id":"init""#)),
        "{stdout}"
    );

    FakeAgent {
        refuse_arg: Some(("--mcp-config".into(), "no dynamic MCP".into())),
        ..Default::default()
    }
    .rewrite(&bin);
    let out = chimaera_core::proc::command(&bin)
        .args(["--mcp-config", "x.json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("no dynamic MCP"));
    assert!(!String::from_utf8_lossy(&out.stdout).contains("request_id"));
}

/// POST one JSON-RPC message to an agent's MCP endpoint.
pub(super) async fn mcp_post(
    state: &Arc<AppState>,
    agent_id: &str,
    key: &str,
    message: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    request(
        state,
        Method::POST,
        &format!("/api/v1/mcp/{agent_id}?key={key}"),
        Some(message),
    )
    .await
}

/// Call an MCP tool and return (isError, text content).
pub(super) async fn mcp_tool_call(
    state: &Arc<AppState>,
    agent_id: &str,
    key: &str,
    tool: &str,
    args: serde_json::Value,
) -> (bool, String) {
    let (status, out) = mcp_post(
        state,
        agent_id,
        key,
        serde_json::json!({
            "jsonrpc": "2.0", "id": 9, "method": "tools/call",
            "params": {"name": tool, "arguments": args},
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    let result = &out["result"];
    let is_error = result["isError"].as_bool().unwrap_or(false);
    let text = result["content"][0]["text"]
        .as_str()
        .unwrap_or("")
        .to_string();
    (is_error, text)
}

/// Synthetic PostToolUse payload for a file-writing tool, shaped like
/// the real hook payloads (top-level tool_name + tool_input).
pub(super) fn touch_payload(tool: &str, field: &str, path: &str) -> serde_json::Value {
    serde_json::json!({
        "hook_event_name": "PostToolUse",
        "tool_name": tool,
        "tool_input": { field: path },
    })
}

/// Create a temp repo with one commit; returns (repo dir, git runner).
pub(super) fn init_temp_repo(label: &str) -> PathBuf {
    let repo = test_dir(label);
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(&repo)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .args(args)
            .output()
            .expect("git must be installed");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    git(&["add", "a.txt"]);
    git(&["commit", "-qm", "init"]);
    repo
}

/// Percent-encode a path for a query string (tests only).
pub(super) fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Like `request`, but returns the raw response: status, headers, bytes.
/// `token: None` sends no Authorization header (for /raw).
pub(super) async fn request_bytes(
    state: &Arc<AppState>,
    method: Method,
    uri: &str,
    token: Option<&str>,
) -> (StatusCode, axum::http::HeaderMap, bytes::Bytes) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let res = app(state.clone())
        .oneshot(builder.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, headers, bytes)
}

pub(super) fn header_str<'a>(headers: &'a axum::http::HeaderMap, name: &str) -> &'a str {
    headers
        .get(name)
        .unwrap_or_else(|| panic!("missing header {name}"))
        .to_str()
        .unwrap()
}

/// Gzip `content`, optionally recording `fname` as the member's FNAME.
pub(super) fn gzip_bytes(content: &[u8], fname: Option<&str>) -> Vec<u8> {
    use std::io::Write;
    let mut builder = flate2::GzBuilder::new();
    if let Some(name) = fname {
        builder = builder.filename(name);
    }
    let mut encoder = builder.write(Vec::new(), flate2::Compression::default());
    encoder.write_all(content).unwrap();
    encoder.finish().unwrap()
}

/// PUT raw bytes with the bearer token; returns status, headers, body.
pub(super) async fn put_raw(
    state: &Arc<AppState>,
    uri: &str,
    body: Vec<u8>,
) -> (StatusCode, axum::http::HeaderMap, bytes::Bytes) {
    let res = app(state.clone())
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri(uri)
                .header(header::AUTHORIZATION, "Bearer test-token")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, headers, bytes)
}

/// Age a file's mtime by `secs` so second-resolution ranking tests do not
/// have to sleep.
pub(super) fn age_file(path: &std::path::Path, secs: u64) {
    let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(secs))
        .unwrap();
}

/// A stand-in for a hung disk: [`Stall::hook`] blocks the store's read (on
/// the blocking pool) until [`Stall::release`]. The holder thread lets go on
/// its own after 15 s — it only bounds a hang (every test releases
/// explicitly), so a regression that blocks the reactor fails an assertion
/// instead of hanging the suite, with room above any budget a test sets.
pub(super) struct Stall {
    lock: Arc<std::sync::Mutex<()>>,
    entered: Arc<std::sync::atomic::AtomicBool>,
    release: std::sync::mpsc::Sender<()>,
    holder: std::thread::JoinHandle<()>,
}

impl Stall {
    pub(super) fn new() -> Self {
        let lock = Arc::new(std::sync::Mutex::new(()));
        let (release, released) = std::sync::mpsc::channel::<()>();
        let (locked_tx, locked) = std::sync::mpsc::channel::<()>();
        let held = lock.clone();
        let holder = std::thread::spawn(move || {
            let _guard = held.lock().unwrap();
            locked_tx.send(()).unwrap();
            let _ = released.recv_timeout(std::time::Duration::from_secs(15));
        });
        locked.recv().unwrap();
        Stall {
            lock,
            entered: Arc::default(),
            release,
            holder,
        }
    }

    pub(super) fn hook(&self) -> crate::persist::Hook {
        let lock = self.lock.clone();
        let entered = self.entered.clone();
        Arc::new(move || {
            entered.store(true, std::sync::atomic::Ordering::SeqCst);
            drop(lock.lock());
        })
    }

    /// Wait (yielding to the runtime) until a read is parked in the hook.
    pub(super) async fn wait_entered(&self) {
        for _ in 0..500 {
            if self.entered.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("no read reached the stalled disk");
    }

    pub(super) fn release(self) {
        let _ = self.release.send(());
        self.holder.join().unwrap();
    }
}
