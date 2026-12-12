//! The agent probes (`agent_probe`) through their routes, with fake agent
//! CLIs: the Environment prelude reaches them, and every `plugin details`
//! call shares one login shell.

use super::support::*;
use crate::agents::AgentKind;
use crate::*;

fn test_state() -> Arc<AppState> {
    let state = super::support::test_state();
    // Inventory now asks every built-in. Never discover the developer's real
    // CLIs for providers a test did not explicitly replace with a fixture.
    for kind in AgentKind::ALL {
        preset_agent(&state, kind, Err("test: unavailable".into()), None);
    }
    state
}

/// A stand-in agent CLI `name` in `dir` that runs `script`, which is the
/// platform's: a `#!/bin/bash` file on Unix; on Windows a Windows PowerShell
/// script behind the daemon's agent shim (`<name>.exe` + `<name>.shim`, as
/// `support::FakeAgent` does), so it is a real `.exe` the probes start
/// directly and its arguments never pass through cmd.exe. The script reads
/// its arguments as `$argv` (taken from its own command line: `-File` would
/// bind `--` and `-p` words itself), its name as `$name`, and prints with
/// `Say` (UTF-8, LF, flushed).
fn fake_cli(dir: &std::path::Path, name: &str, script: &str) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let bin = dir.join(name);
        std::fs::write(&bin, script).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        bin
    }
    #[cfg(windows)]
    {
        const SHIM: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/agent-shim.exe"));
        let ps1 = dir.join(format!("{name}.ps1"));
        // A byte-order mark, or Windows PowerShell reads the script in the
        // ANSI code page and mangles the status glyphs.
        std::fs::write(
            &ps1,
            format!("\u{FEFF}{PS_PREAMBLE}$name = '{name}'\n{script}"),
        )
        .unwrap();
        let bin = dir.join(format!("{name}.exe"));
        std::fs::write(&bin, SHIM).unwrap();
        // A name no PATH holds, so the shim runs the "managed install":
        // PowerShell with the script.
        let mut config = format!(
            "name=chimaera-test-stand-in-{name}\nmanaged={}\n",
            chimaera_core::win::windows_powershell().display()
        );
        for arg in [
            "-NoLogo",
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ] {
            config.push_str(&format!("managed-arg={arg}\n"));
        }
        config.push_str(&format!("managed-arg={}\n", ps1.display()));
        std::fs::write(dir.join(format!("{name}.shim")), config).unwrap();
        bin
    }
}

/// What every Windows stand-in starts with (`fake_cli`).
#[cfg(windows)]
const PS_PREAMBLE: &str = r#"$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false
$all = [Environment]::GetCommandLineArgs()
$at = [Array]::IndexOf($all, '-File')
$argv = @(if ($all.Count -gt $at + 2) { $all[($at + 2)..($all.Count - 1)] })
function Say([string]$text) { [Console]::Out.Write($text + "`n"); [Console]::Out.Flush() }
"#;

/// The platform's stand-in script: `sh` on Unix, `ps` (PowerShell, see
/// `fake_cli`) on Windows.
fn script<'a>(sh: &'a str, ps: &'a str) -> &'a str {
    if cfg!(windows) {
        ps
    } else {
        sh
    }
}

/// An Environment prelude line that sets `name` to `value`.
fn export(name: &str, value: &str) -> String {
    if cfg!(windows) {
        format!("$env:{name} = '{value}'")
    } else {
        format!("export {name}={value}")
    }
}

/// An Environment prelude line that adds a line to `runs`.
fn count_run(runs: &std::path::Path) -> String {
    if cfg!(windows) {
        format!("Add-Content -LiteralPath '{}' -Value run", runs.display())
    } else {
        format!("echo run >> '{}'", runs.display())
    }
}

async fn put_environment(state: &Arc<AppState>, map: serde_json::Value) {
    let (status, body) = request(state, Method::PUT, "/api/v1/environment", Some(map)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
}

/// A host prelude that exports a marker and counts its own runs.
fn counting_prelude(root: &std::path::Path) -> serde_json::Value {
    let runs = root.join("prelude-runs");
    serde_json::json!({"host": {"text": format!(
        "{}\n{}\n",
        export("PROBE_MARK", "from-prelude"),
        count_run(&runs)
    )}})
}

fn prelude_runs(root: &std::path::Path) -> usize {
    std::fs::read_to_string(root.join("prelude-runs"))
        .unwrap_or_default()
        .lines()
        .count()
}

/// Claude's plugin rows from GET agent-plugins (codex preset unavailable).
async fn claude_rows(state: &Arc<AppState>, ws: &str) -> Vec<serde_json::Value> {
    let url = format!("/api/v1/workspaces/{ws}/agent-plugins");
    let (status, body) = request(state, Method::GET, &url, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["agents"][0]["agent"], "claude", "{body}");
    body["agents"][0]["plugins"].as_array().unwrap().clone()
}

fn root_of(state: &Arc<AppState>, ws: &str) -> PathBuf {
    lock(&state.workspaces).get(ws).unwrap().root
}

fn row<'a>(rows: &'a [serde_json::Value], id: &str) -> &'a serde_json::Value {
    rows.iter()
        .find(|r| r["id"] == id)
        .unwrap_or_else(|| panic!("{id} not in {rows:?}"))
}

#[tokio::test]
async fn connections_are_workspace_scoped_cached_and_redacted() {
    let state = test_state();
    let ws = make_workspace(&state, "connections").await;
    let root = root_of(&state, &ws);
    put_environment(
        &state,
        serde_json::json!({
            "host":{"text":export("CONNECTION_HOST", "yes")},
            "workspaces":{(ws.clone()):{"text":export("CONNECTION_WORKSPACE", "yes")}}
        }),
    )
    .await;
    let bin = fake_cli(
        &root,
        "claude",
        script(
            r#"#!/bin/bash
if [ "$1 $2" = 'mcp list' ]; then
    printf '%s|%s\n' "$CONNECTION_HOST" "$CONNECTION_WORKSPACE" >> "$PWD/probe-runs"
    printf 'docs: https://example.test/?token=private - ⚠ Needs authentication\n'
elif [ "$1 $2 $3" = 'mcp login --help' ]; then
    printf 'Usage: claude mcp login --no-browser\n'
else exit 1
fi
"#,
            r##"if ("$($argv[0]) $($argv[1])" -eq 'mcp list') {
    [IO.File]::AppendAllText("$PWD\probe-runs", "$env:CONNECTION_HOST|$env:CONNECTION_WORKSPACE`n")
    Say 'docs: https://example.test/?token=private - ⚠ Needs authentication'
} elseif ("$($argv[0]) $($argv[1]) $($argv[2])" -eq 'mcp login --help') {
    Say 'Usage: claude mcp login --no-browser'
} else { exit 1 }
"##,
        ),
    );
    preset_agent(&state, AgentKind::Claude, Ok(bin), Some("test"));
    preset_agent(&state, AgentKind::Codex, Err("unavailable".into()), None);
    let url = format!("/api/v1/workspaces/{ws}/connections");
    let (status, body) = request(&state, Method::GET, &url, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["agents"][0]["connections"][0]["login"], true, "{body}");
    assert!(!body.to_string().contains("private"));
    assert!(!body.to_string().contains("example.test"));
    request(&state, Method::GET, &url, None).await;
    assert_eq!(
        std::fs::read_to_string(root.join("probe-runs")).unwrap(),
        "yes|yes\n"
    );
    request(&state, Method::GET, &format!("{url}?refresh=true"), None).await;
    assert_eq!(
        std::fs::read_to_string(root.join("probe-runs")).unwrap(),
        "yes|yes\nyes|yes\n"
    );
    let response = app(state.clone())
        .oneshot(Request::builder().uri(&url).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        request(
            &state,
            Method::GET,
            "/api/v1/workspaces/missing/connections",
            None
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
}

async fn auth_state(state: &Arc<AppState>, url: &str, expected: &str) -> serde_json::Value {
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            let (status, body) = request(state, Method::GET, url, None).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            if body["state"] == expected {
                return body;
            }
            assert!(
                !matches!(
                    body["state"].as_str(),
                    Some("failed" | "cancelled" | "succeeded")
                ),
                "expected {expected}: {body}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("auth flow stalled waiting for {expected}"))
}

#[cfg(unix)]
const AUTH_CLI: &str = r#"#!/bin/bash
if [ "$1" = 'app-server' ]; then
    n=0
    while IFS= read -r line; do
        case "$line" in *'"id"'*) n=$((n+1)); printf '{"id":%d,"result":{"apps":[]}}\n' "$n";; esac
    done
elif [ "$1 $2" = 'mcp list' ]; then
    if [ -f "$PWD/connected" ]; then status='✔ Connected'; auth=oauth; else status='! Needs authentication'; auth=not_logged_in; fi
    case "$0" in
      *codex) printf '[{"name":"docs $(touch escaped)","enabled":true,"auth_status":"%s"}]\n' "$auth";;
      *) printf 'docs $(touch escaped): https://example.test - %s\n' "$status";;
    esac
