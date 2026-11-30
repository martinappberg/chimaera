//! Workspace connector inventory and explicit MCP sign-in through the agents'
//! own CLIs. Account login belongs to a separate flow. Never return endpoints,
//! headers, environment values, credential files, or raw probe errors.
use super::*;
use axum::{
    extract::{Path as AxPath, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};

mod auth;
mod auth_pty;
pub(crate) use auth::{cancel, check, input, login, status, AuthState};

const MAX_ROWS: usize = 256;
const PROBE_BUDGET: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Connection {
    name: String,
    kind: String,
    status: String,
    source: String,
    login: bool,
    /// The CLI signs this server in only from its own terminal flow (Cursor's
    /// `mcp login <name>` has no no-browser mode): the UI offers a managed
    /// terminal (`login_connection`) instead of the in-app job.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    login_terminal: bool,
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 256 && !name.chars().any(char::is_control)
}

fn connection(name: &str, kind: &str, status: &str, login: bool) -> Connection {
    Connection {
        name: name.into(),
        kind: kind.into(),
        status: status.into(),
        login,
        source: if kind == "app" {
            "ChatGPT"
        } else if name.starts_with("plugin:") {
            "Agent plugin"
        } else {
            "MCP server"
        }
        .into(),
        login_terminal: false,
    }
}

/// One `claude mcp list` status, after its glyph: the phrase is matched by
/// its start, so a reason claude appends (`✘ Failed to connect — <why>`,
/// `⊘ Disabled for this project (re-enable via /mcp)`) and either cross
/// glyph read the same. Only the normalized word leaves; never the reason.
fn claude_status(state: &str) -> Option<&'static str> {
    let phrase = state
        .trim_start_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase();
    let starts = |p: &str| phrase.starts_with(p);
    Some(if starts("connected") {
        // 2.1.332 `! Connected · tools fetch failed`: up, but unusable.
        if phrase.contains("fail") {
            "failed"
        } else {
            "connected"
        }
    } else if starts("needs authentication") {
        "needs_auth"
    } else if starts("failed") || starts("connection error") || starts("connection closed") {
        "failed"
    } else if starts("disabled") {
        "disabled"
    } else if starts("pending approval") {
        "needs_approval"
    } else {
        return None;
    })
}

/// `claude mcp list` (2.1.332): `<name>: <command or url> - <glyph> <status>`
/// per server. The status is the first ` - ` remainder that reads as one, so
/// a reason with its own ` - ` can't move the split; a line with none is
/// still listed, as `unknown`.
fn claude_connections(output: &str) -> Result<Vec<Connection>, &'static str> {
    let mut rows = Vec::new();
    let empty = output.contains("No MCP servers configured");
    for line in output.lines() {
        let line = line.trim();
        let mut split = None;
        for (at, _) in line.match_indices(" - ") {
            let status = claude_status(&line[at + 3..]);
            if status.is_some() || split.is_none() {
                split = Some((&line[..at], status));
            }
            if status.is_some() {
                break;
            }
        }
        let Some((definition, status)) = split else {
            continue;
        };
        let Some((name, _)) = definition.split_once(": ") else {
            continue;
        };
        if !valid_name(name) {
            continue;
        }
        let status = status.unwrap_or("unknown");
        let mut row = connection(name, "mcp", status, status == "needs_auth");
        if name.starts_with("claude.ai ") {
            row.source = "claude.ai".into();
        }
        rows.push(row);
        if rows.len() > MAX_ROWS {
            return Err("Too many connections to list.");
        }
    }
    if rows.is_empty() && !empty {
        return Err(
            "Claude couldn't report its connections. Check again or use Claude's /mcp menu.",
        );
    }
    Ok(rows)
}