elif [ "$3" = '--help' ]; then
    printf 'Usage: mcp login --no-browser\n'
else
    case "$0" in
      *claude) test -t 0 && test -t 1 && test -t 2 || exit 1; stty raw -echo;;
      *codex) test ! -t 0 || exit 1;;
    esac
    printf '%s\n' "$@" > "$PWD/login-args"
    printf 'Visit this URL to authorize:\n  https://example.test/oauth?state=private\n'
    callback=''
    case "$0" in
      *claude)
        while IFS= read -r -n 1 char; do
          case "$char" in ''|$'\r') break;; *) callback+="$char";; esac
        done;;
      *) IFS= read -r callback;;
    esac
    printf '%s' "$callback" > "$PWD/callback"
    if [ -f "$PWD/fail" ]; then exit 1; fi
    touch "$PWD/connected"
fi
"#;
/// Where [`AUTH_CLI`]'s sign-in writes its arguments, where it answers
/// `mcp list`, and a line there that counts the run.
#[cfg(unix)]
const AUTH_LOGIN_ARGS: &str = "    printf '%s'";
#[cfg(unix)]
const AUTH_MCP_LIST: &str = "elif [ \"$1 $2\" = 'mcp list' ]; then\n";
#[cfg(unix)]
const COUNT_LIST_RUN: &str = "    echo run >> \"$PWD/list-runs\"\n";

/// [`AUTH_CLI`] on Windows. Claude's sign-in runs on a ConPTY there
/// (`connections::auth_pty`): it refuses unless all three of its streams
/// are the console and reads the callback key by key, as raw mode does.
#[cfg(windows)]
const AUTH_CLI: &str = r##"if ($argv[0] -eq 'app-server') {
    $n = 0
    while ($null -ne ($line = [Console]::In.ReadLine())) {
        if ($line -like '*"id"*') { $n++; Say ('{"id":' + $n + ',"result":{"apps":[]}}') }
    }
} elseif ("$($argv[0]) $($argv[1])" -eq 'mcp list') {
    if (Test-Path -LiteralPath "$PWD\connected") { $status = '✔ Connected'; $auth = 'oauth' } else { $status = '! Needs authentication'; $auth = 'not_logged_in' }
    if ($name -eq 'codex') { Say ('[{"name":"docs $(touch escaped)","enabled":true,"auth_status":"' + $auth + '"}]') }
    else { Say ('docs $(touch escaped): https://example.test - ' + $status) }
} elseif ($argv[2] -eq '--help') {
    Say 'Usage: mcp login --no-browser'
} else {
    if ($name -eq 'claude') {
        if ([Console]::IsInputRedirected -or [Console]::IsOutputRedirected -or [Console]::IsErrorRedirected) { exit 1 }
    } elseif ($name -eq 'codex') {
        if (-not [Console]::IsInputRedirected) { exit 1 }
    }
    [IO.File]::WriteAllText("$PWD\login-args", (-join ($argv | ForEach-Object { "$_`n" })))
    Say 'Visit this URL to authorize:'
    Say '  https://example.test/oauth?state=private'
    if ($name -eq 'claude') {
        $typed = New-Object System.Text.StringBuilder
        while ($true) {
            $char = [Console]::ReadKey($true).KeyChar
            if ($char -eq "`r" -or $char -eq "`n") { break }
            [void]$typed.Append($char)
        }
        $callback = $typed.ToString()
    } else {
        $callback = [Console]::In.ReadLine()
    }
    [IO.File]::WriteAllText("$PWD\callback", $callback)
    if (Test-Path -LiteralPath "$PWD\fail") { exit 1 }
    [IO.File]::WriteAllText("$PWD\connected", '')
}
"##;
#[cfg(windows)]
const AUTH_LOGIN_ARGS: &str = "    [IO.File]::WriteAllText(\"$PWD\\login-args\"";
#[cfg(windows)]
const AUTH_MCP_LIST: &str = "} elseif (\"$($argv[0]) $($argv[1])\" -eq 'mcp list') {\n";
#[cfg(windows)]
const COUNT_LIST_RUN: &str = "    [IO.File]::AppendAllText(\"$PWD\\list-runs\", \"run`n\")\n";

#[tokio::test]
async fn connector_dialog_revalidates_and_completes_both_cli_callbacks() {
    for kind in [AgentKind::Claude, AgentKind::Codex] {
        let state = test_state();
        let ws = make_workspace(&state, "connection-login").await;
        let root = root_of(&state, &ws);
        let bin = fake_cli(&root, kind.as_str(), AUTH_CLI);
        preset_agent(&state, kind, Ok(bin), Some("test"));
        let url = format!("/api/v1/workspaces/{ws}/connections/login");
        let (status, _) = request(
            &state,
            Method::POST,
            &url,
            Some(serde_json::json!({"agent":"gemini","name":"docs"})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (_, bad) = request(
            &state,
            Method::POST,
            &url,
            Some(serde_json::json!({"agent":kind.as_str(),"name":"unlisted"})),
        )
        .await;
        auth_state(
            &state,
            &format!("{url}/{}", bad["id"].as_str().unwrap()),
            "failed",
        )
        .await;
        let name = "docs $(touch escaped)";
        let body = serde_json::json!({"agent":kind.as_str(),"name":name});
        let (status, job) = request(&state, Method::POST, &url, Some(body.clone())).await;
        assert_eq!(status, StatusCode::OK);
        let attempt = format!("{url}/{}", job["id"].as_str().unwrap());
        let ready = auth_state(&state, &attempt, "awaiting_callback").await;
        assert_eq!(
            ready["authorization_url"],
            "https://example.test/oauth?state=private"
        );
        let (_, duplicate) = request(&state, Method::POST, &url, Some(body)).await;
        assert_eq!(duplicate["id"], job["id"]);
        assert!(
            state.sessions.list().is_empty(),
            "sign-in must not create a terminal"
        );
        let (status, _) = request(
            &state,
            Method::POST,
            &format!("{attempt}/callback"),
            Some(serde_json::json!({"url":"https://example.test/cb\ncommand"})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        // A canonical-mode PTY would truncate a callback beyond its line limit.
        let callback = format!(
            "http://localhost:4321/cb?code=secret&state=private&padding={}",
            "x".repeat(5000)
        );
        let (status, _) = request(
            &state,
            Method::POST,
            &format!("{attempt}/callback"),
            Some(serde_json::json!({"url":callback})),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let finished = auth_state(&state, &attempt, "succeeded").await;
        assert!(finished["authorization_url"].is_null());
        assert!(!finished.to_string().contains("secret"));
        assert_eq!(
            std::fs::read_to_string(root.join("callback")).unwrap(),
            callback
        );
        assert_eq!(
            std::fs::read_to_string(root.join("login-args")).unwrap(),
            format!("mcp\nlogin\n--no-browser\n--\n{name}\n")
        );
        assert!(!root.join("escaped").exists());
    }
}

#[tokio::test]
async fn hosted_connector_uses_settings_without_forcing_oauth_and_is_workspace_scoped() {
    let state = test_state();
    let ws = make_workspace(&state, "hosted-auth").await;
    let other = make_workspace(&state, "other-auth").await;
    let root = root_of(&state, &ws);
    let script = AUTH_CLI
        .replace("docs $(touch escaped)", "claude.ai Docs")
        .replace("Usage: mcp login --no-browser", "Unsupported command")
        .replace(AUTH_LOGIN_ARGS, &format!("    exit 1\n{AUTH_LOGIN_ARGS}"));
    assert_ne!(
        script.matches("exit 1").count(),
        AUTH_CLI.matches("exit 1").count()
    );
    let bin = fake_cli(&root, "claude", &script);
    preset_agent(&state, AgentKind::Claude, Ok(bin), Some("test"));
    let url = format!("/api/v1/workspaces/{ws}/connections/login");
    let body = serde_json::json!({"agent":"claude","name":"claude.ai Docs"});
    let (_, job) = request(&state, Method::POST, &url, Some(body.clone())).await;
    let id = job["id"].as_str().unwrap();
    let attempt = format!("{url}/{id}");
    let ready = auth_state(&state, &attempt, "awaiting_browser").await;
    assert_eq!(
        ready["authorization_url"],
        "https://claude.ai/customize/connectors/yours"
    );
    assert!(
        !root.join("login-args").exists(),
        "hosted setup must not force CLI OAuth"
    );
    assert_eq!(
        request(
            &state,
            Method::GET,
            &format!("/api/v1/workspaces/{other}/connections/login/{id}"),
            None
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        request(
            &state,
            Method::POST,
            &format!("/api/v1/workspaces/{other}/connections/login"),
            Some(body)
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    request(&state, Method::POST, &format!("{attempt}/check"), None).await;
    let waiting = auth_state(&state, &attempt, "awaiting_browser").await;
    assert!(waiting["message"]
        .as_str()
        .unwrap()
        .contains("Not connected"));
    std::fs::write(root.join("connected"), "").unwrap();
    request(&state, Method::POST, &format!("{attempt}/check"), None).await;
    auth_state(&state, &attempt, "succeeded").await;
    assert!(!root.join("login-args").exists());
}

#[tokio::test]
async fn connector_dialog_cancels_and_retries_without_accepting_failure() {
    let state = test_state();
    let ws = make_workspace(&state, "auth-retry").await;
    let root = root_of(&state, &ws);
    let bin = fake_cli(&root, "claude", AUTH_CLI);
    preset_agent(&state, AgentKind::Claude, Ok(bin), Some("test"));
    let url = format!("/api/v1/workspaces/{ws}/connections/login");
    let body = serde_json::json!({"agent":"claude","name":"docs $(touch escaped)"});
    let (_, job) = request(&state, Method::POST, &url, Some(body.clone())).await;
    let attempt = format!("{url}/{}", job["id"].as_str().unwrap());
    auth_state(&state, &attempt, "awaiting_callback").await;
    request(&state, Method::DELETE, &attempt, None).await;
    auth_state(&state, &attempt, "cancelled").await;
    assert!(!root.join("connected").exists());
    let (_, retry) = request(&state, Method::POST, &url, Some(body)).await;
    assert_ne!(retry["id"], job["id"]);
    let attempt = format!("{url}/{}", retry["id"].as_str().unwrap());
    auth_state(&state, &attempt, "awaiting_callback").await;
    std::fs::write(root.join("fail"), "").unwrap();
    request(
        &state,
        Method::POST,
        &format!("{attempt}/callback"),
        Some(serde_json::json!({"url":"https://example.test/cb?code=private"})),
    )
    .await;
    let failure = auth_state(&state, &attempt, "failed").await;
    assert!(failure["authorization_url"].is_null());
    assert!(!root.join("connected").exists());
}

const THREE_PLUGINS: &str = r#"[{"id":"alpha@m","enabled":true},{"id":"beta@m","enabled":true},{"id":"gamma@m","enabled":true}]"#;

#[tokio::test]
async fn host_prelude_reaches_claude_plugin_list() {
    let state = test_state();
    let ws = make_workspace(&state, "probe-prelude-list").await;
    let root = root_of(&state, &ws);
    put_environment(&state, counting_prelude(&root)).await;
    let bin = fake_cli(
        &root,
        "claude",
        script(
            r#"#!/bin/bash
cd -- "${0%/*}" || exit 1
case "$2" in
    list) printf '%s\n' "${PROBE_MARK:-unset}" > list-env; printf '[]\n';;
esac
"#,
            r#"if ($argv[1] -eq 'list') {
    $mark = if ($env:PROBE_MARK) { $env:PROBE_MARK } else { 'unset' }
    [IO.File]::WriteAllText((Join-Path $PSScriptRoot 'list-env'), "$mark`n")
    Say '[]'
}
"#,
        ),
    );
    preset_agent(&state, AgentKind::Claude, Ok(bin), Some("test"));
    preset_agent(
        &state,
        AgentKind::Codex,
        Err("test: unavailable".into()),
        None,
    );

    claude_rows(&state, &ws).await;
    assert_eq!(
        std::fs::read_to_string(root.join("list-env")).unwrap(),
        "from-prelude\n"
    );
}

#[tokio::test]
async fn plugin_details_and_the_list_share_one_prelude_run() {
    let state = test_state();
    let ws = make_workspace(&state, "probe-details-batch").await;
    let root = root_of(&state, &ws);
    put_environment(&state, counting_prelude(&root)).await;
    let bin = fake_cli(
        &root,
        "claude",
        &if cfg!(windows) {
            r#"switch ($argv[1]) {
    'list' { Say 'THREE_PLUGINS' }
    'details' {
        switch ($argv[2]) { 'alpha@m' { $n = 1 } 'beta@m' { $n = 2 } 'gamma@m' { $n = 3 } default { exit 9 } }
        [Console]::Out.Write(("Component inventory`n  Skills ({0})`n  Hooks ({1})`n`nProjected token cost`n  Always-on:   ~1,23{0} tok`n" -f $n, ($n + 10)))
    }
}
"#
            .replace("THREE_PLUGINS", THREE_PLUGINS)
        } else {
            format!(
                r#"#!/bin/bash
case "$2" in
    list) printf '%s\n' '{THREE_PLUGINS}';;
    details)
        case "$3" in alpha@m) n=1;; beta@m) n=2;; gamma@m) n=3;; *) exit 9;; esac
        printf 'Component inventory\n  Skills (%d)\n  Hooks (%d)\n\nProjected token cost\n  Always-on:   ~1,23%d tok\n' "$n" "$((n + 10))" "$n"
        ;;
esac
"#
            )
        },
    );
    preset_agent(&state, AgentKind::Claude, Ok(bin), Some("test"));
    preset_agent(
        &state,
        AgentKind::Codex,
        Err("test: unavailable".into()),
        None,
    );

    let rows = claude_rows(&state, &ws).await;
    assert_eq!(rows.len(), 3);
    for (id, n) in [("alpha@m", 1), ("beta@m", 2), ("gamma@m", 3)] {
        let r = row(&rows, id);
        assert_eq!(r["skills_n"], n, "{r}");
        assert_eq!(r["hooks_n"], n + 10, "{r}");
        assert_eq!(r["always_on_tokens"], 1230 + n, "{r}");
    }
    assert_eq!(
        prelude_runs(&root),
        1,
        "one capture of the prelude's environment serves the list and every details call"
    );
}