fn codex_connections(output: &str) -> Result<Vec<Connection>, &'static str> {
    let raw: Value =
        serde_json::from_str(output).map_err(|_| "Codex couldn't report its MCP servers.")?;
    let list = raw
        .as_array()
        .ok_or("Codex couldn't report its MCP servers.")?;
    if list.len() > MAX_ROWS {
        return Err("Too many connections to list.");
    }
    let mut rows = Vec::new();
    for row in list {
        let name = row["name"]
            .as_str()
            .filter(|s| valid_name(s))
            .ok_or("Codex returned an unrecognized connection.")?;
        let status = if row["enabled"] == false {
            "disabled"
        } else {
            match row["auth_status"].as_str() {
                Some("not_logged_in") => "needs_auth",
                Some("o_auth" | "oauth" | "bearer_token") => "authenticated",
                Some("unsupported") => "configured",
                _ => "unknown",
            }
        };
        rows.push(connection(name, "mcp", status, status == "needs_auth"));
    }
    Ok(rows)
}

fn agy_connections(output: &str) -> Result<Vec<Connection>, &'static str> {
    if output.trim() == "No MCP servers configured." {
        return Ok(vec![]);
    }
    if !output
        .lines()
        .next()
        .is_some_and(|s| s.starts_with("NAME") && s.contains("STATUS"))
    {
        return Err("Antigravity couldn't report its connections.");
    }
    let mut rows = Vec::new();
    for line in output.lines().skip(1).filter(|s| !s.trim().is_empty()) {
        let fields: Vec<&str> = line.split_whitespace().take(3).collect();
        if fields.len() != 3 || !valid_name(fields[0]) {
            return Err("Antigravity returned an unrecognized connection.");
        }
        let status = match fields[2] {
            "disabled" => "disabled",
            "enabled" => "configured",
            _ => "unknown",
        };
        rows.push(connection(fields[0], "mcp", status, false));
        if rows.len() > MAX_ROWS {
            return Err("Too many connections to list.");
        }
    }
    Ok(rows)
}

/// `cursor-agent mcp list` (2026.10.14): one `<id>: <status>` line per server
/// from `.cursor/mcp.json` and `~/.cursor/mcp.json`, the status one of
/// `ready`, `requires_authentication`, `loading`, `disabled`,
/// `not loaded (needs approval)` or `Error: <message>` (the message may run
/// on to further lines). The id is whatever precedes the last `: ` before a
/// known status, so an id with `:` or a space survives; a line that is none
/// of these (an update notice, an error's continuation) is skipped, never a
/// failed report. Only ids and normalized statuses leave here.
fn cursor_connections(output: &str) -> Result<Vec<Connection>, &'static str> {
    const STATUSES: [(&str, &str); 5] = [
        ("ready", "connected"),
        ("requires_authentication", "needs_auth"),
        ("loading", "configured"),
        ("disabled", "disabled"),
        ("not loaded (needs approval)", "needs_approval"),
    ];
    let text = crate::operation::strip_controls(output);
    let mut rows: Vec<Connection> = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if line.to_ascii_lowercase().starts_with("no mcp servers") {
            return Ok(vec![]);
        }
        let parsed = STATUSES
            .iter()
            .find_map(|(word, status)| {
                line.strip_suffix(word)
                    .and_then(|head| head.strip_suffix(": "))
                    .map(|name| (name, *status))
            })
            .or_else(|| {
                // `<id>: Error: <message>` — an OAuth or startup failure, not a
                // sign-in prompt, whatever the message says.
                line.split_once(": Error:")
                    .map(|(name, _)| (name, "failed"))
            });
        let Some((name, status)) = parsed else {
            continue;
        };
        let name = name.trim();
        if !valid_name(name) {
            continue;
        }
        let mut row = connection(name, "mcp", status, false);
        row.login_terminal = status == "needs_auth";
        rows.push(row);
        if rows.len() > MAX_ROWS {
            return Err("Too many connections to list.");
        }
    }
    Ok(rows)
}

fn grok_connections(output: &str) -> Result<Vec<Connection>, &'static str> {
    let raw: Value =
        serde_json::from_str(output).map_err(|_| "Grok couldn't report its connections.")?;
    let list = raw
        .as_array()
        .filter(|v| v.len() <= MAX_ROWS)
        .ok_or("Grok returned an unrecognized connection inventory.")?;
    list.iter()
        .map(|row| {
            let name = row["name"]
                .as_str()
                .filter(|s| valid_name(s))
                .ok_or("Grok returned an unrecognized connection.")?;
            Ok(connection(
                name,
                "mcp",
                if row["enabled"] == false {
                    "disabled"
                } else {
                    "configured"
                },
                false,
            ))
        })
        .collect()
}