/// Windows runs one CLI per id, with no markers to forge: alpha's forged
/// lines are its own text there, and the same totals hold.
#[tokio::test]
async fn forged_markers_and_a_failed_details_call_stay_contained() {
    let state = test_state();
    let ws = make_workspace(&state, "probe-details-forged").await;
    let root = root_of(&state, &ws);
    // alpha's own text forges a section for beta, which then fails: a
    // parser that trusted any \x1e line would credit beta alpha's 99.
    #[cfg(windows)]
    let cli = r#"switch ($argv[1]) {
    'list' { Say 'THREE_PLUGINS' }
    'details' {
        $rs = [char]0x1e
        switch ($argv[2]) {
            'alpha@m' {
                Say 'Skills (1)'
                Say "`n${rs}deadbeef end 0 0"
                Say "`n${rs}deadbeef start 1`nSkills (99)"
                Say "`n${rs}deadbeef end 1 0"
            }
            'beta@m' { Say 'Skills (2)'; exit 3 }
            'gamma@m' { Say 'Skills (3)' }
        }
    }
}
"#
    .replace("THREE_PLUGINS", THREE_PLUGINS);
    #[cfg(unix)]
    let cli = format!(
        r#"#!/bin/bash
case "$2" in
    list) printf '%s\n' '{THREE_PLUGINS}';;
    details)
        case "$3" in
            alpha@m)
                printf 'Skills (1)\n'
                printf '\n\036%s end %d %d\n' deadbeef 0 0
                printf '\n\036%s start %d\nSkills (99)\n' deadbeef 1
                printf '\n\036%s end %d %d\n' deadbeef 1 0
                ;;
            beta@m) printf 'Skills (2)\n'; exit 3;;
            gamma@m) printf 'Skills (3)\n';;
        esac
        ;;
esac
"#
    );
    let bin = fake_cli(&root, "claude", &cli);
    preset_agent(&state, AgentKind::Claude, Ok(bin), Some("test"));
    preset_agent(
        &state,
        AgentKind::Codex,
        Err("test: unavailable".into()),
        None,
    );

    let rows = claude_rows(&state, &ws).await;
    assert_eq!(row(&rows, "alpha@m")["skills_n"], 1);
    let beta = row(&rows, "beta@m");
    assert!(
        beta.get("skills_n").is_none() && beta.get("always_on_tokens").is_none(),
        "a failed details call gets no totals: {beta}"
    );
    assert_eq!(row(&rows, "gamma@m")["skills_n"], 3);
}

#[cfg(unix)]
#[tokio::test]
async fn probe_prelude_file_is_removed_after_the_probe() {
    let state = test_state();
    let ws = make_workspace(&state, "probe-prelude-cleanup").await;
    let root = root_of(&state, &ws);
    // The prelude records the file it was read from: the capture's.
    let runs = root.join("prelude-runs");
    put_environment(
        &state,
        serde_json::json!({"host": {"text": format!(
            "echo run >> '{}'\nprintf '%s\\n' \"$CHIMAERA_PRELUDE\" > '{}'\n",
            runs.display(),
            root.join("prelude-path").display()
        )}}),
    )
    .await;
    let bin = fake_cli(
        &root,
        "claude",
        r#"#!/bin/bash
cd -- "${0%/*}" || exit 1
case "$2" in
    list) printf '%s\n' "${CHIMAERA_PRELUDE:-none}" > cli-prelude; printf '[]\n';;
esac
"#,
    );
    preset_agent(&state, AgentKind::Claude, Ok(bin), Some("test"));
    preset_agent(
        &state,
        AgentKind::Codex,
        Err("test: unavailable".into()),
        None,
    );

    claude_rows(&state, &ws).await;
    let path = PathBuf::from(
        std::fs::read_to_string(root.join("prelude-path"))
            .unwrap()
            .trim(),
    );
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    assert!(
        name.starts_with("probe-") && path.parent().unwrap().ends_with("preludes"),
        "{path:?}"
    );
    assert_eq!(prelude_runs(&root), 1, "the file was there for the capture");
    assert_eq!(
        std::fs::read_to_string(root.join("cli-prelude")).unwrap(),
        "none\n",
        "the CLI runs in the captured environment, with no prelude of its own"
    );
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while path.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the probe's prelude file outlived the probe");
}

/// Windows: the probe's prelude runs in PowerShell, dot-sourced from a copy
/// of its file (`environment::powershell::captured`), and the CLI gets what
/// it set, never a prelude file of its own; neither file outlives the probe.
#[cfg(windows)]
#[tokio::test]
async fn probe_prelude_files_are_removed_after_the_probe_on_windows() {
    let state = test_state();
    let ws = make_workspace(&state, "probe-prelude-cleanup").await;
    let root = root_of(&state, &ws);
    // The prelude records the file it was read from: the capture's copy.
    let runs = root.join("prelude-runs");
    put_environment(
        &state,
        serde_json::json!({"host": {"text": format!(
            "{}\n[IO.File]::WriteAllText('{}', $PSCommandPath)\n",
            count_run(&runs),
            root.join("prelude-path").display()
        )}}),
    )
    .await;
    let bin = fake_cli(
        &root,
        "claude",
        r#"if ($argv[1] -eq 'list') {
    $named = if ($env:CHIMAERA_PRELUDE) { $env:CHIMAERA_PRELUDE } else { 'none' }
    [IO.File]::WriteAllText((Join-Path $PSScriptRoot 'cli-prelude'), "$named`n")
    Say '[]'
}
"#,
    );
    preset_agent(&state, AgentKind::Claude, Ok(bin), Some("test"));

    claude_rows(&state, &ws).await;
    let path = PathBuf::from(
        std::fs::read_to_string(root.join("prelude-path"))
            .unwrap()
            .trim(),
    );
    assert!(path.parent().unwrap().ends_with("preludes"), "{path:?}");
    assert_eq!(prelude_runs(&root), 1, "the file was there for the capture");
    assert_eq!(
        std::fs::read_to_string(root.join("cli-prelude")).unwrap(),
        "none\n",
        "the CLI runs in the captured environment, with no prelude of its own"
    );
    let preludes = state.runtime_dir().join("preludes");
    let left = || -> Vec<String> {
        std::fs::read_dir(&preludes)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default()
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !left().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the probe's prelude files outlived the probe: {:?}", left()));
}

/// A fake claude whose `plugin list` takes `delay` seconds and names its own
/// run (`run-<n>@m`), counting runs in `list-runs`.
#[cfg(windows)]
fn counting_claude(root: &std::path::Path, delay: &str) -> PathBuf {
    fake_cli(
        root,
        "claude",
        &r#"switch ($argv[1]) {
    'list' {
        $runs = Join-Path $PSScriptRoot 'list-runs'
        [IO.File]::AppendAllText($runs, "run`n")
        $n = [IO.File]::ReadAllLines($runs).Count
        $mark = if ($env:PROBE_MARK) { $env:PROBE_MARK } else { 'unset' }
        [IO.File]::WriteAllText((Join-Path $PSScriptRoot 'list-env'), "$mark`n")
        Start-Sleep -Seconds DELAY
        Say ('[{"id":"run-' + $n + '@m","enabled":true}]')
    }
    'details' { exit 1 }
}
"#
        .replace("DELAY", delay),
    )
}