fn hosted_connections(raw: &Value) -> Result<Vec<Connection>, &'static str> {
    let apps = raw["apps"]
        .as_array()
        .ok_or("Codex couldn't report its ChatGPT apps.")?;
    if apps.len() > MAX_ROWS {
        return Err("Too many ChatGPT apps to list.");
    }
    apps.iter()
        .map(|app| {
            let name = app["runtimeName"]
                .as_str()
                .or_else(|| app["id"].as_str())
                .filter(|s| valid_name(s))
                .ok_or("Codex returned an unrecognized ChatGPT app.")?;
            let status = if app["enabled"] == false {
                "disabled"
            } else if app["callable"] == true {
                "available"
            } else {
                "unavailable"
            };
            Ok(connection(name, "app", status, false))
        })
        .collect()
}

/// CLI listing can start MCP subprocesses. Its whole process group belongs to
/// this bounded probe, including on request cancellation or a timeout.
pub(super) async fn run_cli(
    launch: &probe_env::Launch,
    bin: &Path,
    args: &[&str],
    root: &Path,
) -> Result<String, ()> {
    let started = Instant::now();
    let mut cmd = launch.cli(bin, args, Some(root));
    cmd.stderr(Stdio::null()).process_group(0);
    let mut child = cmd.spawn().map_err(|_| ())?;
    let group = GroupKill(child.id().map(|pid| nix::unistd::Pid::from_raw(pid as i32)));
    let stdout = child.stdout.take().ok_or(())?;
    let work = async {
        let mut out = Vec::new();
        stdout
            .take(CLI_OUTPUT_CAP as u64 + 1)
            .read_to_end(&mut out)
            .await
            .map_err(|_| ())?;
        if out.len() > CLI_OUTPUT_CAP {
            return Err(());
        }
        if !child.wait().await.map_err(|_| ())?.success() {
            return Err(());
        }
        String::from_utf8(out).map_err(|_| ())
    };
    let result = tokio::time::timeout(CLI_TIMEOUT, work)
        .await
        .map_err(|_| ())
        .and_then(|r| r);
    drop(group);
    let _ = child.start_kill();
    let _ = child.wait().await;
    tracing::debug!(
        bin = %bin.file_name().unwrap_or_default().to_string_lossy(),
        step = %args.join(" "),
        ok = result.is_ok(),
        ms = started.elapsed().as_millis() as u64,
        "agent probe step"
    );
    result
}