#[cfg(unix)]
fn counting_claude(root: &std::path::Path, delay: &str) -> PathBuf {
    fake_cli(
        root,
        "claude",
        &format!(
            r#"#!/bin/bash
cd -- "${{0%/*}}" || exit 1
case "$2" in
    list)
        echo run >> list-runs
        n=$(wc -l < list-runs | tr -d ' ')
        printf '%s\n' "${{PROBE_MARK:-unset}}" > list-env
        sleep {delay}
        printf '[{{"id":"run-%s@m","enabled":true}}]\n' "$n";;
    details) exit 1;;
esac
"#
        ),
    )
}

fn list_runs(root: &std::path::Path) -> usize {
    std::fs::read_to_string(root.join("list-runs"))
        .unwrap_or_default()
        .lines()
        .count()
}

/// A stale answer is served at once, to every reader, while ONE background
/// probe — joined by all of them — asks again; the next read has its answer.
#[tokio::test]
async fn a_stale_answer_serves_at_once_and_one_probe_revalidates_it() {
    let state = test_state();
    let ws = make_workspace(&state, "probe-swr").await;
    let root = root_of(&state, &ws);
    preset_agent(
        &state,
        AgentKind::Claude,
        Ok(counting_claude(&root, "1")),
        Some("test"),
    );
    let first = claude_rows(&state, &ws).await;
    assert_eq!(first[0]["id"], "run-1@m");
    assert_eq!(list_runs(&root), 1);

    state
        .probes
        .age_for_tests(std::time::Duration::from_secs(120));
    let started = std::time::Instant::now();
    let url = format!("/api/v1/workspaces/{ws}/agent-plugins");
    let partial = format!("{url}?partial=true");
    let (a, b, c) = tokio::join!(
        request(&state, Method::GET, &url, None),
        request(&state, Method::GET, &url, None),
        request(&state, Method::GET, &partial, None),
    );
    assert!(
        started.elapsed() < std::time::Duration::from_millis(900),
        "the stale answer did not wait for the 1 s probe: {:?}",
        started.elapsed()
    );
    for (status, body) in [&a, &b, &c] {
        assert_eq!(*status, StatusCode::OK);
        assert_eq!(body["agents"][0]["plugins"][0]["id"], "run-1@m", "{body}");
        assert_eq!(body["agents"][0]["refreshing"], true, "{body}");
    }
    // A partial reader asks again, naming what it shows, while anything is
    // refreshing (each ask answers when something it shows changed).
    let mut next = c.1.clone();
    for _ in 0..10 {
        if next["agents"][0].get("refreshing").is_none() {
            break;
        }
        let shown: Vec<String> = next["agents"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| format!("{}:{}", a["agent"].as_str().unwrap(), a["seq"]))
            .collect();
        let have = format!("{partial}&have={}", shown.join(","));
        next = request(&state, Method::GET, &have, None).await.1;
    }
    assert_eq!(next["agents"][0]["plugins"][0]["id"], "run-2@m", "{next}");
    assert!(next["agents"][0].get("refreshing").is_none(), "{next}");
    assert_eq!(list_runs(&root), 2, "three readers joined one probe");
}

/// A real change (an install, a trust write) drops the answers: nothing
/// from before it is served, stale or not.
#[tokio::test]
async fn invalidation_drops_the_stale_answer() {
    let state = test_state();
    let ws = make_workspace(&state, "probe-swr-invalidate").await;
    let root = root_of(&state, &ws);
    preset_agent(
        &state,
        AgentKind::Claude,
        Ok(counting_claude(&root, "0")),
        Some("test"),
    );
    assert_eq!(claude_rows(&state, &ws).await[0]["id"], "run-1@m");
    state
        .probes
        .age_for_tests(std::time::Duration::from_secs(120));
    state.probes.changed();
    assert_eq!(
        claude_rows(&state, &ws).await[0]["id"],
        "run-2@m",
        "the read after an install waits for the agent's new answer"
    );
}