/// One agent's connections in this workspace (cached by `answers.rs`).
pub(super) async fn probe(
    state: &Arc<AppState>,
    ws: &str,
    root: &Path,
    kind: AgentKind,
    land: &super::answers::Lander,
) -> Value {
    let agent = kind.as_str();
    let (bin, version, _usage) = match probe_bin(state, kind).await {
        Ok(found) => found,
        Err(_) => return json!({"agent":agent,"available":false,"connections":[]}),
    };
    // The budget is for the agent's own work, so it starts once the shared
    // gate is held; the route bounds the wait (`answers::settle`).
    let _permit = gate(state).await;
    if land.superseded() {
        return land.abandoned();
    }
    let work = async {
        let launch = probe_env::Launch::prepare(state, Some(ws), root).await;
        let args: &[&str] = if matches!(kind, AgentKind::Codex | AgentKind::Grok) {
            &["mcp", "list", "--json"]
        } else {
            &["mcp", "list"]
        };
        let listed = run_cli(&launch, &bin, args, root).await;
        let parsed = listed
            .map_err(|_| "Couldn't check connections. Try again.")
            .and_then(|out| match kind {
                AgentKind::Claude => claude_connections(&out),
                AgentKind::Codex => codex_connections(&out),
                AgentKind::Antigravity => agy_connections(&out),
                AgentKind::Grok => grok_connections(&out),
                AgentKind::Cursor => cursor_connections(&out),
                _ => Err("Connection discovery is unavailable for this agent."),
            });
        let (mut rows, mut errors) = match parsed {
            Ok(rows) => (rows, vec![]),
            Err(error) => (vec![], vec![error]),
        };
        // Older CLIs must never advertise a login command they don't support.
        let local_login =
            |r: &Connection| r.login && !(kind == AgentKind::Claude && r.source == "claude.ai");
        if land.superseded() {
            return land.abandoned();
        }
        if rows.iter().any(local_login) {
            let supported = run_cli(&launch, &bin, &["mcp", "login", "--help"], root)
                .await
                .is_ok_and(|help| help.contains("--no-browser"));
            for row in rows.iter_mut().filter(|r| local_login(r)) {
                row.login &= supported;
            }
        }
        if kind == AgentKind::Codex && !land.superseded() {
            let hosted = async {
                let mut rpc = CodexRpc::launch(&launch, &bin, root)
                    .await
                    .map_err(|_| ())?;
                let raw = rpc
                    .request("app/installed", json!({"forceRefresh":true}))
                    .await;
                rpc.close().await;
                hosted_connections(&raw.map_err(|_| ())?).map_err(|_| ())
            }
            .await;
            match hosted {
                Ok(apps) => rows.extend(apps),
                Err(()) => errors.push("Couldn't list ChatGPT apps with this Codex version or account. MCP servers are listed separately."),
            }
        }
        json!({"agent":agent,"available":true,"version":version,"connections":rows,"errors":errors})
    };
    tokio::time::timeout(PROBE_BUDGET, work).await.unwrap_or_else(|_| {
        json!({"agent":agent,"available":true,"connections":[],"errors":["Checking connections timed out. Try again."]})
    })
}