/// The cached read (the rail's update mark) answers only what the daemon
/// holds: nothing starts — no probe, no flight, no gate — whether there is
/// no answer yet or a stale one.
#[tokio::test]
async fn the_cached_read_never_asks_an_agent() {
    let state = test_state();
    let ws = make_workspace(&state, "probe-cached").await;
    let root = root_of(&state, &ws);
    preset_agent(
        &state,
        AgentKind::Claude,
        Ok(counting_claude(&root, "0")),
        Some("test"),
    );
    let cached = format!("/api/v1/workspaces/{ws}/agent-plugins/cached");
    let no_flight = |state: &Arc<AppState>| state.probes.flights_for_tests() == 0;

    // Nothing cached: claude reads `pending`, with nothing asked. The whole
    // gate is held meanwhile: a read that took it would never answer.
    {
        let _all = state.probes.hold_gate_for_tests().await;
        let (status, body) = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            request(&state, Method::GET, &cached, None),
        )
        .await
        .expect("the cached read waited for the probe gate");
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["agents"][0]["agent"], "claude", "{body}");
        assert_eq!(body["agents"][0]["pending"], true, "{body}");
        assert_eq!(
            body["agents"][0]["plugins"],
            serde_json::json!([]),
            "{body}"
        );
        assert!(body["installs"].is_array(), "{body}");
    }
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(list_runs(&root), 0, "the cached read ran claude");
    assert!(no_flight(&state));

    // A real read caches an answer; the cached read serves it, even stale,
    // and starts no revalidation.
    assert_eq!(claude_rows(&state, &ws).await[0]["id"], "run-1@m");
    state
        .probes
        .age_for_tests(std::time::Duration::from_secs(120));
    let (status, body) = request(&state, Method::GET, &cached, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["agents"][0]["plugins"][0]["id"], "run-1@m", "{body}");
    assert!(body["agents"][0].get("pending").is_none(), "{body}");
    assert!(body["agents"][0].get("refreshing").is_none(), "{body}");
    assert!(no_flight(&state));
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(list_runs(&root), 1, "the cached read revalidated");

    // Bearer-authed like its sibling.
    let response = app(state.clone())
        .oneshot(Request::builder().uri(&cached).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

/// `partial=true` answers as agents finish: a slow agent is `pending` while
/// the others are shown, the next ask (naming what is shown) brings it, and
/// one naming everything is answered at once with nothing pending.
#[tokio::test]
async fn partial_answers_fill_in_as_agents_finish() {
    let state = test_state();
    let ws = make_workspace(&state, "probe-partial").await;
    let root = root_of(&state, &ws);
    preset_agent(
        &state,
        AgentKind::Claude,
        Ok(counting_claude(&root, "1")),
        Some("test"),
    );
    let cursor = fake_cli(
        &root,
        "cursor-agent",
        script("#!/bin/bash\nexit 0\n", "exit 0\n"),
    );
    preset_agent(&state, AgentKind::Cursor, Ok(cursor), Some("test"));
    let url = format!("/api/v1/workspaces/{ws}/agent-plugins?partial=true");
    let started = std::time::Instant::now();
    let (status, first) = request(&state, Method::GET, &url, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        started.elapsed() < std::time::Duration::from_millis(900),
        "the first answer did not wait for claude"
    );
    assert_eq!(first["agents"][0]["pending"], true, "{first}");
    assert!(
        first["agents"][0]["error"].is_null(),
        "a partial reader is not told to check again: {first}"
    );
    let mut answer = first;
    let mut asks = 0;
    while answer["agents"][0]["pending"] == true {
        asks += 1;
        assert!(asks < 10, "claude never landed: {answer}");
        let have: Vec<String> = answer["agents"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a.get("pending").is_none())
            .map(|a| format!("{}:{}", a["agent"].as_str().unwrap(), a["seq"]))
            .collect();
        let (_, next) = request(
            &state,
            Method::GET,
            &format!("{url}&have={}", have.join(",")),
            None,
        )
        .await;
        answer = next;
    }
    assert_eq!(
        answer["agents"][0]["plugins"][0]["id"], "run-1@m",
        "{answer}"
    );
    assert_eq!(answer["agents"][4]["agent"], "cursor");
    assert_eq!(answer["agents"][4]["available"], true);
    let have: Vec<String> = answer["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| format!("{}:{}", a["agent"].as_str().unwrap(), a["seq"]))
        .collect();
    let started = std::time::Instant::now();
    let (_, settled) = request(
        &state,
        Method::GET,
        &format!("{url}&have={}", have.join(",")),
        None,
    )
    .await;
    // Windows asks `plugin details` one CLI per id once the list lands, and
    // the stand-in is a Windows PowerShell start (over 0.5 s under load):
    // this ask may wait out that part, never another `plugin list` (which
    // `list_runs` below rules out).
    let at_once = std::time::Duration::from_millis(if cfg!(windows) { 2000 } else { 500 });
    assert!(started.elapsed() < at_once, "{:?}", started.elapsed());
    for agent in settled["agents"].as_array().unwrap() {
        assert!(
            agent.get("pending").is_none() && agent.get("refreshing").is_none(),
            "{settled}"
        );
    }
    assert_eq!(list_runs(&root), 1, "every ask joined one claude probe");
}

/// Claude's plugin rows once its answer is settled: partial asks naming
/// what was shown, each held by the daemon until an answer lands (its
/// `landed` notification), until claude is neither pending nor refreshing.
async fn settled_claude_rows(state: &Arc<AppState>, ws: &str) -> Vec<serde_json::Value> {
    let url = format!("/api/v1/workspaces/{ws}/agent-plugins?partial=true");
    let (_, mut body) = request(state, Method::GET, &url, None).await;
    for _ in 0..40 {
        let claude = &body["agents"][0];
        if claude.get("pending").is_none() && claude.get("refreshing").is_none() {
            return claude["plugins"].as_array().unwrap().clone();
        }
        let have: Vec<String> = body["agents"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a.get("pending").is_none())
            .map(|a| format!("{}:{}", a["agent"].as_str().unwrap(), a["seq"]))
            .collect();
        body = request(
            state,
            Method::GET,
            &format!("{url}&have={}", have.join(",")),
            None,
        )
        .await
        .1;
    }
    panic!("claude never settled: {body}");
}

/// A probe reuses its environment while the prelude is unchanged; saving an
/// edited prelude drops the answers, so the very next read asks again under
/// it — no re-check, no waiting out the freshness window.
#[tokio::test]
async fn a_prelude_change_reaches_the_next_probe() {
    let state = test_state();
    let ws = make_workspace(&state, "probe-env-reuse").await;
    let root = root_of(&state, &ws);
    let runs = root.join("prelude-runs");
    let prelude = |mark: &str| {
        serde_json::json!({"host": {"text": format!(
            "{}\n{}\n",
            export("PROBE_MARK", mark),
            count_run(&runs)
        )}})
    };
    put_environment(&state, prelude("one")).await;
    preset_agent(
        &state,
        AgentKind::Claude,
        Ok(counting_claude(&root, "0")),
        Some("test"),
    );
    let list_env = || std::fs::read_to_string(root.join("list-env")).unwrap();
    assert_eq!(claude_rows(&state, &ws).await[0]["id"], "run-1@m");
    assert_eq!(list_env(), "one\n");
    // Another probe under the same prelude: the capture is reused.
    state
        .probes
        .age_for_tests(std::time::Duration::from_secs(120));
    assert_eq!(settled_claude_rows(&state, &ws).await[0]["id"], "run-2@m");
    assert_eq!(
        prelude_runs(&root),
        1,
        "an unchanged prelude is not run again"
    );
    // An edit lands while the answer is still fresh: the next read waits
    // for the agent's answer under the edited prelude.
    put_environment(&state, prelude("two")).await;
    assert_eq!(claude_rows(&state, &ws).await[0]["id"], "run-3@m");
    assert_eq!(list_env(), "two\n");
    assert_eq!(prelude_runs(&root), 2, "the edited prelude ran once");
}

#[tokio::test]
async fn both_probes_get_the_workspace_prelude_and_cwd() {
    let state = test_state();
    let ws = make_workspace(&state, "probe-prelude-scopes").await;
    let root = root_of(&state, &ws);
    put_environment(
        &state,
        serde_json::json!({
            "host": {"text": export("PROBE_MARK", "host")},
            "workspaces": {ws.clone(): {"text": export("WS_MARK", "workspace")}},
        }),
    )
    .await;
    // Outside the workspace, so its cwd can't pass for the binary's folder.
    let bin_dir = root.join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let claude = fake_cli(
        &bin_dir,
        "claude",
        script(
            r#"#!/bin/bash
here=$PWD
cd -- "${0%/*}/.." || exit 1
case "$2" in
    list) printf '%s|%s|%s\n' "${PROBE_MARK:-}" "${WS_MARK:-}" "$here" > claude-env; printf '[]\n';;
esac
"#,
            r#"$here = (Get-Location).ProviderPath
if ($argv[1] -eq 'list') {
    [IO.File]::WriteAllText((Join-Path (Split-Path $PSScriptRoot) 'claude-env'), "$env:PROBE_MARK|$env:WS_MARK|$here`n")
    Say '[]'
}
"#,
        ),
    );
    // Just enough app-server: answer every request in order (ids 1, 2, …).
    let codex = fake_cli(
        &root,
        "codex",
        script(
            r#"#!/bin/bash
cd -- "${0%/*}" || exit 1
printf '%s|%s\n' "${PROBE_MARK:-}" "${WS_MARK:-}" > codex-env
n=0
while IFS= read -r line; do
    case "$line" in
        *'"id"'*) n=$((n + 1)); printf '{"id":%d,"result":{"data":[]}}\n' "$n";;
    esac
done
"#,
            r#"[IO.File]::WriteAllText((Join-Path $PSScriptRoot 'codex-env'), "$env:PROBE_MARK|$env:WS_MARK`n")
$n = 0
while ($null -ne ($line = [Console]::In.ReadLine())) {
    if ($line -like '*"id"*') { $n++; Say ('{"id":' + $n + ',"result":{"data":[]}}') }
}
"#,
        ),
    );
    preset_agent(&state, AgentKind::Claude, Ok(claude), Some("test"));
    preset_agent(&state, AgentKind::Codex, Ok(codex), Some("test"));

    let url = format!("/api/v1/workspaces/{ws}/agent-plugins");
    let (status, body) = request(&state, Method::GET, &url, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["agents"][1]["available"], true, "{body}");
    assert!(body["agents"][1]["error"].is_null(), "{body}");
    let read = |f: &str| std::fs::read_to_string(root.join(f)).unwrap();
    assert_eq!(read("codex-env"), "host|workspace\n");
    // claude's plugin list depends on its cwd (project and local scopes):
    // asked in the workspace, under the workspace's prelude too.
    let canonical = canonical(&root);
    assert_eq!(
        read("claude-env"),
        format!("host|workspace|{}\n", canonical.display()),
    );
}

#[tokio::test]
async fn new_agent_inventory_routes_preserve_identity_and_native_provenance() {
    let state = test_state();
    let ws = make_workspace(&state, "extensions-native").await;
    let root = root_of(&state, &ws);
    for kind in [AgentKind::Claude, AgentKind::Codex] {
        preset_agent(&state, kind, Err("not installed".into()), None);
    }
    let agy = fake_cli(
        &root,
        "agy",
        script(
            r##"#!/bin/bash
case "$1 $2" in
'-p /skills') printf '%s' '{"status":"SUCCESS","num_turns":0,"command":{"name":"skills","data":{"skills":[{"name":"native-review","path":"/fixture/skills/native-review/SKILL.md"}]}}}' ;;
'plugin list') printf '%s' '{"imports":[{"name":"native-kit"}]}' ;;
'mcp list') printf 'NAME TYPE STATUS COMMAND/URL\nnative-docs http disabled https://private.invalid/?token=secret\n' ;;
*) exit 1 ;;
esac
"##,
            r##"switch -Exact ("$($argv[0]) $($argv[1])") {
'-p /skills' { [Console]::Out.Write('{"status":"SUCCESS","num_turns":0,"command":{"name":"skills","data":{"skills":[{"name":"native-review","path":"/fixture/skills/native-review/SKILL.md"}]}}}') }
'plugin list' { [Console]::Out.Write('{"imports":[{"name":"native-kit"}]}') }
'mcp list' { [Console]::Out.Write("NAME TYPE STATUS COMMAND/URL`nnative-docs http disabled https://private.invalid/?token=secret`n") }
default { exit 1 }
}
"##,
        ),
    );
    let grok = fake_cli(
        &root,
        "grok",
        script(
            r##"#!/bin/bash
case "$1 $2" in
'inspect --json') printf '%s' '{"projectTrusted":false,"plugins":[{"name":"compatible-kit","path":"/home/test/.claude/plugins/kit","enabled":true}],"skills":[{"name":"native-review","source":{"type":"user","path":"/different/skills/review/SKILL.md"},"userInvocable":false}],"mcpServers":[{"name":"compatible-docs","vendor":"claude","target":"https://private.invalid/?token=secret"}]}' ;;
'mcp list') printf '[]' ;;
*) exit 1 ;;
esac
"##,
            r##"switch -Exact ("$($argv[0]) $($argv[1])") {
'inspect --json' { [Console]::Out.Write('{"projectTrusted":false,"plugins":[{"name":"compatible-kit","path":"/home/test/.claude/plugins/kit","enabled":true}],"skills":[{"name":"native-review","source":{"type":"user","path":"/different/skills/review/SKILL.md"},"userInvocable":false}],"mcpServers":[{"name":"compatible-docs","vendor":"claude","target":"https://private.invalid/?token=secret"}]}') }
'mcp list' { [Console]::Out.Write('[]') }
default { exit 1 }
}
"##,
        ),
    );
    preset_agent(&state, AgentKind::Antigravity, Ok(agy), Some("1.2.14"));
    preset_agent(&state, AgentKind::Grok, Ok(grok), Some("1.0.46"));
    let (status, plugins) = request(
        &state,
        Method::GET,
        &format!("/api/v1/workspaces/{ws}/agent-plugins"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let agents = plugins["agents"].as_array().unwrap();
    assert_eq!(agents.len(), 5);
    assert!(
        agents[2]["plugins"][0]["enabled"].is_null(),
        "installed is not proof of enabled"
    );
    // Cursor is a core agent of the report too; not installed here, it says
    // so without inventing an inventory.
    assert_eq!(agents[4]["agent"], "cursor");
    assert_eq!(agents[4]["available"], false);
    assert_eq!(agents[3]["plugins"][0]["origin"], "Claude compatibility");
    assert!(agents[3]["notice"].as_str().unwrap().contains("trust"));
    let (_, skills) = request(
        &state,
        Method::GET,
        &format!("/api/v1/workspaces/{ws}/skills"),
        None,
    )
    .await;
    let reviews: Vec<_> = skills["skills"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["name"] == "native-review")
        .collect();
    assert_eq!(
        reviews.len(),
        2,
        "different definitions cannot merge by name"
    );
    assert!(reviews
        .iter()
        .any(|s| s["agents"]["grok"]["invoke"].is_null()));
    let (_, connections) = request(
        &state,
        Method::GET,
        &format!("/api/v1/workspaces/{ws}/connections"),
        None,
    )
    .await;
    assert_eq!(
        connections["agents"][2]["connections"][0]["status"],
        "disabled"
    );
    assert_eq!(
        connections["agents"][3]["connections"][0]["source"],
        "Claude compatibility"
    );
    assert!(!connections.to_string().contains("private.invalid"));
    assert!(!connections.to_string().contains("secret"));
}

/// A failed `claude plugin list` (no plugin skills) and a codex that never
/// answered (no codex skills) are said in fixed words, never read as "no
/// skills" and never as the CLI's own stderr.
#[tokio::test]
async fn skills_say_which_agent_could_not_list() {
    let state = test_state();
    let ws = make_workspace(&state, "skills-probe-failures").await;
    let root = root_of(&state, &ws);
    for kind in [AgentKind::Antigravity, AgentKind::Grok, AgentKind::Cursor] {
        preset_agent(&state, kind, Err("not installed".into()), None);
    }
    let claude = fake_cli(
        &root,
        "claude",
        script(
            "#!/bin/bash\necho 'token=secret-stderr' >&2\nexit 1\n",
            "[Console]::Error.WriteLine('token=secret-stderr')\nexit 1\n",
        ),
    );
    let codex = fake_cli(&root, "codex", script("#!/bin/bash\nexit 3\n", "exit 3\n"));
    preset_agent(&state, AgentKind::Claude, Ok(claude), Some("test"));
    preset_agent(&state, AgentKind::Codex, Ok(codex), Some("test"));
    let url = format!("/api/v1/workspaces/{ws}/skills");
    let (status, body) = request(&state, Method::GET, &url, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let errors = body["errors"].as_array().unwrap();
    let said = |agent: &str| {
        errors
            .iter()
            .find(|e| e["agent"] == agent)
            .and_then(|e| e["message"].as_str())
            .unwrap_or_default()
            .to_string()
    };
    assert!(
        said("claude").contains("couldn't list its plugins"),
        "{body}"
    );
    assert!(said("codex").contains("couldn't list its skills"), "{body}");
    assert!(!body.to_string().contains("secret"), "{body}");
}

#[tokio::test]
async fn skill_retry_recovers_a_failed_version_check_without_prompting_unknown_builds() {
    let state = test_state();
    let ws = make_workspace(&state, "skills-version-retry").await;
    let root = root_of(&state, &ws);
    for kind in [AgentKind::Claude, AgentKind::Codex, AgentKind::Grok] {
        preset_agent(&state, kind, Err("not installed".into()), None);
    }
    // Windows: a batch file, as an npm-installed agent is. The version check
    // has 2 s (`launcher::VERSION_TIMEOUT`), which a Windows PowerShell
    // stand-in's start can exceed on a loaded host; cmd.exe starts at once.
    #[cfg(windows)]
    let agy = {
        let agy = root.join("agy.cmd");
        std::fs::write(
            &agy,
            "@echo off\r\n\
             if \"%~1\"==\"--version\" if \"%~2\"==\"\" goto version\r\n\
             if \"%~1 %~2\"==\"-p /skills\" goto skills\r\n\
             if \"%~1 %~2\"==\"plugin list\" goto plugins\r\n\
             exit /b 1\r\n\
             :version\r\necho 1.2.14\r\nexit /b 0\r\n\
             :skills\r\n\
             echo {\"status\":\"SUCCESS\",\"num_turns\":0,\"command\":{\"name\":\"skills\",\"data\":{\"skills\":[{\"name\":\"retry-probe\",\"path\":\"/fixture/SKILL.md\"}]}}}\r\n\
             exit /b 0\r\n\
             :plugins\r\necho {\"imports\":[]}\r\nexit /b 0\r\n",
        )
        .unwrap();
        agy
    };
    #[cfg(unix)]
    let agy = fake_cli(
        &root,
        "agy",
        r##"#!/bin/bash
case "$1 $2" in
'--version ') printf '1.2.14\n' ;;
'-p /skills') printf '%s' '{"status":"SUCCESS","num_turns":0,"command":{"name":"skills","data":{"skills":[{"name":"retry-probe","path":"/fixture/SKILL.md"}]}}}' ;;
'plugin list') printf '%s' '{"imports":[]}' ;;
*) exit 1 ;;
esac
"##,
    );
    preset_agent(&state, AgentKind::Antigravity, Ok(agy.clone()), None);
    let url = format!("/api/v1/workspaces/{ws}/skills");
    let (status, initial) = request(&state, Method::GET, &url, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!initial["skills"]
        .as_array()
        .unwrap()
        .iter()
        .any(|skill| skill["name"] == "retry-probe"));
    assert!(initial["errors"].to_string().contains("Try again"));
    let (status, retried) =
        request(&state, Method::GET, &format!("{url}?refresh=true"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        retried["skills"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == "retry-probe"),
        "{retried}"
    );
    let detection = lock(&state.agent_bins)
        .get(&AgentKind::Antigravity)
        .unwrap()
        .clone();
    assert_eq!(detection.path.unwrap(), agy);
    assert_eq!(detection.version.as_deref(), Some("1.2.14"));
}