pub(crate) async fn list(
    State(state): State<Arc<AppState>>,
    AxPath(ws): AxPath<String>,
    Query(query): Query<ProbeQuery>,
) -> Response {
    let Some(root) = workspace_root(&state, &ws) else {
        return not_found();
    };
    if query.refresh {
        refresh_probes(&state).await;
    }
    // Each agent's answer is its own (`answers.rs`): served at once when the
    // daemon has one, asked of the agent (one probe, joined) when not.
    use super::answers::Part;
    const PLAN: [(AgentKind, &[Part]); 5] = [
        (AgentKind::Claude, &[Part::Connections(AgentKind::Claude)]),
        (AgentKind::Codex, &[Part::Connections(AgentKind::Codex)]),
        (
            AgentKind::Antigravity,
            &[Part::Connections(AgentKind::Antigravity)],
        ),
        (
            AgentKind::Grok,
            &[
                Part::Connections(AgentKind::Grok),
                Part::Inventory(AgentKind::Grok),
            ],
        ),
        (AgentKind::Cursor, &[Part::Connections(AgentKind::Cursor)]),
    ];
    let views = super::answers::settle(&state, &ws, &root, &PLAN, &query).await;
    let section = |i: usize| {
        let view = &views[i];
        let mut section = view.value(0).cloned().unwrap_or_else(|| {
            let mut pending = json!({"agent":view.kind.as_str(),
                "available":super::maybe_available(&state, view.kind),
                "connections":[],"errors":[]});
            if !query.partial {
                pending["errors"] = json!([super::still_answering(view.kind)]);
            }
            pending
        });
        view.mark(&mut section);
        section
    };
    let (claude, codex, mut agy, mut grok, mut cursor) =
        (section(0), section(1), section(2), section(3), section(4));
    let effective = views[3].value(1).cloned().unwrap_or(Value::Null);
    if cursor["available"] == true {
        cursor["notice"] = json!("Lists the MCP servers Cursor's CLI knows from .cursor/mcp.json and ~/.cursor/mcp.json. A server that needs a login signs in from a terminal on this host (cursor-agent mcp login), which waits for the browser's callback on this host: local workspaces only.");
    }
    agy["actions"] = json!(["manage_connections"]);
    agy["notice"] = json!("Lists connections managed by Antigravity's CLI. Project and plugin connections can also load when an agent starts. Manage sign-in in Antigravity.");
    grok["actions"] = json!(["manage_connections"]);
    if let Some(rows) = grok["connections"].as_array_mut() {
        for row in effective["connections"].as_array().into_iter().flatten() {
            if !rows.iter().any(|r| r["name"] == row["name"]) {
                rows.push(row.clone());
            }
        }
    }
    if let Some(error) = effective["error"].as_str() {
        if let Some(errors) = grok["errors"].as_array_mut() {
            errors.push(json!(error));
        }
    }
    Json(json!({"host":state.hostname,"agents":[claude,codex,agy,grok,cursor]})).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_provider_connections_are_whitelisted_and_not_assumed_authenticated() {
        let agy = agy_connections(
            "NAME TYPE STATUS COMMAND/URL\nprivate http disabled https://secret/?token=secret\n",
        )
        .unwrap();
        assert_eq!(agy[0].status, "disabled");
        let grok = grok_connections(
            r#"[{"name":"private","url":"https://secret","headers":{"Authorization":"secret"}}]"#,
        )
        .unwrap();
        assert_eq!(grok[0].status, "configured");
        assert!(!serde_json::to_string(&grok).unwrap().contains("secret"));
        assert!(!serde_json::to_string(&agy).unwrap().contains("secret"));
        assert!(agy_connections("unknown output").is_err());
    }

    #[test]
    fn cursor_connections_read_name_and_status_lines_and_offer_a_terminal_login() {
        // Cursor 2026.10.14's own words, an id with a colon and a space, a
        // multi-line Error, a stray update notice.
        let rows = cursor_connections(
            "A new version of Cursor Agent is available.
goldfish: ready
notes: requires_authentication
old: disabled
slow: loading
new: not loaded (needs approval)
my: odd server: ready
broken: Error: OAuth token exchange failed
  at https://secret.invalid/?token=secret
",
        )
        .unwrap();
        let by: std::collections::BTreeMap<_, _> =
            rows.iter().map(|r| (r.name.as_str(), r)).collect();
        assert_eq!(
            rows.len(),
            7,
            "the notice and the error's continuation are skipped"
        );
        assert_eq!(by["goldfish"].status, "connected");
        assert_eq!(by["notes"].status, "needs_auth");
        assert!(by["notes"].login_terminal && !by["notes"].login);
        assert!(!by["goldfish"].login_terminal);
        assert_eq!(by["old"].status, "disabled");
        assert_eq!(by["slow"].status, "configured");
        assert_eq!(by["new"].status, "needs_approval");
        assert!(
            !by["new"].login_terminal,
            "approval is granted in Cursor, not a login"
        );
        assert_eq!(by["my: odd server"].status, "connected");
        assert_eq!(
            by["broken"].status, "failed",
            "an OAuth error is not a sign-in prompt"
        );
        assert!(!by["broken"].login_terminal);
        assert!(cursor_connections("No MCP servers configured\n")
            .unwrap()
            .is_empty());
        assert!(cursor_connections("Starting login process...")
            .unwrap()
            .is_empty());
        let wire = serde_json::to_string(&rows).unwrap();
        assert!(!wire.contains("secret"));
        assert!(wire.contains("\"login_terminal\":true"));
        assert!(
            !wire.contains("\"login_terminal\":false"),
            "absent when false, additive"
        );
    }

    #[test]
    fn cli_reports_never_expose_endpoints_or_credentials() {
        let rows = claude_connections("Checking MCP server health...\nplugin:notes: https://example.test/?token=secret - ✔ Connected\nclaude.ai Drive: https://example.test - ⚠ Needs authentication\n").unwrap();
        let wire = serde_json::to_string(&rows).unwrap();
        assert!(!wire.contains("secret") && !wire.contains("https://"));
        assert_eq!(rows[0].name, "plugin:notes");
        assert_eq!(rows[1].source, "claude.ai");
        assert!(rows[1].login);
        assert!(
            claude_connections("docs: https://example.test - ! Needs authentication\n").unwrap()[0]
                .login
        );
        assert!(claude_connections("unrecognized version output").is_err());
        assert!(claude_connections(
            "No MCP servers configured. Use claude mcp add to add a server."
        )
        .unwrap()
        .is_empty());
        let rows = codex_connections(r#"[{"name":"private","enabled":true,"auth_status":"not_logged_in","transport":{"url":"https://example.test/?token=secret","env":{"KEY":"secret"}}},{"name":"off","enabled":false,"auth_status":"not_logged_in"},{"name":"local","enabled":true,"auth_status":"unsupported"}]"#).unwrap();
        assert!(!serde_json::to_string(&rows).unwrap().contains("secret"));
        assert!(rows[0].login);
        assert!(!rows[1].login);
        assert_eq!(rows[2].status, "configured");
        let codex_named_like_claude =
            codex_connections(r#"[{"name":"claude.ai Docs","auth_status":"not_logged_in"}]"#)
                .unwrap();
        assert_eq!(codex_named_like_claude[0].source, "MCP server");
    }

    /// claude 2.1.332's own words (a throwaway config: a project-disabled
    /// stdio server, a refused HTTP one, an unapproved `.mcp.json` one), plus
    /// the other phrasings its binary carries.
    #[test]
    fn claude_statuses_read_past_the_glyph_and_the_reason() {
        let out = "Checking MCP server health\u{2026}\n\n\
broken: /nonexistent/bin  - \u{2298} Disabled for this project (re-enable via /mcp)\n\
remote: https://example.test/mcp?token=secret (HTTP) - \u{2718} Failed to connect \u{2014} ECONNREFUSED: Unable to connect - secret\n\
projsrv: /nonexistent/x  - \u{23f8} Pending approval (run `claude` to approve)\n\
tools: /bin/tools - ! Connected \u{00b7} tools fetch failed\n\
dropped: https://example.test - \u{2718} Connection error\n\
old: /bin/old - \u{2717} Failed to connect\n\
ok: /bin/a - b - \u{2714} Connected\n\
odd: /bin/odd - something new\n";
        let rows = claude_connections(out).unwrap();
        let by: std::collections::BTreeMap<_, _> = rows
            .iter()
            .map(|r| (r.name.as_str(), r.status.as_str()))
            .collect();
        assert_eq!(by["broken"], "disabled");
        assert_eq!(by["remote"], "failed");
        assert_eq!(by["projsrv"], "needs_approval");
        assert_eq!(by["tools"], "failed");
        assert_eq!(by["dropped"], "failed");
        assert_eq!(by["old"], "failed");
        assert_eq!(by["ok"], "connected", "a ` - ` in the command");
        assert_eq!(by["odd"], "unknown");
        assert!(rows.iter().all(|r| !r.login));
        let wire = serde_json::to_string(&rows).unwrap();
        assert!(!wire.contains("secret") && !wire.contains("ECONNREFUSED"));
    }

    #[test]
    fn hosted_apps_keep_policy_separate_from_authentication() {
        let rows = hosted_connections(&json!({"apps":[{"id":"one","runtimeName":"Docs","enabled":true,"callable":true},{"id":"two","enabled":true,"callable":false},{"id":"three","enabled":false,"callable":false}]})).unwrap();
        assert_eq!(
            rows.iter().map(|r| r.status.as_str()).collect::<Vec<_>>(),
            vec!["available", "unavailable", "disabled"]
        );
        assert!(rows.iter().all(|r| !r.login));
        assert!(hosted_connections(&json!({})).is_err());
    }

    #[tokio::test]
    async fn rpc_frames_are_capped_before_allocation() {
        let huge = vec![b'x'; RPC_LINE_CAP + 1];
        assert!(read_rpc_line(&mut huge.as_slice()).await.is_err());
        let mut two = b"{}\n[]\n".as_slice();
        assert_eq!(read_rpc_line(&mut two).await.unwrap().unwrap(), b"{}\n");
        assert_eq!(read_rpc_line(&mut two).await.unwrap().unwrap(), b"[]\n");
    }
}