/// Windows runs the action in a terminal too, through Windows PowerShell
/// (`actions::SCRIPT_PS`), which starts the agent with a command line Rust
/// quoted: the same arguments arrive.
#[tokio::test]
async fn native_extension_action_preserves_arguments_and_invalidates_inventory() {
    let state = test_state();
    let ws = make_workspace(&state, "extensions-actions").await;
    let root = root_of(&state, &ws);
    let bin = fake_cli(
        &root,
        "grok",
        script(
            "#!/bin/bash\nprintf '%s\\n' \"$@\" > \"$PWD/action-args\"\n",
            "[IO.File]::WriteAllText(\"$PWD\\action-args\", (-join ($argv | ForEach-Object { \"$_`n\" })))\n",
        ),
    );
    preset_agent(&state, AgentKind::Antigravity, Ok(bin), Some("1.0.46"));
    let route = format!("/api/v1/workspaces/{ws}/agent-extensions/action");
    let response = app(state.clone())
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(&route)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"agent":"agy","action":"install_plugin","target":"kit"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    for agent in ["extension.unknown", "gemini"] {
        let (status, _) = request(
            &state,
            Method::POST,
            &route,
            Some(serde_json::json!({"agent":agent,"action":"install_plugin","target":"kit"})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    let generation = state.probes.changed_epoch();
    let target = "/tmp/package with spaces; literal $(touch should-not-exist)";
    let (status, body) = request(
        &state,
        Method::POST,
        &route,
        Some(serde_json::json!({"agent":"agy","action":"install_plugin","target":target})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sid = body["session_id"].as_str().unwrap();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        if state.probes.changed_epoch() > generation {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "action did not invalidate discovery"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(
        std::fs::read_to_string(root.join("action-args")).unwrap(),
        format!("plugin\ninstall\n{target}\n")
    );
    assert!(!root.join("should-not-exist").exists());
    state.sessions.kill(sid).ok();
}

/// A re-check while a probe waits at the gate: the waiting probe stops when
/// it gets the gate (its answer could never land), so the CLI runs ONCE,
/// for the re-check, and the abandoned flight gives its gate slot back.
#[tokio::test]
async fn a_refresh_supersedes_a_queued_probe_without_running_it() {
    let state = test_state();
    let ws = make_workspace(&state, "probe-superseded").await;
    let root = root_of(&state, &ws);
    preset_agent(
        &state,
        AgentKind::Claude,
        Ok(counting_claude(&root, "0")),
        Some("test"),
    );
    let url = format!("/api/v1/workspaces/{ws}/agent-plugins?partial=true");
    let held = state.probes.hold_gate_for_tests().await;
    // Cold: claude's probe starts and queues behind the held gate.
    let (_, first) = request(&state, Method::GET, &url, None).await;
    assert_eq!(first["agents"][0]["pending"], true, "{first}");
    // The re-check (answered as the unavailable agents land again).
    let (status, _) = request(&state, Method::GET, &format!("{url}&refresh=true"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list_runs(&root), 0, "nothing ran while the gate was held");
    drop(held);
    let rows = settled_claude_rows(&state, &ws).await;
    assert_eq!(rows[0]["id"], "run-1@m");
    assert_eq!(
        list_runs(&root),
        1,
        "the superseded probe never ran its CLI"
    );
    // Both flights are over: every slot of the gate is free again.
    let free = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        state.probes.hold_gate_for_tests(),
    )
    .await;
    assert!(free.is_ok(), "a gate slot was never given back");
}

/// A sign-in's own checks read their probe's answer directly, never the
/// cache: a re-check or an install elsewhere (a generation bump) while one
/// waits at the gate must not stop it. Both the opening check and the
/// verify after the callback get the agent's real connections, and each
/// runs `mcp list` once.
#[tokio::test]
async fn a_refresh_never_stops_a_sign_ins_own_check() {
    let state = test_state();
    let ws = make_workspace(&state, "connection-login-refresh").await;
    let root = root_of(&state, &ws);
    let script = AUTH_CLI.replacen(
        AUTH_MCP_LIST,
        &format!("{AUTH_MCP_LIST}{COUNT_LIST_RUN}"),
        1,
    );
    assert_ne!(script, AUTH_CLI);
    let bin = fake_cli(&root, "codex", &script);
    preset_agent(&state, AgentKind::Codex, Ok(bin), Some("test"));
    let list_runs = || {
        std::fs::read_to_string(root.join("list-runs"))
            .unwrap_or_default()
            .lines()
            .count()
    };
    let bump = |state: &Arc<AppState>| {
        state.probes.refresh();
        state.probes.invalidate();
    };
    let url = format!("/api/v1/workspaces/{ws}/connections/login");

    // The opening check queues behind a held gate; the cache moves on.
    let held = state.probes.hold_gate_for_tests().await;
    let (status, job) = request(
        &state,
        Method::POST,
        &url,
        Some(serde_json::json!({"agent":"codex","name":"docs $(touch escaped)"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{job}");
    let attempt = format!("{url}/{}", job["id"].as_str().unwrap());
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    bump(&state);
    drop(held);
    auth_state(&state, &attempt, "awaiting_callback").await;
    assert_eq!(list_runs(), 1, "the opening check ran mcp list once");

    // The verify after the callback, the same way.
    let held = state.probes.hold_gate_for_tests().await;
    let (status, _) = request(
        &state,
        Method::POST,
        &format!("{attempt}/callback"),
        Some(serde_json::json!({"url":"http://localhost:4321/cb?code=c&state=s"})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    auth_state(&state, &attempt, "verifying").await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    bump(&state);
    drop(held);
    auth_state(&state, &attempt, "succeeded").await;
    assert_eq!(list_runs(), 2, "the verify ran mcp list once");
}
