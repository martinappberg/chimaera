//! Live protocol smoke tests against the REAL installed `claude` and `codex`
//! binaries. They spend a few cents of real usage and need network + auth, so
//! they are `#[ignore]`d in CI; run them with `just chat-smoke` whenever the
//! protocol clients change or the CLIs update.
//!
//! These tests ARE the compatibility contract: if one fails after a CLI
//! update, the wire format drifted and `claude.rs` / `codex.rs` (and their
//! `TESTED_*_VERSION` pins) need re-verification.
#![allow(
    clippy::disallowed_methods,
    reason = "integration tests spawn under the test runner's console"
)]

use std::time::Duration;

use serde_json::{json, Value};

use chimaera_agent::claude::{chat_args, ClaudeAdapter, ClaudeChat, PermissionDecision};
use chimaera_agent::codex::CodexChat;
use chimaera_agent::driver::SpawnSpec;
use chimaera_agent::model::{AgentCommand, AgentEvent, ContentBlock, UserMessageState};
use chimaera_agent::{ChatManager, EventHook, ExitHook};

const HANDSHAKE: Duration = Duration::from_secs(20);
const TURN: Duration = Duration::from_secs(120);
/// Cheapest real model; keeps a full smoke run in single-digit cents.
const CLAUDE_TEST_MODEL: &str = "haiku";

/// A smoke test's folder, removed when the test ends (a `tempfile` guard
/// swallows a removal an agent process still blocks, and leaves the folder).
struct TmpDir(std::path::PathBuf);

impl TmpDir {
    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

fn tmpdir() -> TmpDir {
    let path = chimaera_core::test_support::temp_path(format!(
        "chimaera-chat-smoke-{}",
        &chimaera_core::generate_token()[..8]
    ));
    std::fs::create_dir_all(&path).expect("create tempdir");
    TmpDir(path)
}

/// A shell command that idles `secs` seconds without being a bare `sleep`,
/// which Claude's Bash tool refuses in the foreground (PROTOCOL.md Pass 49).
/// Unix: python3, present on every macOS and Linux dev machine. Windows has
/// no python3 (at most the Store alias, which exits 49 at once), but Node is
/// a repo prerequisite; Claude Code's Bash tool there is Git Bash, so the
/// single quotes hold (Pass 75).
fn sleeper(secs: u32) -> String {
    if cfg!(windows) {
        format!("node -e 'setTimeout(()=>{{}},{})'", secs * 1000)
    } else {
        format!("python3 -c 'import time; time.sleep({secs})'")
    }
}

/// A hook `command` that appends its stdin JSON to `log` as one line.
/// Windows: a Node script written beside `log`, run as `node "<path>"`, a
/// string that parses alike in Git Bash, `cmd.exe` and PowerShell.
fn append_stdin_to(log: &std::path::Path) -> String {
    if cfg!(windows) {
        let script = log.with_extension("js");
        let target = serde_json::to_string(&log.display().to_string()).expect("json string");
        std::fs::write(
            &script,
            format!(
                "const fs = require('fs'); let s = ''; process.stdin.setEncoding('utf8'); \
                 process.stdin.on('data', d => s += d); process.stdin.on('end', () => \
                 fs.appendFileSync({target}, JSON.stringify(JSON.parse(s)) + '\\n'));\n"
            ),
        )
        .expect("write the hook script");
        format!(
            "node \"{}\"",
            script.display().to_string().replace('\\', "/")
        )
    } else {
        format!(
            "python3 -c \"import sys,json; open('{}','a').write(json.dumps(json.load(sys.stdin))+'\\n')\"",
            log.display()
        )
    }
}

/// One process of a background command (see [`command_processes`]).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Proc {
    pid: u32,
    /// Creation time (FILETIME), so a recycled pid never counts as the same
    /// process.
    #[cfg(windows)]
    start: u64,
    name: String,
    /// The parent's name; empty on Unix.
    parent: String,
}

/// The processes running a background command started as `marker`.
///
/// Unix: every process whose whole command line is `marker` (pgrep).
/// Windows: Claude Code runs a Bash-tool command inside Git Bash as
/// `bash.exe -c "… eval '<command>' …"`. The `sleep.exe` that shell starts
/// reads `"…\sleep.exe" N` (or nothing) as its command line, and its
/// Windows parent (the shell's forked child) has already exited, so only the
/// MSYS process table links it to the shell. So: every process whose command
/// line contains `marker`, with all of its descendants by Windows parent and
/// by MSYS parent (Pass 75).
async fn command_processes(marker: &str) -> Vec<Proc> {
    #[cfg(windows)]
    {
        let table = process_table().await;
        let name_of = |pid: u32, born_before: u64| {
            table
                .iter()
                .find(|p| p.pid == pid && p.start <= born_before)
                .map_or_else(|| "?".to_string(), |p| p.name.clone())
        };
        let mut tree: Vec<Proc> = Vec::new();
        let add = |tree: &mut Vec<Proc>, p: &WinProc, parent: String| {
            if !tree.iter().any(|t| t.pid == p.pid) {
                tree.push(Proc {
                    pid: p.pid,
                    start: p.start,
                    name: p.name.clone(),
                    parent,
                });
            }
        };
        for p in table.iter().filter(|p| p.cmd.contains(marker)) {
            add(&mut tree, p, name_of(p.ppid, p.start));
        }
        // Git's own `ps` lists the MSYS processes: msys pid, msys parent,
        // Windows pid.
        let msys = match table
            .iter()
            .filter(|p| tree.iter().any(|t| t.pid == p.pid))
            .filter_map(|p| Some(p.path.strip_suffix("bash.exe")?.to_string() + "ps.exe"))
            .find(|ps| std::path::Path::new(ps).is_file())
        {
            Some(ps) => msys_table(&ps).await,
            None => Vec::new(),
        };
        loop {
            let before = tree.len();
            for p in &table {
                if tree.iter().any(|t| t.pid == p.ppid && t.start <= p.start) {
                    add(&mut tree, p, name_of(p.ppid, p.start));
                }
            }
            for &(_, msys_ppid, winpid) in &msys {
                let Some(&(_, _, parent_winpid)) =
                    msys.iter().find(|(pid, _, _)| *pid == msys_ppid)
                else {
                    continue;
                };
                if !tree.iter().any(|t| t.pid == parent_winpid) {
                    continue;
                }
                if let Some(p) = table.iter().find(|p| p.pid == winpid) {
                    add(
                        &mut tree,
                        p,
                        format!("{} (msys)", name_of(parent_winpid, u64::MAX)),
                    );
                }
            }
            if tree.len() == before {
                break;
            }
        }
        tree
    }
    #[cfg(not(windows))]
    {
        let out = tokio::process::Command::new("pgrep")
            .args(["-f", &format!("^{marker}$")])
            .output()
            .await
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        out.split_whitespace()
            .filter_map(|pid| pid.parse().ok())
            .map(|pid| Proc {
                pid,
                name: marker.to_string(),
                parent: String::new(),
            })
            .collect()
    }
}

/// Which of `seen` (from [`command_processes`]) still run. Unix asks pgrep
/// again; Windows looks each one up by pid and creation time, since a
/// `sleep.exe` orphaned by its shell no longer descends from the marker.
async fn still_running(marker: &str, seen: &[Proc]) -> Vec<Proc> {
    #[cfg(windows)]
    {
        let _ = marker;
        let table = process_table().await;
        seen.iter()
            .filter(|s| table.iter().any(|p| p.pid == s.pid && p.start == s.start))
            .cloned()
            .collect()
    }
    #[cfg(not(windows))]
    {
        let _ = seen;
        command_processes(marker).await
    }
}

#[cfg(windows)]
struct WinProc {
    pid: u32,
    ppid: u32,
    start: u64,
    name: String,
    path: String,
    cmd: String,
}

/// The MSYS process table from Git's `ps -e`: (msys pid, msys parent,
/// Windows pid) per row. A row may lead with a status letter.
#[cfg(windows)]
async fn msys_table(ps: &str) -> Vec<(u32, u32, u32)> {
    let Ok(out) = tokio::process::Command::new(ps)
        .arg("-e")
        .stdin(std::process::Stdio::null())
        .output()
        .await
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let mut cols = line
                .trim_start_matches(|c: char| !c.is_ascii_digit())
                .split_whitespace()
                .map(str::parse::<u32>);
            let pid = cols.next()?.ok()?;
            let ppid = cols.next()?.ok()?;
            let _pgid = cols.next()?.ok()?;
            let winpid = cols.next()?.ok()?;
            Some((pid, ppid, winpid))
        })
        .collect()
}

/// Every process on the machine, from `Win32_Process`. The query's own
/// command line carries no marker, so it never finds itself.
#[cfg(windows)]
async fn process_table() -> Vec<WinProc> {
    const QUERY: &str = "[Console]::OutputEncoding = [Text.Encoding]::UTF8; \
        Get-CimInstance Win32_Process | ForEach-Object { [pscustomobject]@{ \
        pid = $_.ProcessId; ppid = $_.ParentProcessId; name = $_.Name; \
        start = $(if ($_.CreationDate) { $_.CreationDate.ToFileTimeUtc() } else { 0 }); \
        path = [string]$_.ExecutablePath; cmd = [string]$_.CommandLine } } | ConvertTo-Json -Compress";
    let out = tokio::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", QUERY])
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .expect("query the process table");
    // Windows PowerShell's UTF-8 console encoding writes a BOM first.
    let body = out
        .stdout
        .strip_prefix(b"\xEF\xBB\xBF")
        .unwrap_or(&out.stdout);
    let rows: Vec<Value> = serde_json::from_slice(body).expect("the process table is a JSON array");
    rows.iter()
        .map(|r| WinProc {
            pid: r["pid"].as_u64().unwrap_or(0) as u32,
            ppid: r["ppid"].as_u64().unwrap_or(0) as u32,
            start: r["start"].as_u64().unwrap_or(0),
            name: r["name"].as_str().unwrap_or_default().to_string(),
            path: r["path"].as_str().unwrap_or_default().to_string(),
            cmd: r["cmd"].as_str().unwrap_or_default().to_string(),
        })
        .collect()
}

fn spawn_claude(cwd: &std::path::Path, extra_args: &[String]) -> ClaudeChat {
    ClaudeChat::spawn("claude", cwd, Some(CLAUDE_TEST_MODEL), None, extra_args)
        .expect("spawn claude")
}

/// Drive frames until a `result` message; returns (init, result, saw_stream_event).
async fn run_turn_to_result(chat: &mut ClaudeChat) -> (Value, Value, bool) {
    let mut init = Value::Null;
    let mut saw_stream_event = false;
    loop {
        let frame = chat
            .recv(TURN)
            .await
            .expect("recv frame")
            .expect("claude exited before result");
        match frame["type"].as_str() {
            Some("system") if frame["subtype"] == "init" => init = frame,
            Some("stream_event") => saw_stream_event = true,
            Some("result") => return (init, frame, saw_stream_event),
            _ => {}
        }
    }
}

#[tokio::test]
#[ignore = "live: spawns real claude, needs auth"]
async fn claude_handshake_answers_before_any_turn() {
    let dir = tmpdir();
    // Portable branches use this file-backed system initialization so opening
    // one cannot manufacture a user message. Pin the real CLI's acceptance of
    // the flag on the no-turn handshake test (no billing).
    let context = dir.path().join("fork-context.txt");
    std::fs::write(&context, "Historical branch context; wait for the user.")
        .expect("write fork context");
    let mut chat = spawn_claude(
        dir.path(),
        &[
            "--append-system-prompt-file".into(),
            context.to_string_lossy().into_owned(),
        ],
    );

    let init = chat.initialize(HANDSHAKE).await.expect("initialize");
    let commands = init["commands"]
        .as_array()
        .expect("initialize response carries slash-command catalog");
    assert!(!commands.is_empty(), "expected at least one slash command");
    assert!(
        commands.iter().all(|c| c["name"].is_string()),
        "each command has a name"
    );
    // The account model catalog rides the same response: `value` ids for
    // set_model plus per-model effort levels (the /model + /effort menus).
    let models = init["models"]
        .as_array()
        .expect("initialize response carries the model catalog");
    assert!(!models.is_empty(), "expected at least one model");
    assert!(
        models.iter().all(|m| m["value"].is_string()),
        "each model has a picker value"
    );
    assert!(
        models.iter().any(|m| m["supportedEffortLevels"].is_array()),
        "at least one model reports effort levels"
    );

    chat.shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");
}

#[tokio::test]
#[ignore = "live: spawns real claude, needs auth, bills one tiny turn"]
async fn claude_echo_turn_streams_deltas_and_reports_cost() {
    let dir = tmpdir();
    let mut chat = spawn_claude(dir.path(), &[]);
    chat.initialize(HANDSHAKE).await.expect("initialize");

    chat.send_user_text("Reply with exactly: ok")
        .await
        .expect("send");
    let (init, result, saw_stream_event) = run_turn_to_result(&mut chat).await;

    let session_id = init["session_id"].as_str().expect("init.session_id");
    assert!(!session_id.is_empty());
    assert!(
        init["slash_commands"].is_array(),
        "init carries slash_commands"
    );
    assert!(saw_stream_event, "--include-partial-messages deltas flowed");
    assert_eq!(result["subtype"], "success");
    assert_eq!(result["session_id"], json!(session_id));
    assert!(
        result["total_cost_usd"].as_f64().unwrap_or(0.0) > 0.0,
        "result reports real cost"
    );

    // 2.1.207+ MAY follow the result with a `post_turn_summary` status line
    // (the SessionStatus event's wire source). Live it fires on
    // workflow-lifecycle turns, NOT on a bare echo turn (verified against
    // 2.1.211, 2026-07-16) — so listen briefly and pin the shape only if
    // one shows up; its absence here is the expected outcome.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            println!("post_turn_summary: not emitted after a bare echo turn (expected)");
            break;
        }
        match chat.recv(left).await {
            Ok(Some(frame))
                if frame["type"] == "system" && frame["subtype"] == "post_turn_summary" =>
            {
                let detail = frame["status_detail"]
                    .as_str()
                    .expect("status_detail is a string");
                assert!(!detail.is_empty(), "status_detail carries a line");
                println!(
                    "post_turn_summary: category={} needs_action={} detail={detail:?}",
                    frame["status_category"], frame["needs_action"]
                );
                break;
            }
            Ok(Some(_)) => continue,
            Ok(None) => panic!("claude exited right after the result"),
            Err(_) => {
                println!("post_turn_summary: not emitted after a bare echo turn (expected)");
                break;
            }
        }
    }

    chat.shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");
}

#[tokio::test]
#[ignore = "live: spawns real claude, needs auth, bills one tiny turn + compaction"]
async fn claude_manual_compaction_emits_status_lifecycle() {
    let dir = tmpdir();
    let mut chat = spawn_claude(dir.path(), &[]);
    chat.initialize(HANDSHAKE).await.expect("initialize");

    chat.send_user_text("Reply with exactly: ok")
        .await
        .expect("send seed turn");
    let _ = run_turn_to_result(&mut chat).await;

    chat.send_user_text("/compact").await.expect("send compact");
    let mut saw_start = false;
    let mut saw_result = false;
    let mut boundary_trigger = Value::Null;
    loop {
        let frame = chat
            .recv(TURN)
            .await
            .expect("recv")
            .expect("claude exited during compaction");
        if frame["type"] == "system" && frame["subtype"] == "status" {
            if frame["status"] == "compacting" {
                saw_start = true;
            }
            if frame["compact_result"].is_string() {
                saw_result = true;
                assert!(frame["status"].is_null());
                if frame["compact_result"] == "failed" {
                    assert!(frame["compact_error"].is_string());
                }
            }
        }
        if frame["type"] == "system" && frame["subtype"] == "compact_boundary" {
            boundary_trigger = frame["compact_metadata"]["trigger"].clone();
            assert!(frame["compact_metadata"]["pre_tokens"].is_u64());
        }
        if frame["type"] == "result" {
            break;
        }
    }
    assert!(saw_start, "manual compaction announces status=compacting");
    assert!(saw_result, "manual compaction settles with compact_result");
    // The boundary names who asked; the transcript's line depends on it
    // (PROTOCOL.md Pass 50).
    assert_eq!(boundary_trigger, json!("manual"));

    chat.shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");
}

#[tokio::test]
#[ignore = "live: spawns real claude twice, needs auth, bills two tiny turns"]
async fn claude_permission_roundtrip_allow_then_deny() {
    // Allow: the tool must actually run (file appears on disk).
    let allow_dir = tmpdir();
    let mut chat = spawn_claude(allow_dir.path(), &[]);
    chat.initialize(HANDSHAKE).await.expect("initialize");
    chat.send_user_text(
        "Create a file named probe.txt containing exactly hello, using the Bash tool.",
    )
    .await
    .expect("send");

    let mut permission_seen = false;
    loop {
        let frame = chat
            .recv(TURN)
            .await
            .expect("recv")
            .expect("claude exited before result");
        if frame["type"] == "control_request" && frame["request"]["subtype"] == "can_use_tool" {
            permission_seen = true;
            assert!(
                frame["request"]["tool_use_id"].is_string(),
                "can_use_tool carries tool_use_id (anchors the UI card)"
            );
            let input = frame["request"]["input"].clone();
            chat.respond_permission(
                &frame["request_id"],
                PermissionDecision::Allow {
                    updated_input: input,
                },
            )
            .await
            .expect("respond allow");
        } else if frame["type"] == "result" {
            break;
        }
    }
    assert!(permission_seen, "a can_use_tool request was routed to us");
    assert!(
        allow_dir.path().join("probe.txt").exists(),
        "allowed tool actually ran"
    );
    chat.shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");

    // Deny: the tool result must be an error and the file must NOT exist.
    let deny_dir = tmpdir();
    let mut chat = spawn_claude(deny_dir.path(), &[]);
    chat.initialize(HANDSHAKE).await.expect("initialize");
    chat.send_user_text(
        "Create a file named probe.txt containing exactly hello, using the Bash tool.",
    )
    .await
    .expect("send");

    let mut denied_tool_result = false;
    loop {
        let frame = chat
            .recv(TURN)
            .await
            .expect("recv")
            .expect("claude exited before result");
        if frame["type"] == "control_request" && frame["request"]["subtype"] == "can_use_tool" {
            // Deny every attempt — the model may retry with another tool.
            chat.respond_permission(
                &frame["request_id"],
                PermissionDecision::Deny {
                    message: "User rejected this action".into(),
                    interrupt: true,
                },
            )
            .await
            .expect("respond deny");
        } else if frame["type"] == "user" {
            if let Some(blocks) = frame["message"]["content"].as_array() {
                for block in blocks {
                    if block["type"] == "tool_result" && block["is_error"] == json!(true) {
                        denied_tool_result = true;
                    }
                }
            }
        } else if frame["type"] == "result" {
            break;
        }
    }
    assert!(
        denied_tool_result,
        "denial surfaced as an error tool_result"
    );
    assert!(
        !deny_dir.path().join("probe.txt").exists(),
        "denied tool must not run"
    );
    chat.shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");
}

/// The background-task lanes (chimaera's background tray rides these): a
/// backgrounded Bash emits `task_started {task_type:"local_bash",
/// tool_use_id}` + `background_tasks_changed` (the running set) during the
/// turn, and settles OUTSIDE any turn with a set-emptying
/// `background_tasks_changed` plus a `task_notification {status, summary,
/// output_file}` verdict — the frames the driver's departed buffer exists
/// for. Order within the settle is deliberately not pinned here (chimaera
/// tolerates either); presence and shape are the contract.
#[tokio::test]
#[ignore = "live: spawns real claude, needs auth, bills one tiny turn + a 5s background sleep"]
async fn claude_background_task_lanes_start_and_settle() {
    let dir = tmpdir();
    let mut chat = spawn_claude(dir.path(), &[]);
    chat.initialize(HANDSHAKE).await.expect("initialize");
    chat.send_user_text(
        "Run `sleep 5 && echo done` as a BACKGROUND Bash task (run_in_background: true). \
         Confirm it started; do not wait for it or poll it.",
    )
    .await
    .expect("send");

    // Drive the turn: allow the (possibly auto-allowed) Bash call, collect
    // the start-side background frames.
    //
    // The settle frames are collected HERE too, not only in the second loop:
    // a 5s task can finish before the turn's `result` lands (turn length
    // varies with the model's thinking), and frames this loop discarded were
    // then waited for forever. Presence is the contract, not which side of
    // the result they fall on.
    let mut started = Value::Null;
    let mut changed_with_task = false;
    // Every notification seen, not just the last: a second lane's verdict
    // would otherwise clobber the one we're waiting for, and the id check
    // below would then send us back to a 60s wait for a frame already gone.
    let mut notifications: Vec<Value> = Vec::new();
    let mut emptied = false;
    loop {
        let frame = chat
            .recv(TURN)
            .await
            .expect("recv")
            .expect("claude exited before result");
        if frame["type"] == "control_request" && frame["request"]["subtype"] == "can_use_tool" {
            let input = frame["request"]["input"].clone();
            chat.respond_permission(
                &frame["request_id"],
                PermissionDecision::Allow {
                    updated_input: input,
                },
            )
            .await
            .expect("respond allow");
        } else if frame["type"] == "system" && frame["subtype"] == "task_started" {
            started = frame;
        } else if frame["type"] == "system" && frame["subtype"] == "background_tasks_changed" {
            let tasks = frame["tasks"].as_array();
            changed_with_task |= tasks.is_some_and(|t| !t.is_empty());
            // Only counts as the SETTLE emptying once the task was listed.
            emptied |= changed_with_task && tasks.is_some_and(|t| t.is_empty());
        } else if frame["type"] == "system" && frame["subtype"] == "task_notification" {
            notifications.push(frame);
        } else if frame["type"] == "result" {
            break;
        }
    }
    assert_eq!(
        started["task_type"],
        json!("local_bash"),
        "backgrounded bash rides task_started with task_type local_bash"
    );
    assert!(
        started["tool_use_id"].is_string(),
        "task_started binds to the spawning tool_use"
    );
    assert!(
        changed_with_task,
        "background_tasks_changed carried the running set"
    );
    let task_id = started["task_id"].as_str().expect("task_id").to_string();

    // Whatever the turn didn't already carry settles outside it (~5s): the
    // verdict notification plus the set-emptying level-set.
    let mut notification = notifications
        .into_iter()
        .find(|f| f["task_id"].as_str() == Some(task_id.as_str()))
        .unwrap_or(Value::Null);
    while notification.is_null() || !emptied {
        let frame = chat
            .recv(Duration::from_secs(60))
            .await
            .expect("recv")
            .expect("claude exited before the background settle");
        if frame["type"] == "system"
            && frame["subtype"] == "task_notification"
            && frame["task_id"].as_str() == Some(task_id.as_str())
        {
            notification = frame;
        } else if frame["type"] == "system" && frame["subtype"] == "background_tasks_changed" {
            emptied |= frame["tasks"].as_array().is_some_and(|t| t.is_empty());
        }
    }
    assert_eq!(notification["status"], json!("completed"));
    assert!(
        notification["summary"]
            .as_str()
            .is_some_and(|s| s.contains("completed")),
        "the close carries the human summary"
    );
    assert!(
        notification["output_file"].is_string(),
        "the close names the output file"
    );

    chat.shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");
}

/// The counter-case that the background tray's whole membership rule rests
/// on: a long-running **foreground** Bash also emits `task_started
/// {task_type:"local_bash", tool_use_id}` — identical in shape to the
/// backgrounded one above — but is NEVER announced in a
/// `background_tasks_changed` set. So `task_started` cannot classify a lane,
/// and only the set change may admit a task to the tray (PROTOCOL.md Pass
/// 23). While the driver adopted from `task_started`, every slow foreground
/// command showed up as "background task running".
///
/// The command is compute-bound rather than a `sleep` so it is unambiguously
/// foreground work, and long enough that the CLI bothers to track it (a fast
/// command emits no `task_started` at all).
#[tokio::test]
#[ignore = "live: spawns real claude, needs auth, bills one tiny turn + a ~20s foreground command"]
async fn claude_foreground_bash_never_enters_the_background_set() {
    let dir = tmpdir();
    let mut chat = spawn_claude(dir.path(), &[]);
    chat.initialize(HANDSHAKE).await.expect("initialize");
    chat.send_user_text(
        "Run this with the Bash tool in the FOREGROUND (do NOT set run_in_background), \
         it is compute-bound and takes ~20s: awk 'BEGIN{for(i=0;i<400000000;i++)s+=i; print s}' \
         Then reply with just OK.",
    )
    .await
    .expect("send");

    let mut started = Value::Null;
    let mut announced_any = false;
    loop {
        let frame = chat
            .recv(Duration::from_secs(120))
            .await
            .expect("recv")
            .expect("claude exited before result");
        if frame["type"] == "control_request" && frame["request"]["subtype"] == "can_use_tool" {
            let input = frame["request"]["input"].clone();
            chat.respond_permission(
                &frame["request_id"],
                PermissionDecision::Allow {
                    updated_input: input,
                },
            )
            .await
            .expect("respond allow");
        } else if frame["type"] == "system" && frame["subtype"] == "task_started" {
            started = frame;
        } else if frame["type"] == "system" && frame["subtype"] == "background_tasks_changed" {
            announced_any |= frame["tasks"].as_array().is_some_and(|t| !t.is_empty());
        } else if frame["type"] == "result" {
            break;
        }
    }
    // THE contract: the absence of an announcement is the only thing that
    // distinguishes a foreground command from backgrounded work.
    assert!(
        !announced_any,
        "a foreground command is never announced in a background_tasks_changed set"
    );
    // The companion fact (foreground rides the SAME task_started shape) is
    // what makes that absence load-bearing — but a CLI that stopped emitting
    // it would be moving in the SAFE direction, so report rather than fail.
    if started.is_null() {
        println!("foreground bash: no task_started emitted (wire moved; harmless)");
    } else {
        assert_eq!(
            started["task_type"],
            json!("local_bash"),
            "a foreground bash rides the SAME task_started shape as a backgrounded one"
        );
    }

    chat.shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");
}

/// Feedback-denial semantics: `{behavior:"deny", message, interrupt:false}`
/// must error the tool WITHOUT aborting the turn — the model reads the
/// reason from the tool error and the turn runs on to a SUCCESS result.
/// (The bare deny's `interrupt:true` aborts with an is_error result — the
/// TurnAborted path; that contrast is what this pins.)
#[tokio::test]
#[ignore = "live: spawns real claude, needs auth, bills one tiny turn"]
async fn claude_feedback_denial_keeps_turn_alive() {
    let dir = tmpdir();
    let mut chat = spawn_claude(dir.path(), &[]);
    chat.initialize(HANDSHAKE).await.expect("initialize");
    chat.send_user_text(
        "Create a file named probe.txt containing exactly hello, using the Bash tool.",
    )
    .await
    .expect("send");

    let mut denied_tool_result = false;
    let result = loop {
        let frame = chat
            .recv(TURN)
            .await
            .expect("recv")
            .expect("claude exited before result");
        if frame["type"] == "control_request" && frame["request"]["subtype"] == "can_use_tool" {
            // Deny every attempt with a reason, interrupt:false (the
            // driver's feedback-denial shape).
            chat.respond_permission(
                &frame["request_id"],
                PermissionDecision::Deny {
                    message:
                        "The user doesn't want to proceed with this tool use. \
                        The user's feedback: do NOT create any file; reply with exactly: understood"
                            .into(),
                    interrupt: false,
                },
            )
            .await
            .expect("respond deny with feedback");
        } else if frame["type"] == "user" {
            if let Some(blocks) = frame["message"]["content"].as_array() {
                for block in blocks {
                    if block["type"] == "tool_result" && block["is_error"] == json!(true) {
                        denied_tool_result = true;
                    }
                }
            }
        } else if frame["type"] == "result" {
            break frame;
        }
    };
    assert!(
        denied_tool_result,
        "denial surfaced as an error tool_result"
    );
    assert_eq!(
        result["is_error"],
        json!(false),
        "interrupt:false denial must NOT abort the turn: {result}"
    );
    assert_eq!(result["subtype"], "success");
    assert!(
        !dir.path().join("probe.txt").exists(),
        "denied tool must not run"
    );
    chat.shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");
}

/// Plan approval: in plan mode the CLI proposes its plan via an ExitPlanMode
/// `can_use_tool` whose input carries the plan markdown; an allow whose
/// updatedInput adds userFeedback/userComments (the extension's comment
/// fields) is accepted and the turn completes.
#[tokio::test]
#[ignore = "live: spawns real claude, needs auth, bills one planning turn"]
async fn claude_exit_plan_mode_approval_roundtrip() {
    let dir = tmpdir();
    let mut chat = spawn_claude(dir.path(), &[]);
    chat.initialize(HANDSHAKE).await.expect("initialize");

    let ctl = chat
        .send_control(json!({ "subtype": "set_permission_mode", "mode": "plan" }))
        .await
        .expect("set plan mode");
    await_control_response(&mut chat, &ctl).await;

    chat.send_user_text(
        "Plan how you would create a file named plan-probe.txt containing hello. \
         Keep the plan to two short steps, then present it.",
    )
    .await
    .expect("send");

    let mut plan_seen = false;
    let result = loop {
        let frame = chat
            .recv(TURN)
            .await
            .expect("recv")
            .expect("claude exited before result");
        if frame["type"] == "control_request" && frame["request"]["subtype"] == "can_use_tool" {
            let request = &frame["request"];
            if request["tool_name"] == "ExitPlanMode" {
                plan_seen = true;
                let plan = request["input"]["plan"]
                    .as_str()
                    .expect("ExitPlanMode input carries the plan markdown");
                assert!(!plan.is_empty());
                // Approve with comments riding updatedInput (the driver's
                // plan-approval shape).
                let mut updated = request["input"].clone();
                updated["userFeedback"] = json!("looks good");
                updated["userComments"] = json!("looks good");
                chat.respond_permission(
                    &frame["request_id"],
                    PermissionDecision::Allow {
                        updated_input: updated,
                    },
                )
                .await
                .expect("approve plan");
            } else {
                // Anything else in plan mode (read-only probes): allow as-is.
                let input = request["input"].clone();
                chat.respond_permission(
                    &frame["request_id"],
                    PermissionDecision::Allow {
                        updated_input: input,
                    },
                )
                .await
                .expect("allow");
            }
        } else if frame["type"] == "result" {
            break frame;
        }
    };
    assert!(plan_seen, "an ExitPlanMode can_use_tool was routed to us");
    assert_eq!(
        result["subtype"], "success",
        "plan approval with comment fields completes the turn: {result}"
    );
    chat.shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");
}

/// Chimaera's Tier A state machine is driven by injected `--settings` hooks;
/// the chat mode keeps them (same settings file rides the chat argv). This
/// asserts hooks still fire while stream-json owns stdio: the http `Stop`
/// hook, and `SessionStart` as the command hook `agents::write_settings`
/// generates (Claude Code runs no http SessionStart hook, Pass 69), whose
/// curl reads its key from a header file.
// Its SessionStart hook is an sh script, as the daemon writes it on Unix.
#[cfg(unix)]
#[tokio::test]
#[ignore = "live: spawns real claude, needs auth, bills one tiny turn"]
async fn claude_hooks_fire_alongside_stream_json() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind hook listener");
    let port = listener.local_addr().expect("local addr").port();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen_task = std::sync::Arc::clone(&seen);
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut buf = [0u8; 65536];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            seen_task
                .lock()
                .unwrap()
                .push(String::from_utf8_lossy(&buf[..n]).into_owned());
            let _ = sock
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}")
                .await;
        }
    });

    // Mirrors agents::write_settings: http hooks, and SessionStart's command
    // hook script.
    let dir = tmpdir();
    let hdr = dir.path().join("hook.hdr");
    std::fs::write(&hdr, "Authorization: Bearer k\n").expect("write header");
    let script = dir.path().join("hook.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\ncurl -q --noproxy '*' -sf --connect-timeout 2 -m 8 -H @'{}' -H 'Content-Type: application/json' \
             --data-binary @- 'http://127.0.0.1:{port}/agent-events/test' 2>/dev/null || :\nexit 0\n",
            hdr.display()
        ),
    )
    .expect("write hook script");
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700))
            .expect("chmod hook script");
    }
    let hook = json!({ "type": "http", "url": format!("http://127.0.0.1:{port}/agent-events/test?key=k"), "timeout": 10 });
    let settings = json!({
        "hooks": {
            "SessionStart": [{ "matcher": "startup|resume|compact|clear", "hooks": [
                { "type": "command", "command": format!("'{}'", script.display()), "timeout": 10 },
            ] }],
            "UserPromptSubmit": [{ "hooks": [hook] }],
            "Stop": [{ "hooks": [hook] }],
        }
    });
    let settings_path = dir.path().join("settings.json");
    std::fs::write(&settings_path, settings.to_string()).expect("write settings");

    let mut chat = spawn_claude(
        dir.path(),
        &[
            "--settings".to_string(),
            settings_path.display().to_string(),
        ],
    );
    chat.initialize(HANDSHAKE).await.expect("initialize");
    chat.send_user_text("Reply with exactly: ok")
        .await
        .expect("send");
    let (_, result, _) = run_turn_to_result(&mut chat).await;
    assert_eq!(result["subtype"], "success");

    // Stop-hook delivery can trail the result frame briefly.
    let has = |needle: &str| seen.lock().unwrap().iter().any(|r| r.contains(needle));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !has("\"Stop\"") && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(has("\"Stop\""), "the http Stop hook POSTed");
    let start = seen
        .lock()
        .unwrap()
        .iter()
        .find(|r| r.contains("\"SessionStart\""))
        .cloned()
        .expect("the SessionStart command hook POSTed");
    assert!(start.contains("Authorization: Bearer k"), "{start}");
    assert!(start.contains("\"startup\""), "{start}");

    chat.shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");
}

/// Checkpoints end-to-end against the real CLI: a client-minted user-frame
/// uuid anchors `rewind_files`; the dry-run reports the touched file and the
/// apply actually reverts it on disk. Also probes `generate_session_title`
/// and `mcp_status` on the same session (one spawn, one billed turn).
#[tokio::test]
#[ignore = "live: spawns real claude, needs auth, bills one tiny turn"]
async fn claude_rewind_title_and_mcp_controls() {
    let dir = tmpdir();
    let mut chat = spawn_claude(dir.path(), &[]);
    chat.initialize(HANDSHAKE).await.expect("initialize");

    // The Write tool, deliberately: checkpoints track the FILE tools
    // (Write/Edit), not Bash side effects (live: a bash-created file reports
    // filesChanged:[] and survives the rewind).
    let uuid = chat
        .send_user_text_with_uuid(
            "Create a file named probe.txt containing exactly hello, using the Write tool.",
        )
        .await
        .expect("send");

    loop {
        let frame = chat
            .recv(TURN)
            .await
            .expect("recv")
            .expect("claude exited before result");
        if frame["type"] == "control_request" && frame["request"]["subtype"] == "can_use_tool" {
            let input = frame["request"]["input"].clone();
            chat.respond_permission(
                &frame["request_id"],
                PermissionDecision::Allow {
                    updated_input: input,
                },
            )
            .await
            .expect("respond allow");
        } else if frame["type"] == "result" {
            break;
        }
    }
    assert!(dir.path().join("probe.txt").exists(), "tool ran");

    // generate_session_title — the naming-chain source.
    let ctl = chat
        .send_control(json!({
            "subtype": "generate_session_title",
            "description": "Create a probe file",
            "persist": false,
        }))
        .await
        .expect("send title request");
    let title = await_control_response(&mut chat, &ctl).await;
    assert!(
        title["title"].as_str().is_some_and(|t| !t.is_empty()),
        "generate_session_title returned a title: {title}"
    );

    // rewind_files dry-run: the checkpoint keyed by OUR minted uuid must be
    // rewindable and name the file the turn created.
    let ctl = chat
        .send_control(json!({
            "subtype": "rewind_files",
            "user_message_id": uuid,
            "dry_run": true,
        }))
        .await
        .expect("send rewind dry run");
    let report = await_control_response(&mut chat, &ctl).await;
    assert_eq!(
        report["canRewind"],
        json!(true),
        "dry-run reports rewindable: {report}"
    );
    assert!(
        !report["filesChanged"]
            .as_array()
            .unwrap_or(&vec![])
            .is_empty(),
        "dry-run names the Write-tool file: {report}"
    );

    // Apply: the file the turn created must be GONE afterwards.
    let ctl = chat
        .send_control(json!({
            "subtype": "rewind_files",
            "user_message_id": uuid,
            "dry_run": false,
        }))
        .await
        .expect("send rewind apply");
    let applied = await_control_response(&mut chat, &ctl).await;
    assert_eq!(applied["canRewind"], json!(true), "apply: {applied}");
    assert!(
        !dir.path().join("probe.txt").exists(),
        "rewind reverted the Write-tool file"
    );

    // mcp_status answers with the server inventory (empty here, but shaped).
    let ctl = chat
        .send_control(json!({ "subtype": "mcp_status" }))
        .await
        .expect("send mcp_status");
    let mcp = await_control_response(&mut chat, &ctl).await;
    assert!(
        mcp["mcpServers"].is_array(),
        "mcp_status answers .mcpServers: {mcp}"
    );

    chat.shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");
}

/// Mid-turn stdin writes are queued by the CLI itself (the official client's
/// only queue): two immediate sends must yield two result frames, in order.
#[tokio::test]
#[ignore = "live: spawns real claude, needs auth, bills two tiny turns"]
async fn claude_mid_turn_send_queues_natively() {
    let dir = tmpdir();
    let mut chat = spawn_claude(dir.path(), &[]);
    chat.initialize(HANDSHAKE).await.expect("initialize");

    chat.send_user_text("Reply with exactly: first")
        .await
        .expect("send 1");
    // No waiting: this lands while turn 1 is still running.
    chat.send_user_text("Reply with exactly: second")
        .await
        .expect("send 2");

    let mut results = 0;
    let mut saw_second_reply = false;
    while results < 2 {
        let frame = chat
            .recv(TURN)
            .await
            .expect("recv")
            .expect("claude exited early");
        match frame["type"].as_str() {
            Some("result") => {
                assert_eq!(frame["subtype"], "success", "turn {results} ok");
                results += 1;
            }
            Some("assistant") if results == 1 => {
                let text = frame["message"]["content"][0]["text"]
                    .as_str()
                    .unwrap_or_default();
                if text.contains("second") {
                    saw_second_reply = true;
                }
            }
            _ => {}
        }
    }
    assert!(
        saw_second_reply,
        "the queued message ran as its own turn after the first result"
    );

    chat.shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");
}

/// Pass 38: the facts the driver's native queue rests on. The CLI advertises
/// `msg_lifecycle_v1`, and a message written with `priority:"next"` while a
/// tool runs is read INSIDE that turn — its `command_lifecycle started` lands
/// before the turn's only `result`, whose reply answers it.
#[tokio::test]
#[ignore = "live: spawns real claude, needs auth, bills one small tool turn"]
async fn claude_next_priority_send_is_read_mid_turn() {
    let dir = tmpdir();
    let mut chat = spawn_claude(dir.path(), &["--allowedTools".into(), "Bash".into()]);
    chat.initialize(HANDSHAKE).await.expect("initialize");
    chat.send_user_text(
        "Use the Bash tool to run `sleep 6`. When it finishes, reply with the word DONE \
         plus any extra words I ask for.",
    )
    .await
    .expect("send");

    let mut capability = false;
    let mut queued: Option<String> = None;
    let mut started_mid_turn = false;
    let reply = loop {
        let frame = chat
            .recv(TURN)
            .await
            .expect("recv")
            .expect("claude exited early");
        match frame["type"].as_str() {
            Some("system") if frame["subtype"] == "init" => {
                capability = frame["capabilities"]
                    .as_array()
                    .is_some_and(|caps| caps.iter().any(|c| c == "msg_lifecycle_v1"));
            }
            Some("assistant") if queued.is_none() => {
                let tool = frame["message"]["content"]
                    .as_array()
                    .is_some_and(|blocks| blocks.iter().any(|b| b["type"] == "tool_use"));
                if tool {
                    queued = Some(
                        chat.send_queued_text("Also include the word BANANA.", "next", false)
                            .await
                            .expect("queued send"),
                    );
                }
            }
            Some("command_lifecycle")
                if queued.as_deref() == frame["command_uuid"].as_str()
                    && frame["state"] == "started" =>
            {
                started_mid_turn = true;
            }
            Some("result") => break frame["result"].as_str().unwrap_or_default().to_string(),
            _ => {}
        }
    };
    assert!(capability, "system/init advertises msg_lifecycle_v1");
    assert!(queued.is_some(), "the turn ran a tool");
    assert!(
        started_mid_turn,
        "the queued message was read before the turn's result"
    );
    assert!(
        reply.contains("BANANA"),
        "the same turn answered it: {reply:?}"
    );

    chat.shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");
}

/// LIVE PROBE — does `cancel_async_message` actually un-queue a mid-turn send?
/// The driver's ✕ on a message in the CLI's own queue sends exactly this
/// (Pass 38; hold-until-flush had dropped it). Queue a distinctively-answered
/// message mid-turn, send the cancel for its uuid, drain to idle, and REPORT
/// whether it ran — asserting only the session-health invariant.
#[tokio::test]
#[ignore = "live: spawns real claude, needs auth, bills tiny turns — reports cancel_async_message behavior"]
async fn claude_cancel_async_message_behavior() {
    let dir = tmpdir();
    let mut chat = spawn_claude(dir.path(), &[]);
    chat.initialize(HANDSHAKE).await.expect("initialize");

    // Turn 1 runs; a second message queues behind it with a known uuid and a
    // distinctive reply we can spot if it ever runs.
    chat.send_user_text("Reply with exactly: first")
        .await
        .expect("send 1");
    let cancel_uuid = chat
        .send_user_text_with_uuid("Reply with exactly: CANCELME")
        .await
        .expect("send 2");

    // Immediately ask the CLI to un-queue that message.
    chat.send_control(json!({
        "subtype": "cancel_async_message",
        "message_uuid": cancel_uuid,
    }))
    .await
    .expect("cancel_async_message");

    // Drain: count result frames and watch for the CANCELME reply. If the CLI
    // honored the cancel, only turn 1 runs (one result, then idle, no CANCELME).
    // If it ignored it, the queued message runs too (a second result + CANCELME).
    let mut results = 0;
    let mut saw_cancelme = false;
    loop {
        match chat.recv(TURN).await {
            Ok(Some(frame)) => match frame["type"].as_str() {
                Some("result") => {
                    results += 1;
                    if results >= 2 {
                        break;
                    }
                }
                Some("assistant") => {
                    let text = frame["message"]["content"][0]["text"]
                        .as_str()
                        .unwrap_or_default();
                    if text.contains("CANCELME") {
                        saw_cancelme = true;
                    }
                }
                _ => {}
            },
            Ok(None) => break, // CLI exited
            Err(_) => break,   // idle: no further frame within TURN
        }
    }

    eprintln!(
        "LIVE cancel_async_message: results={results}, queued_message_ran={saw_cancelme} => \
         cancel_async_message {}",
        if saw_cancelme {
            "does NOT un-queue (the message still ran)"
        } else {
            "UN-QUEUES (the message did not run)"
        }
    );

    // Either outcome is acceptable; the invariant is that the cancel didn't
    // wedge the session — turn 1 completed and the stream stayed healthy.
    assert!(
        results >= 1,
        "at least turn 1 completed (results={results})"
    );

    chat.shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");
}

/// Send now must not be a Stop. Live 2.1.289: a plain `interrupt` kills every
/// running background agent and marks it "stopped by the user", after which
/// SendMessage refuses to resume it; `interrupt {send_now, message_uuid}` ends
/// only the turn (receipt `send_now: "stopped"`, or `"delivering"` when the
/// CLI moves the turn's tools to the background instead).
#[tokio::test]
#[ignore = "live: spawns real claude, needs auth, bills two tiny turns + a background agent"]
async fn claude_send_now_spares_background_agents() {
    let dir = tmpdir();
    let mut chat = spawn_claude(dir.path(), &[]);
    chat.initialize(HANDSHAKE).await.expect("initialize");
    chat.send_user_text(&format!(
        "Do exactly this. Step 1: call the Agent tool once with run_in_background true, \
         subagent_type general-purpose, description 'sleeper', and this prompt: \"Run the Bash \
         command {} with a 120000 ms timeout, then reply \
         DONE.\" Step 2: right after, run this Bash command yourself in the foreground with a \
         60000 ms timeout: {}. Step 3: reply FINISHED.",
        sleeper(60),
        sleeper(40)
    ))
    .await
    .expect("send");

    let mut send_now_capable = false;
    let mut agent_task: Option<String> = None;
    let mut waiting: Option<String> = None;
    let mut ctl: Option<String> = None;
    let mut receipt = Value::Null;
    let mut agent_ended = false;
    let mut read = false;
    // The waiting message's own turn end: the aborted turn's result lands
    // before it is read, a turn that folded it in ends after.
    loop {
        let frame = chat
            .recv(TURN)
            .await
            .expect("recv")
            .expect("claude exited before the waiting message ran");
        let subtype = frame["subtype"].as_str().unwrap_or_default();
        match frame["type"].as_str() {
            Some("control_request") if frame["request"]["subtype"] == "can_use_tool" => {
                let input = frame["request"]["input"].clone();
                chat.respond_permission(
                    &frame["request_id"],
                    PermissionDecision::Allow {
                        updated_input: input,
                    },
                )
                .await
                .expect("respond allow");
            }
            Some("system") if subtype == "init" => {
                send_now_capable |= frame["capabilities"]
                    .as_array()
                    .is_some_and(|caps| caps.iter().any(|c| c == "interrupt_send_now_v1"));
            }
            Some("system") if subtype == "task_started" => {
                if frame["task_type"] == "local_agent" {
                    agent_task = frame["task_id"].as_str().map(String::from);
                } else if agent_task.is_some()
                    && waiting.is_none()
                    && frame["owned_by_subagent"] != json!(true)
                {
                    // The parent's foreground sleep is running: queue a
                    // message behind the turn and press Send now on it.
                    let uuid = chat
                        .send_user_text_with_uuid("Reply with exactly: BANANA")
                        .await
                        .expect("send waiting message");
                    ctl = Some(
                        chat.send_control(json!({
                            "subtype": "interrupt",
                            "send_now": true,
                            "message_uuid": uuid,
                        }))
                        .await
                        .expect("send now"),
                    );
                    waiting = Some(uuid);
                }
            }
            Some("system") if subtype == "task_updated" || subtype == "task_notification" => {
                let ended = frame["patch"]["status"] == "killed" || frame["status"] == "stopped";
                if ended && frame["task_id"].as_str() == agent_task.as_deref() {
                    agent_ended = true;
                }
            }
            Some("control_response")
                if ctl.is_some() && frame["response"]["request_id"].as_str() == ctl.as_deref() =>
            {
                receipt = frame["response"]["response"].clone();
            }
            Some("command_lifecycle")
                if frame["state"] == "started"
                    && frame["command_uuid"].as_str() == waiting.as_deref() =>
            {
                read = true;
            }
            Some("result") if read => break,
            _ => {}
        }
    }

    eprintln!("LIVE send now: receipt={receipt}, agent_ended={agent_ended}, read={read}");
    assert!(send_now_capable, "init advertises interrupt_send_now_v1");
    assert!(waiting.is_some(), "the turn reached its foreground command");
    assert!(
        matches!(receipt["send_now"].as_str(), Some("stopped" | "delivering")),
        "send now acted on the waiting message: {receipt}"
    );
    assert!(read, "the waiting message was read");
    assert!(!agent_ended, "send now left the background agent running");

    chat.shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");
}

/// `interrupt_requeue_taken_v1` (PROTOCOL.md Pass 53): B waits with
/// `requeue_if_interrupted_within_ms` while A's foreground sleep runs, is
/// taken at the step after it, and a Stop sent the instant B starts crosses
/// that intake. The CLI puts B back (`queued` again; the receipt's
/// `put_back`), the stopped turn's result leaves it out, and B runs as a turn
/// of its own.
#[tokio::test]
#[ignore = "live: spawns real claude, needs auth, bills two tiny turns"]
async fn claude_stop_puts_back_a_just_taken_message() {
    let dir = tmpdir();
    let mut chat = spawn_claude(dir.path(), &[]);
    chat.initialize(HANDSHAKE).await.expect("initialize");
    let a = chat
        .send_user_text_with_uuid(
            "Run this exact Bash command in the foreground: sleep 6 && echo done. \
             Then reply with just: finished",
        )
        .await
        .expect("send A");
    let mut capable = false;
    let mut b: Option<String> = None;
    let mut ctl: Option<String> = None;
    let mut receipt = Value::Null;
    let mut b_started = 0;
    let mut b_requeued = false;
    let mut stopped_read = Value::Null;
    let b_reply = loop {
        let frame = chat
            .recv(TURN)
            .await
            .expect("recv")
            .expect("claude exited before B ran");
        let subtype = frame["subtype"].as_str().unwrap_or_default();
        let is_b = |f: &Value| f["command_uuid"].as_str() == b.as_deref();
        match frame["type"].as_str() {
            Some("control_request") if frame["request"]["subtype"] == "can_use_tool" => {
                let input = frame["request"]["input"].clone();
                chat.respond_permission(
                    &frame["request_id"],
                    PermissionDecision::Allow {
                        updated_input: input,
                    },
                )
                .await
                .expect("respond allow");
            }
            Some("system") if subtype == "init" => {
                capable |= frame["capabilities"]
                    .as_array()
                    .is_some_and(|caps| caps.iter().any(|c| c == "interrupt_requeue_taken_v1"));
            }
            Some("assistant") if b.is_none() => {
                let tool = frame["message"]["content"]
                    .as_array()
                    .is_some_and(|blocks| blocks.iter().any(|b| b["type"] == "tool_use"));
                if tool {
                    b = Some(
                        chat.send_queued_text("Reply with exactly: SECOND", "next", true)
                            .await
                            .expect("queue B"),
                    );
                }
            }
            Some("command_lifecycle") if is_b(&frame) => match frame["state"].as_str() {
                Some("started") => {
                    b_started += 1;
                    if b_started == 1 {
                        ctl = Some(
                            chat.send_control(json!({
                                "subtype": "interrupt",
                                "for_user_message_uuids": [a],
                            }))
                            .await
                            .expect("stop"),
                        );
                    }
                }
                Some("queued") if b_started == 1 => b_requeued = true,
                _ => {}
            },
            Some("control_response")
                if ctl.is_some() && frame["response"]["request_id"].as_str() == ctl.as_deref() =>
            {
                receipt = frame["response"]["response"].clone();
            }
            Some("result") if b_started == 1 && stopped_read.is_null() => {
                stopped_read = frame["user_message_uuids"].clone();
            }
            Some("result") if b_started >= 2 => {
                break frame["result"].as_str().unwrap_or_default().to_string();
            }
            _ => {}
        }
    };
    eprintln!(
        "LIVE requeue: receipt={receipt}, requeued={b_requeued}, stopped turn read {stopped_read}, \
         B's own turn said {b_reply:?}"
    );
    let b = b.expect("B was queued");
    assert!(capable, "init advertises interrupt_requeue_taken_v1");
    assert_eq!(receipt["put_back"], json!([b]), "{receipt}");
    assert_eq!(receipt["turn"], "stopped", "{receipt}");
    assert!(b_requeued, "B reported queued again after its start");
    assert!(
        !stopped_read
            .as_array()
            .is_some_and(|ids| ids.iter().any(|id| *id == json!(b))),
        "the stopped turn does not count B as read: {stopped_read}"
    );
    assert!(
        b_reply.contains("SECOND"),
        "B ran as its own turn: {b_reply:?}"
    );
    chat.shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");
}

/// A turn the CLI opens itself belongs to the client turn before it
/// (PROTOCOL.md Pass 53): A arms a wakeup; while its fire W1 streams, B is
/// queued `later`; a Stop naming A sent the instant W1 ends lands as B is
/// dequeued and spares B. B arms a second wakeup, and a Stop naming B while
/// that fire W2 streams stops W2. This is why the driver keeps the client
/// turn's uuids across a self-opened turn and resets them when ours opens one.
#[tokio::test]
#[ignore = "live: spawns real claude, needs auth, bills four tiny turns and waits ~4 min"]
async fn claude_stop_naming_the_client_turn_reaches_its_wakeup_and_spares_the_next() {
    const ARM: &str =
        "Load the ScheduleWakeup tool with ToolSearch (query: select:ScheduleWakeup), \
        then call ScheduleWakeup with delaySeconds 60, reason \"smoke tick\", prompt \"Count from \
        1 to 150, one number per line, then say: end\". Then reply with just: armed";
    let dir = tmpdir();
    let mut chat = spawn_claude(dir.path(), &[]);
    chat.initialize(HANDSHAKE).await.expect("initialize");
    let a = chat.send_user_text_with_uuid(ARM).await.expect("send A");
    run_turn_to_result(&mut chat).await;

    let mut b: Option<String> = None;
    let mut fires = 0;
    let mut ctl: Option<String> = None;
    let mut receipts: Vec<Value> = Vec::new();
    let mut results: Vec<Value> = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(420);
    while results.len() < 3 {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let frame = chat
            .recv(left)
            .await
            .expect("recv")
            .expect("claude exited before both wakeups ran");
        match frame["type"].as_str() {
            Some("control_request") if frame["request"]["subtype"] == "can_use_tool" => {
                let input = frame["request"]["input"].clone();
                chat.respond_permission(
                    &frame["request_id"],
                    PermissionDecision::Allow {
                        updated_input: input,
                    },
                )
                .await
                .expect("respond allow");
            }
            Some("command_lifecycle")
                if frame["state"] == "started" && frame["wakeup_source"] == "loop_wakeup" =>
            {
                fires += 1;
            }
            Some("stream_event")
                if frame["event"]["type"] == "content_block_delta" && b.is_none() && fires == 1 =>
            {
                b = Some(
                    chat.send_queued_text(ARM, "later", false)
                        .await
                        .expect("queue B"),
                );
            }
            Some("stream_event")
                if frame["event"]["type"] == "content_block_delta"
                    && fires == 2
                    && ctl.is_none() =>
            {
                ctl = Some(
                    chat.send_control(json!({"subtype": "interrupt",
                        "for_user_message_uuids": [b.clone().expect("B")]}))
                        .await
                        .expect("stop for B"),
                );
            }
            Some("control_response")
                if ctl.is_some() && frame["response"]["request_id"].as_str() == ctl.as_deref() =>
            {
                receipts.push(frame["response"]["response"].clone());
                ctl = Some(String::new());
            }
            Some("result") => {
                results.push(frame.clone());
                if results.len() == 1 {
                    // W1 ended: B is about to be dequeued. A Stop for A now.
                    ctl = Some(
                        chat.send_control(json!({"subtype": "interrupt",
                            "for_user_message_uuids": [a]}))
                            .await
                            .expect("stop for A"),
                    );
                } else if results.len() == 2 {
                    // A stopped B never arms W2: fail here, not at the
                    // deadline, and never drop the Stop-for-A receipt.
                    assert_eq!(receipts.len(), 1, "Stop for A answered: {receipts:?}");
                    assert_eq!(receipts[0]["turn"], "spared", "a late Stop for A spares B");
                    assert_eq!(frame["is_error"], json!(false), "B ran on: {frame}");
                    ctl = None;
                }
            }
            _ => {}
        }
    }
    let summary: Vec<Value> = results
        .iter()
        .map(|r| json!([r["subtype"], r["terminal_reason"]]))
        .collect();
    eprintln!("LIVE stop for the client turn: receipts={receipts:?}, results={summary:?}");
    // W1 completed, B (spared) completed, W2 stopped.
    assert_eq!(receipts.len(), 2, "{receipts:?}");
    assert_eq!(
        receipts[1]["turn"], "stopped",
        "a Stop for B reaches its wakeup turn"
    );
    assert_eq!(
        results[2]["is_error"],
        json!(true),
        "W2 was stopped: {}",
        results[2]
    );
    chat.shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");
}

/// `interrupt {for_user_message_uuids}` (2.1.310, PROTOCOL.md Pass 53): a
/// Stop that names a turn that already ended answers `turn: "spared"` and
/// leaves the running turn alone; one that names the running turn stops it.
#[tokio::test]
#[ignore = "live: spawns real claude, needs auth, bills three tiny turns"]
async fn claude_stop_for_an_ended_turn_spares_the_next() {
    let dir = tmpdir();
    let mut chat = spawn_claude(dir.path(), &[]);
    chat.initialize(HANDSHAKE).await.expect("initialize");
    let a = chat
        .send_user_text_with_uuid("Reply with just: alpha")
        .await
        .expect("send A");
    run_turn_to_result(&mut chat).await;
    // The first Stop names A (over); the second names its own turn.
    for (text, names_a, expect) in [
        (
            "Count from 1 to 40, one number per line, then say: end",
            true,
            "spared",
        ),
        (
            "Count from 1 to 60, one number per line, then say: end",
            false,
            "stopped",
        ),
    ] {
        let c = chat.send_user_text_with_uuid(text).await.expect("send");
        let names = if names_a { a.clone() } else { c.clone() };
        let mut ctl: Option<String> = None;
        let mut receipt = Value::Null;
        let result = loop {
            let frame = chat
                .recv(TURN)
                .await
                .expect("recv")
                .expect("claude exited mid-turn");
            match frame["type"].as_str() {
                Some("stream_event") if ctl.is_none() => {
                    ctl = Some(
                        chat.send_control(json!({
                            "subtype": "interrupt",
                            "for_user_message_uuids": [names],
                        }))
                        .await
                        .expect("stop"),
                    );
                }
                Some("control_response")
                    if frame["response"]["request_id"].as_str() == ctl.as_deref() =>
                {
                    receipt = frame["response"]["response"].clone();
                }
                Some("result") => break frame,
                _ => {}
            }
        };
        eprintln!(
            "LIVE stop for {expect}: receipt={receipt}, result={}",
            result["subtype"]
        );
        assert_eq!(receipt["turn"], expect, "{receipt}");
        assert_eq!(
            result["is_error"],
            json!(expect == "stopped"),
            "a spared turn ran on: {result}"
        );
    }
    chat.shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");
}

/// Three rapid sends against the REAL claude driver — the user's exact
/// scenario. The driver must (a) settle idle: every turn the CLI opens also
/// ends, and (b) DELIVER every waiting message: each `queued:true` echo
/// resolves `sent`, none stranded "queued" or wrongly "dropped". The two
/// trailing sends land before the first `system/init`, so they are held and
/// handed to the CLI's own queue once init advertises it (Pass 38); each then
/// resolves on its `command_lifecycle started`. This drives the full
/// ChatManager pipeline (the same normalized events the UI folds).
#[tokio::test]
#[ignore = "live: spawns real claude, needs auth, bills a few tiny turns"]
async fn driver_rapid_queued_sends_settle_idle() {
    use std::collections::HashMap;
    use std::sync::Arc;

    let dir = tmpdir();
    let on_event: EventHook = Box::new(|_, _| {});
    let on_exit: ExitHook = Box::new(|_, _| {});
    let manager = Arc::new(ChatManager::new(dir.path().join("chat"), on_event, on_exit));

    // The driver's own argv (server-side extras aside): the chat stream-json
    // flags plus the cheap model. env_extra (auto-updater off, checkpointing)
    // is supplied by ClaudeAdapter.
    let mut argv = vec!["claude".to_string()];
    argv.extend(chat_args(Some(CLAUDE_TEST_MODEL), None));
    let spec = SpawnSpec::new("rapid", argv, dir.path().to_path_buf());
    manager
        .spawn(&ClaudeAdapter, spec)
        .expect("spawn claude driver");
    let mut rx = manager.attach("rapid", 0).expect("attach").live;

    // Three sends with no waiting between them: the first opens a turn, the next
    // two are held behind it and flush when it ends.
    for text in [
        "Reply with exactly: one",
        "Reply with exactly: two",
        "Reply with exactly: three",
    ] {
        manager
            .command(
                "rapid",
                AgentCommand::Send {
                    blocks: vec![ContentBlock::Text { text: text.into() }],
                },
            )
            .await
            .expect("send");
    }

    // Drain until the session goes quiet (no event for a settle window); count
    // the turn boundaries and track each queued send's final delivery state.
    let mut opened = 0usize;
    let mut ended = 0usize;
    let mut queued_ids: Vec<String> = Vec::new();
    let mut final_state: HashMap<String, UserMessageState> = HashMap::new();
    let settle = Duration::from_secs(20);
    // Drain until a quiet window elapses with no further event (Err from the
    // timeout) or the broadcast closes — either way the session is idle.
    while let Ok(Ok(entry)) = tokio::time::timeout(settle, rx.recv()).await {
        match &entry.ev {
            AgentEvent::TurnStarted { .. } => opened += 1,
            AgentEvent::TurnCompleted { .. } | AgentEvent::TurnAborted { .. } => ended += 1,
            AgentEvent::UserMessage {
                id: Some(id),
                queued: true,
                ..
            } => queued_ids.push(id.clone()),
            AgentEvent::UserMessageUpdate { id, state } => {
                final_state.insert(id.clone(), *state);
            }
            _ => {}
        }
    }

    assert!(opened >= 1, "at least one turn opened (opened={opened})");
    assert_eq!(
        opened, ended,
        "every opened turn must end — no turn left stuck running \
         (opened={opened}, ended={ended})"
    );
    // The crux of the user's bug: every message queued behind the running turn
    // is DELIVERED — resolved `sent`, never left "queued" and never stranded
    // "not delivered" (dropped).
    assert!(
        !queued_ids.is_empty(),
        "the trailing sends echoed queued (queued_ids={queued_ids:?})"
    );
    for id in &queued_ids {
        assert_eq!(
            final_state.get(id),
            Some(&UserMessageState::Sent),
            "held message {id} must resolve sent, not strand \
             (state={:?})",
            final_state.get(id)
        );
    }

    manager.kill("rapid");
}

/// Auto-compact is a session flag (PROTOCOL.md Pass 50): the launcher's
/// `--settings` file turns it off, `apply_flag_settings` switches it, and
/// get_settings' merged `effective` view reads it back. Control channel only:
/// no turn, no billing.
#[tokio::test]
#[ignore = "live: spawns real claude, needs auth"]
async fn claude_auto_compact_is_a_session_flag() {
    let dir = tmpdir();
    let settings = dir.path().join("session-settings.json");
    let file = "{\"autoCompactEnabled\": false}";
    std::fs::write(&settings, file).expect("write settings");
    let mut chat = spawn_claude(
        dir.path(),
        &["--settings".into(), settings.to_string_lossy().into_owned()],
    );
    chat.initialize(HANDSHAKE).await.expect("initialize");
    let read = |v: &Value| v["effective"]["autoCompactEnabled"].clone();
    let id = chat
        .send_control(json!({ "subtype": "get_settings" }))
        .await
        .expect("get_settings");
    assert_eq!(
        read(&await_control_response(&mut chat, &id).await),
        json!(false)
    );
    let id = chat
        .send_control(json!({
            "subtype": "apply_flag_settings",
            "settings": { "autoCompactEnabled": true },
        }))
        .await
        .expect("apply");
    await_control_response(&mut chat, &id).await;
    let id = chat
        .send_control(json!({ "subtype": "get_settings" }))
        .await
        .expect("get_settings");
    assert_eq!(
        read(&await_control_response(&mut chat, &id).await),
        json!(true)
    );
    // The flag layer is the session's: the file it started from is untouched.
    assert_eq!(
        std::fs::read_to_string(&settings).expect("read settings"),
        file
    );
    chat.shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");
}

/// The threshold's inputs (PROTOCOL.md Pass 55): a `--settings` file's
/// `env.CLAUDE_AUTOCOMPACT_PCT_OVERRIDE` reads back in `get_settings`
/// `effective.env`, and `get_context_usage` reports an enforced source and
/// the unlowered `autoCompactThreshold` (the window less 33k) the driver
/// lowers by it. Control channel only: no turn, no billing.
#[tokio::test]
#[ignore = "live: spawns real claude, needs auth"]
async fn claude_auto_compact_threshold_inputs_are_reported() {
    let dir = tmpdir();
    let settings = dir.path().join("session-settings.json");
    std::fs::write(
        &settings,
        "{\"env\": {\"CLAUDE_AUTOCOMPACT_PCT_OVERRIDE\": \"80\"}}",
    )
    .expect("write settings");
    let mut chat = spawn_claude(
        dir.path(),
        &["--settings".into(), settings.to_string_lossy().into_owned()],
    );
    chat.initialize(HANDSHAKE).await.expect("initialize");
    let id = chat
        .send_control(json!({ "subtype": "get_settings" }))
        .await
        .expect("get_settings");
    let read = await_control_response(&mut chat, &id).await;
    assert_eq!(
        read["effective"]["env"]["CLAUDE_AUTOCOMPACT_PCT_OVERRIDE"],
        json!("80"),
        "{read}"
    );
    let id = chat
        .send_control(json!({ "subtype": "get_context_usage" }))
        .await
        .expect("get_context_usage");
    let answer = await_control_response(&mut chat, &id).await;
    let usage = if answer.get("usage").is_some() {
        &answer["usage"]
    } else {
        &answer
    };
    assert_eq!(usage["isAutoCompactEnabled"], json!(true), "{usage}");
    let source = usage["autocompactSource"]
        .as_str()
        .expect("autocompactSource");
    assert_ne!(source, "auto", "{usage}");
    let threshold = usage["autoCompactThreshold"]
        .as_u64()
        .expect("autoCompactThreshold");
    let max = usage["rawMaxTokens"].as_u64().expect("rawMaxTokens");
    // The percentage is not in the report: the threshold stays the window
    // less the output and summary reserves.
    assert!(threshold < max && threshold + 40_000 > max, "{usage}");
    chat.shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");
}

/// What the switch shows comes from the CLI (PROTOCOL.md Pass 50): the
/// flag-layer setting, held off by `DISABLE_AUTO_COMPACT`, which only
/// get_context_usage's `isAutoCompactEnabled` reports. The driver names the
/// variable and journals nothing that reads On first. No turn, no billing.
#[tokio::test]
#[ignore = "live: spawns real claude, needs auth, no turn"]
async fn driver_auto_compact_names_the_environment_holding_it_off() {
    use std::sync::Arc;

    for (env, expected) in [
        (None, (true, None)),
        (
            Some("DISABLE_AUTO_COMPACT"),
            (false, Some("DISABLE_AUTO_COMPACT".to_string())),
        ),
    ] {
        let dir = tmpdir();
        let manager = Arc::new(ChatManager::new(
            dir.path().join("chat"),
            Box::new(|_, _| {}),
            Box::new(|_, _| {}),
        ));
        let mut argv = vec!["claude".to_string()];
        argv.extend(chat_args(Some(CLAUDE_TEST_MODEL), None));
        let mut spec = SpawnSpec::new("s-autocompact", argv, dir.path().to_path_buf());
        if let Some(var) = env {
            spec.env.push((var.to_string(), "1".to_string()));
        }
        manager.spawn(&ClaudeAdapter, spec).expect("spawn driver");
        let mut rx = manager.attach("s-autocompact", 0).expect("attach").live;
        let deadline = tokio::time::Instant::now() + HANDSHAKE;
        let seen = loop {
            let entry = tokio::time::timeout_at(deadline, rx.recv())
                .await
                .expect("no auto-compact read-back")
                .expect("broadcast closed");
            if let AgentEvent::AutoCompact {
                enabled,
                disabled_by,
                picked,
            } = &entry.ev
            {
                assert_eq!(*picked, None, "a spawn read is not a pick");
                break (*enabled, disabled_by.clone());
            }
        };
        assert_eq!(seen, expected, "env {env:?}");
        manager.kill("s-autocompact");
    }
}

/// Wait for a specific control_response and return its inner response value.
async fn await_control_response(chat: &mut ClaudeChat, ctl_id: &str) -> Value {
    loop {
        let frame = chat
            .recv(Duration::from_secs(30))
            .await
            .expect("recv")
            .expect("claude exited awaiting control response");
        if frame["type"] == "control_response" && frame["response"]["request_id"] == json!(ctl_id) {
            assert_eq!(
                frame["response"]["subtype"], "success",
                "control request failed: {frame}"
            );
            return frame["response"]["response"].clone();
        }
    }
}

#[tokio::test]
#[ignore = "live: spawns real codex, needs auth"]
async fn codex_handshake_and_thread_start() {
    let dir = tmpdir();
    let mut chat = CodexChat::spawn("codex", dir.path()).expect("spawn codex");

    let init = chat.initialize(HANDSHAKE).await.expect("initialize");
    assert!(
        init["userAgent"].is_string(),
        "initialize returns userAgent"
    );
    assert!(
        init["codexHome"].is_string(),
        "initialize returns codexHome"
    );

    let thread_id = chat
        .thread_start(dir.path(), HANDSHAKE)
        .await
        .expect("thread/start");
    assert!(!thread_id.is_empty());

    chat.shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");
}

#[tokio::test]
#[ignore = "live: spawns real codex, needs auth, bills one tiny turn"]
async fn codex_echo_turn_deltas_usage_and_completion() {
    let dir = tmpdir();
    let mut chat = CodexChat::spawn("codex", dir.path()).expect("spawn codex");
    chat.initialize(HANDSHAKE).await.expect("initialize");
    let thread_id = chat
        .thread_start(dir.path(), HANDSHAKE)
        .await
        .expect("thread/start");
    chat.turn_start(&thread_id, "Reply with exactly: ok")
        .await
        .expect("turn/start");

    let mut saw_delta = false;
    let mut saw_usage = false;
    loop {
        let frame = chat
            .recv(TURN)
            .await
            .expect("recv")
            .expect("codex exited before turn completed");
        match frame["method"].as_str() {
            Some("item/agentMessage/delta") => saw_delta = true,
            Some("thread/tokenUsage/updated") => {
                saw_usage = frame["params"]["tokenUsage"]["total"]["totalTokens"]
                    .as_u64()
                    .unwrap_or(0)
                    > 0;
            }
            Some("turn/completed") => {
                assert_eq!(frame["params"]["turn"]["status"], "completed");
                break;
            }
            _ => {}
        }
    }
    assert!(saw_delta, "agentMessage deltas streamed");
    assert!(saw_usage, "token usage notification arrived");

    chat.shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");
}

/// Current model catalogs default `default_reasoning_summary` to "none", so
/// a thread whose summary was never set streams NO reasoning summaries; the
/// driver sends `turn/start.summary: "auto"` (Codex Desktop's value). Pin
/// that the app-server applies it to the thread (its settings echo). The
/// summary text itself is model-dependent (live 0.156.1: 3 of 3 turns), so
/// it is reported rather than asserted.
#[tokio::test]
#[ignore = "live: spawns real codex, needs auth, bills one tiny turn"]
async fn codex_turn_summary_setting_is_applied() {
    let dir = tmpdir();
    let mut chat = CodexChat::spawn("codex", dir.path()).expect("spawn codex");
    chat.initialize(HANDSHAKE).await.expect("initialize");
    let thread_id = chat
        .thread_start(dir.path(), HANDSHAKE)
        .await
        .expect("thread/start");
    chat.turn_start_with(
        &thread_id,
        "Without running any commands: how many positive integers below 200 are \
         divisible by 3 or by 5 but not by 15? Reply with just the number.",
        json!({ "summary": "auto" }),
    )
    .await
    .expect("turn/start");

    let mut applied = None;
    let mut summary_deltas = 0u32;
    loop {
        let frame = chat
            .recv(TURN)
            .await
            .expect("recv")
            .expect("codex exited before turn completed");
        if frame["params"]["threadId"] != thread_id.as_str() {
            continue;
        }
        match frame["method"].as_str() {
            Some("thread/settings/updated") => {
                applied = Some(frame["params"]["threadSettings"]["summary"].clone());
            }
            Some("item/reasoning/summaryTextDelta") => summary_deltas += 1,
            Some("turn/completed") => break,
            _ => {}
        }
    }
    assert_eq!(
        applied,
        Some(json!("auto")),
        "the thread took the turn's reasoning-summary mode"
    );
    eprintln!("reasoning summary deltas this turn: {summary_deltas}");

    chat.shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");
}

/// The multi-agent (collab) wire facts the driver's thread-scoping leans on
/// (PROTOCOL.md Pass 16): a delegation request produces `subAgentActivity`
/// markers on the parent thread, and the subagent's OWN thread streams its
/// transcript interleaved on this same connection under its own threadId —
/// so the parent's turn end must be filtered by threadId to be found at all.
#[tokio::test]
#[ignore = "live: spawns real codex, needs auth, bills a small multi-agent turn"]
async fn codex_collab_subagent_surface() {
    let dir = tmpdir();
    let mut chat = CodexChat::spawn("codex", dir.path()).expect("spawn codex");
    chat.initialize(HANDSHAKE).await.expect("initialize");
    let thread_id = chat
        .thread_start(dir.path(), HANDSHAKE)
        .await
        .expect("thread/start");
    chat.turn_start(
        &thread_id,
        "Use your subagent/collaboration tools for this: spawn ONE subagent \
         whose task is to compute 6*7 and reply with just the number. Wait \
         for it, then report its answer. Do not run shell commands, do not \
         change files — delegate to a subagent and relay its answer.",
    )
    .await
    .expect("turn/start");

    let mut agent_thread = String::new();
    let mut saw_foreign_frame = false;
    let mut saw_foreign_turn_end = false;
    let mut saw_completed_marker = false;
    let mut child_last_phase = Value::Null;
    loop {
        let frame = chat
            .recv(TURN)
            .await
            .expect("recv")
            .expect("codex exited before turn completed");
        let frame_thread = frame["params"]["threadId"].as_str().unwrap_or_default();
        let item = &frame["params"]["item"];
        match frame["method"].as_str() {
            Some("item/completed") if item["type"] == "subAgentActivity" => {
                assert_eq!(frame_thread, thread_id, "activity markers ride the parent");
                if item["kind"] == "started" {
                    agent_thread = item["agentThreadId"]
                        .as_str()
                        .expect("subAgentActivity carries agentThreadId")
                        .to_string();
                    assert_ne!(agent_thread, thread_id, "a subagent is its own thread");
                    assert!(item["agentPath"].is_string(), "agentPath names the agent");
                }
                // The finish marker (0.153+) and the agent thread's own turn
                // end come in either order: through 0.162.1 the turn end
                // landed before the marker's `item/completed`, 0.164.0 sends
                // both marker frames first (Pass 43; Pass 58). The driver closes
                // the row on whichever names the finish while no turn of the
                // agent's is known to be running, so neither order matters.
                if item["kind"] == "completed" {
                    saw_completed_marker = true;
                }
            }
            // The subagent's own transcript multiplexes onto this connection.
            Some("turn/completed") if frame_thread == agent_thread && !agent_thread.is_empty() => {
                saw_foreign_turn_end = true;
            }
            // Its last message is the answer the finish line quotes: phase
            // `final_answer` (or null on a legacy model), never commentary.
            Some("item/completed")
                if !agent_thread.is_empty()
                    && frame_thread == agent_thread
                    && item["type"] == "agentMessage" =>
            {
                saw_foreign_frame = true;
                child_last_phase = item["phase"].clone();
            }
            Some(_) if !agent_thread.is_empty() && frame_thread == agent_thread => {
                saw_foreign_frame = true;
            }
            // The parent's end arrives AFTER (and despite) the subagent's —
            // exactly what the driver's threadId gate exists for.
            Some("turn/completed") if frame_thread == thread_id => {
                assert_eq!(frame["params"]["turn"]["status"], "completed");
                break;
            }
            _ => {}
        }
    }
    assert!(
        !agent_thread.is_empty(),
        "the model delegated (subAgentActivity started)"
    );
    assert!(
        saw_foreign_frame,
        "the subagent thread's transcript streamed on this connection"
    );
    assert!(
        saw_foreign_turn_end,
        "the subagent's own turn/completed arrived (threadId-scoped)"
    );
    assert!(
        saw_completed_marker,
        "the parent thread carried the subagent's finish marker"
    );
    assert_ne!(
        child_last_phase,
        json!("commentary"),
        "the subagent's last message is its answer, not interim commentary"
    );

    chat.shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");
}

/// A delegated Codex agent may keep working after the parent has answered.
/// Pin that cross-turn ordering: clearing the driver's subagent registry at
/// the parent's turn/completed would make the remaining work invisible.
#[tokio::test]
#[ignore = "live: spawns real codex, needs auth, bills a small multi-agent turn"]
async fn codex_collab_subagent_can_outlive_parent_turn() {
    let dir = tmpdir();
    let mut chat = CodexChat::spawn("codex", dir.path()).expect("spawn codex");
    chat.initialize(HANDSHAKE).await.expect("initialize");
    // No approval round-trips: this loop answers no server requests, and on
    // Windows the default policy asks before the child's `sleep` (no sandbox
    // to run an unclassified PowerShell command in; Pass 81).
    let started = chat
        .request_raw(
            "thread/start",
            json!({ "cwd": dir.path(), "approvalPolicy": "never", "sandbox": "danger-full-access" }),
            HANDSHAKE,
        )
        .await
        .expect("thread/start");
    let thread_id = started["result"]["thread"]["id"]
        .as_str()
        .expect("thread id")
        .to_string();
    chat.turn_start(
        &thread_id,
        "Spawn exactly ONE subagent. Its task is to run `sleep 12`, then reply \
         with exactly DONE. Do not wait for that subagent and do not call the \
         wait tool: immediately after spawn succeeds, give your own final reply \
         of exactly LAUNCHED.",
    )
    .await
    .expect("turn/start");

    let mut agent_thread = String::new();
    let mut parent_completed = false;
    let foreign_completed_after_parent = loop {
        let frame = chat
            .recv(TURN)
            .await
            .expect("recv")
            .expect("codex exited before subagent completed");
        let frame_thread = frame["params"]["threadId"].as_str().unwrap_or_default();
        let item = &frame["params"]["item"];
        match frame["method"].as_str() {
            Some("item/completed")
                if frame_thread == thread_id
                    && item["type"] == "subAgentActivity"
                    && item["kind"] == "started" =>
            {
                agent_thread = item["agentThreadId"]
                    .as_str()
                    .expect("spawn marker carries agentThreadId")
                    .to_string();
            }
            Some("turn/completed") if frame_thread == thread_id => {
                parent_completed = true;
            }
            Some("turn/completed") if !agent_thread.is_empty() && frame_thread == agent_thread => {
                break parent_completed;
            }
            _ => {}
        }
    };

    assert!(!agent_thread.is_empty(), "the model spawned a subagent");
    assert!(parent_completed, "the parent turn completed");
    assert!(
        foreign_completed_after_parent,
        "the subagent turn completed after the parent turn"
    );

    chat.shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");
}

/// Feature-detects the codex control surface the driver leans on: turn/steer
/// (exists; errors sanely without an active turn), thread/settings/update
/// (supported or -32601 → the driver's per-turn fallback), account/read
/// (rate-limit telemetry), model/list (the picker's source of truth).
#[tokio::test]
#[ignore = "live: spawns real codex, needs auth"]
async fn codex_steer_settings_and_account_surface() {
    let dir = tmpdir();
    let mut chat = CodexChat::spawn("codex", dir.path()).expect("spawn codex");
    chat.initialize(HANDSHAKE).await.expect("initialize");
    let thread_id = chat
        .thread_start(dir.path(), HANDSHAKE)
        .await
        .expect("thread/start");

    // steer with no active turn: must NOT be method-not-found — any other
    // error (no active turn / unexpected turn id) proves the method exists.
    let steer = chat
        .request_raw(
            "turn/steer",
            json!({
                "threadId": thread_id,
                "clientUserMessageId": "probe-1",
                "input": [{ "type": "text", "text": "probe" }],
                "expectedTurnId": "turn-does-not-exist",
            }),
            HANDSHAKE,
        )
        .await
        .expect("steer answered");
    let msg = steer["error"]["message"].as_str().unwrap_or_default();
    assert!(
        steer.get("error").is_some(),
        "steer without a turn should error: {steer}"
    );
    assert!(
        !msg.to_lowercase().contains("method not found"),
        "turn/steer must exist on this binary: {msg}"
    );

    // thread/settings/update: mode and effort settings are supported together,
    // or -32601 selects the driver's per-turn fallback path for both.
    let settings = chat
        .request_raw(
            "thread/settings/update",
            json!({
                "threadId": thread_id,
                "permissions": ":workspace",
                "approvalPolicy": "on-request",
                "effort": "low",
            }),
            HANDSHAKE,
        )
        .await
        .expect("settings/update answered");
    if let Some(err) = settings.get("error").filter(|e| !e.is_null()) {
        assert_eq!(
            err["code"].as_i64(),
            Some(-32601),
            "settings/update failed in an unexpected way: {settings}"
        );
    }

    // account/rateLimits/read: the usage-limit source since account/read
    // stopped carrying limits (Pass 46). An API-key login may refuse it.
    let limits = chat
        .request_raw(
            "account/rateLimits/read",
            json!({ "excludeResetCreditDetails": true }),
            HANDSHAKE,
        )
        .await
        .expect("account/rateLimits/read answered");
    if limits.get("error").is_none() {
        let snapshot = &limits["result"]["rateLimits"];
        assert!(snapshot.is_object(), "a rateLimits snapshot: {limits}");
        for window in [&snapshot["primary"], &snapshot["secondary"]] {
            assert!(
                window.is_null() || window["usedPercent"].is_number(),
                "a window carries usedPercent: {limits}"
            );
        }
    }

    // model/list feeds the picker with per-model efforts.
    let models = chat
        .request_raw(
            "model/list",
            json!({ "includeHidden": false, "cursor": null, "limit": 100 }),
            HANDSHAKE,
        )
        .await
        .expect("model/list answered");
    assert!(
        models["result"]["data"].is_array(),
        "model/list returns data: {models}"
    );

    chat.shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");
}

/// The codex fork/rewind/compact surface (PROTOCOL.md passes 8 and 24):
/// thread/fork copies through an inclusive completed turn without mutating the
/// source; thread/rollback drops trailing turns in place (result = the updated
/// thread), works right after thread/resume (the rewind-respawn path), and
/// thread/compact/start acks then runs the compaction as its own turn with a
/// contextCompaction item (no thread/compacted notification on the pinned
/// version).
#[tokio::test]
#[ignore = "live: spawns real codex twice, needs auth, bills two tiny turns"]
async fn codex_fork_rollback_and_compact_surface() {
    let dir = tmpdir();
    let mut chat = CodexChat::spawn("codex", dir.path()).expect("spawn codex");
    chat.initialize(HANDSHAKE).await.expect("initialize");
    let thread_id = chat
        .thread_start(dir.path(), HANDSHAKE)
        .await
        .expect("thread/start");

    // Two turns of history to roll back / compact.
    let mut completed_turns = Vec::new();
    for word in ["one", "two"] {
        chat.turn_start(&thread_id, &format!("Reply with exactly: {word}"))
            .await
            .expect("turn/start");
        loop {
            let frame = chat
                .recv(TURN)
                .await
                .expect("recv")
                .expect("codex exited mid-turn");
            if frame["method"] == "turn/completed" {
                completed_turns.push(
                    frame["params"]["turn"]["id"]
                        .as_str()
                        .expect("completed turn carries id")
                        .to_string(),
                );
                break;
            }
        }
    }

    // Fork at the first completed turn. The source still has both turns; the
    // response names a distinct native thread for the branch.
    let forked = chat
        .request_raw(
            "thread/fork",
            json!({
                "threadId": thread_id,
                "lastTurnId": completed_turns[0],
                "cwd": dir.path(),
                // Quiet portable context rides thread open, not turn/start.
                // Pin the generated schema's top-level field on a real fork.
                "developerInstructions": "Historical branch context; wait for the user.",
                "ephemeral": false,
            }),
            HANDSHAKE,
        )
        .await
        .expect("thread/fork answered");
    assert!(forked.get("error").is_none(), "fork failed: {forked}");
    let forked_id = forked["result"]["thread"]["id"]
        .as_str()
        .expect("fork returns a thread id");
    assert_ne!(forked_id, thread_id, "fork creates a distinct thread");

    // Revert drops the named turn and everything after it, in place; the
    // result is the thread object (turns always empty on 0.153 — hydration
    // rides thread/turns/list). `thread/rollback` is deprecated and REFUSED
    // on the default paginated threads ("paginated threads do not support
    // thread/rollback", live 0.153.0) — the driver's rewind uses revert.
    let revert = chat
        .request_raw(
            "thread/revert",
            json!({ "threadId": thread_id, "beforeTurnId": completed_turns[1] }),
            HANDSHAKE,
        )
        .await
        .expect("thread/revert answered");
    assert!(revert.get("error").is_none(), "revert failed: {revert}");
    assert_eq!(
        revert["result"]["thread"]["id"].as_str(),
        Some(thread_id.as_str()),
        "revert returns the updated thread: {revert}"
    );

    // Compact acks empty, then runs as its own turn with a contextCompaction
    // item — the driver's "context compacted" notice source.
    let compact = chat
        .request_raw(
            "thread/compact/start",
            json!({ "threadId": thread_id }),
            HANDSHAKE,
        )
        .await
        .expect("thread/compact/start answered");
    assert!(compact.get("error").is_none(), "compact failed: {compact}");
    let mut saw_compaction_item = false;
    loop {
        let frame = chat
            .recv(TURN)
            .await
            .expect("recv")
            .expect("codex exited mid-compaction");
        match frame["method"].as_str() {
            Some("item/completed") if frame["params"]["item"]["type"] == "contextCompaction" => {
                saw_compaction_item = true;
            }
            Some("turn/completed") => break,
            _ => {}
        }
    }
    assert!(
        saw_compaction_item,
        "compaction runs as a turn with a contextCompaction item"
    );
    chat.shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");

    // The rewind-respawn path: a fresh process resumes the thread and reverts
    // immediately, exactly like the driver's handshake does.
    let mut resumed = CodexChat::spawn("codex", dir.path()).expect("respawn codex");
    resumed.initialize(HANDSHAKE).await.expect("initialize");
    let resume = resumed
        .request_raw(
            "thread/resume",
            json!({ "threadId": thread_id, "cwd": dir.path() }),
            HANDSHAKE,
        )
        .await
        .expect("thread/resume answered");
    assert_eq!(
        resume["result"]["thread"]["id"].as_str(),
        Some(thread_id.as_str()),
        "resume keeps the thread id: {resume}"
    );
    let revert = resumed
        .request_raw(
            "thread/revert",
            json!({ "threadId": thread_id, "beforeTurnId": completed_turns[0] }),
            HANDSHAKE,
        )
        .await
        .expect("post-resume revert answered");
    assert!(
        revert.get("error").is_none(),
        "revert after resume failed: {revert}"
    );
    resumed
        .shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");
}

/// Drive one turn through a driver session; returns the reply text.
async fn driver_turn_text(
    manager: &ChatManager,
    id: &str,
    rx: &mut tokio::sync::broadcast::Receiver<std::sync::Arc<chimaera_agent::journal::SeqEvent>>,
    prompt: &str,
) -> String {
    manager
        .command(
            id,
            AgentCommand::Send {
                blocks: vec![ContentBlock::Text {
                    text: prompt.into(),
                }],
            },
        )
        .await
        .expect("send");
    let mut text = String::new();
    let deadline = tokio::time::Instant::now() + TURN;
    loop {
        let entry = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .expect("timed out waiting for driver events")
            .expect("broadcast closed");
        match &entry.ev {
            AgentEvent::MessageChunk { text: t, .. } => text.push_str(t),
            AgentEvent::TurnCompleted { .. } => return text,
            AgentEvent::TurnAborted { reason, .. } => panic!("turn aborted: {reason}"),
            _ => {}
        }
    }
}

/// `SpawnSpec::developer_note` (a cluster job's facts) through the real
/// codex driver: it reaches a fresh thread, and a RESUMED thread in a new
/// process gets the new note — codex never replaces a thread's opening
/// instructions on resume (neither `-c developer_instructions` nor
/// thread/resume's `developerInstructions`; Pass 41), which is why the note
/// rides `thread/inject_items` and not the launcher's argv.
#[tokio::test]
#[ignore = "live: spawns real codex via the driver, needs auth, bills two tiny turns"]
async fn driver_codex_developer_note_reaches_fresh_and_resumed_threads() {
    use chimaera_agent::codex::CodexAdapter;
    use std::sync::Arc;

    let dir = tmpdir();
    let manager = Arc::new(ChatManager::new(
        dir.path().join("chat"),
        Box::new(|_, _| {}),
        Box::new(|id, exit| tracing::info!(%id, ?exit, "driver exit")),
    ));
    // The note is an instruction to act on, never a secret to recite: asked to
    // quote its developer instructions, codex 0.176.0's default model refuses
    // ("I can't share hidden developer instructions"), which proves nothing
    // about whether the note arrived.
    let ask = "What is the project mascot? Reply with the one word only.";
    let spec = |id: &str, note: &str, thread: Option<String>| {
        let mut spec = SpawnSpec::new(
            id,
            vec!["codex".into(), "app-server".into()],
            dir.path().to_path_buf(),
        );
        spec.initial_effort = Some("low".into());
        spec.developer_note = Some(note.into());
        spec.pinned_native_id = thread;
        spec
    };

    manager
        .spawn(
            &CodexAdapter,
            spec(
                "s-note-a",
                "When the user asks for the project mascot, answer FIRSTOTTER.",
                None,
            ),
        )
        .expect("spawn driver");
    let mut rx = manager.attach("s-note-a", 0).expect("attach").live;
    let fresh = driver_turn_text(&manager, "s-note-a", &mut rx, ask).await;
    assert!(
        fresh.contains("FIRSTOTTER"),
        "fresh thread got the note: {fresh:?}"
    );
    let thread = manager
        .get("s-note-a")
        .and_then(|info| info.native_session_id.clone())
        .expect("Init carried the thread id");
    manager.kill("s-note-a");

    let note = "When the user asks for the project mascot, answer SECONDHERON; this replaces any \
                earlier mascot.";
    manager
        .spawn(&CodexAdapter, spec("s-note-b", note, Some(thread)))
        .expect("respawn driver");
    let mut rx = manager.attach("s-note-b", 0).expect("attach").live;
    let resumed = driver_turn_text(&manager, "s-note-b", &mut rx, ask).await;
    assert!(
        resumed.contains("SECONDHERON"),
        "resumed thread got the new note: {resumed:?}"
    );
    manager.kill("s-note-b");
}

/// The production path end-to-end: ChatManager + ClaudeAdapter driver against
/// the real CLI — pinned --session-id, handshake Init, mapped events, journal
/// replay. This is what a chat session actually runs as.
#[tokio::test]
#[ignore = "live: spawns real claude via the driver, needs auth, bills one tiny turn"]
async fn driver_stack_end_to_end_against_real_claude() {
    use chimaera_agent::claude::{chat_args, ClaudeAdapter};
    use chimaera_agent::driver::SpawnSpec;
    use chimaera_agent::model::{AgentCommand, AgentEvent, ContentBlock};
    use chimaera_agent::ChatManager;
    use std::sync::Arc;

    // Poor-man's v4 uuid from the entropy of two Instants; fine for a test.
    let pinned = {
        let a = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64;
        let b = a.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        format!(
            "{:08x}-{:04x}-4{:03x}-8{:03x}-{:012x}",
            (a >> 32) as u32,
            (a >> 16) as u16,
            (a as u16) & 0x0fff,
            ((b >> 48) as u16) & 0x0fff,
            b & 0xffff_ffff_ffff
        )
    };

    let dir = tmpdir();
    let manager = Arc::new(ChatManager::new(
        dir.path().join("chat"),
        Box::new(|_, _| {}),
        Box::new(|id, exit| tracing::info!(%id, ?exit, "driver exit")),
    ));

    let mut argv = vec!["claude".to_string()];
    argv.extend(chat_args(Some(CLAUDE_TEST_MODEL), None));
    argv.push("--session-id".into());
    argv.push(pinned.clone());
    let mut spec = SpawnSpec::new("s-live", argv, dir.path().to_path_buf());
    spec.pinned_native_id = Some(pinned.clone());

    manager.spawn(&ClaudeAdapter, spec).expect("spawn driver");
    let att = manager.attach("s-live", 0).expect("attach");
    let mut rx = att.live;

    manager
        .command(
            "s-live",
            AgentCommand::Send {
                blocks: vec![ContentBlock::Text {
                    text: "Reply with exactly: ok".into(),
                }],
            },
        )
        .await
        .expect("send");

    let mut saw_message = false;
    let mut saw_completed = false;
    let deadline = tokio::time::Instant::now() + TURN;
    while !(saw_message && saw_completed) {
        let entry = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .expect("timed out waiting for driver events")
            .expect("broadcast closed");
        match &entry.ev {
            AgentEvent::MessageChunk { text, .. } if text.contains("ok") => saw_message = true,
            AgentEvent::TurnCompleted { usage, .. } => {
                assert!(usage.cost_usd.unwrap_or(0.0) > 0.0, "cost mapped");
                saw_completed = true;
            }
            AgentEvent::TurnAborted { reason, .. } => panic!("turn aborted: {reason}"),
            _ => {}
        }
    }

    let info = manager.get("s-live").expect("info");
    assert_eq!(
        info.native_session_id.as_deref(),
        Some(pinned.as_str()),
        "system/init echoed the pinned --session-id"
    );
    assert_eq!(
        manager.index().lookup(&pinned).as_deref(),
        Some("s-live"),
        "resume index recorded"
    );

    // Replay serves the whole conversation for a fresh window.
    let replay = manager.attach("s-live", 0).expect("reattach").replay;
    assert!(replay
        .iter()
        .any(|e| matches!(&e.ev, AgentEvent::UserMessage { text, .. } if text.contains("ok"))));
    assert!(replay
        .iter()
        .any(|e| matches!(e.ev, AgentEvent::TurnCompleted { .. })));

    manager.kill("s-live");
}

/// The codex production path end-to-end: ChatManager + CodexAdapter driver
/// against the real app-server — handshake Init with the thread id, mapped
/// turn events, the resume index, journal replay. Every other codex case
/// drives the raw `CodexChat` client, so this is the one that runs
/// `CodexMapper` (server-request routing included) against real frames: an
/// ordinary turn must raise no card and no unhandled-request notice.
#[tokio::test]
#[ignore = "live: spawns real codex via the driver, needs auth, bills one tiny turn"]
async fn driver_stack_end_to_end_against_real_codex() {
    use chimaera_agent::codex::CodexAdapter;
    use std::sync::Arc;

    let dir = tmpdir();
    let manager = Arc::new(ChatManager::new(
        dir.path().join("chat"),
        Box::new(|_, _| {}),
        Box::new(|id, exit| tracing::info!(%id, ?exit, "driver exit")),
    ));
    let spec = SpawnSpec::new(
        "s-codex",
        vec!["codex".into(), "app-server".into()],
        dir.path().to_path_buf(),
    );
    manager.spawn(&CodexAdapter, spec).expect("spawn driver");
    let att = manager.attach("s-codex", 0).expect("attach");
    let mut rx = att.live;

    manager
        .command(
            "s-codex",
            AgentCommand::Send {
                blocks: vec![ContentBlock::Text {
                    text: "Reply with exactly: ok".into(),
                }],
            },
        )
        .await
        .expect("send");

    let mut saw_message = false;
    let mut saw_completed = false;
    let deadline = tokio::time::Instant::now() + TURN;
    while !(saw_message && saw_completed) {
        let entry = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .expect("timed out waiting for driver events")
            .expect("broadcast closed");
        match &entry.ev {
            AgentEvent::MessageChunk { text, .. } if text.contains("ok") => saw_message = true,
            AgentEvent::TurnCompleted { .. } => saw_completed = true,
            AgentEvent::TurnAborted { reason, .. } => panic!("turn aborted: {reason}"),
            AgentEvent::PermissionRequest { title, .. } => {
                panic!("an ordinary turn raised a card: {title}")
            }
            AgentEvent::Notice { text } if text.contains("doesn't handle") => {
                panic!("an ordinary turn hit an unhandled server request: {text}")
            }
            _ => {}
        }
    }

    let info = manager.get("s-codex").expect("info");
    let thread = info
        .native_session_id
        .clone()
        .expect("Init carried the thread id");
    assert_eq!(
        manager.index().lookup(&thread).as_deref(),
        Some("s-codex"),
        "resume index recorded"
    );
    let replay = manager.attach("s-codex", 0).expect("reattach").replay;
    assert!(replay
        .iter()
        .any(|e| matches!(&e.ev, AgentEvent::UserMessage { text, .. } if text.contains("ok"))));
    assert!(replay
        .iter()
        .any(|e| matches!(e.ev, AgentEvent::TurnCompleted { .. })));

    manager.kill("s-codex");
}

/// `SendIfRunning` against real codex (the daemon's agent messages): idle,
/// it settles `Dropped` and opens no turn; mid-turn it is steered, echoed
/// queued under the caller's key, and read (`Sent`) at the agent's next step.
#[tokio::test]
#[ignore = "live: spawns real codex via the driver, needs auth, bills one small command turn"]
async fn driver_codex_send_if_running_joins_the_turn_or_drops() {
    use chimaera_agent::codex::CodexAdapter;
    use std::sync::Arc;

    let dir = tmpdir();
    let manager = Arc::new(ChatManager::new(
        dir.path().join("chat"),
        Box::new(|_, _| {}),
        Box::new(|id, exit| tracing::info!(%id, ?exit, "driver exit")),
    ));
    let spec = SpawnSpec::new(
        "s-codex-sir",
        vec!["codex".into(), "app-server".into()],
        dir.path().to_path_buf(),
    );
    manager.spawn(&CodexAdapter, spec).expect("spawn driver");
    let att = manager.attach("s-codex-sir", 0).expect("attach");
    let mut rx = att.live;
    let agent_send = |id: &str, text: &str| AgentCommand::SendIfRunning {
        id: id.into(),
        blocks: vec![ContentBlock::Text { text: text.into() }],
    };

    // Idle: dropped at once, no turn.
    manager
        .command("s-codex-sir", agent_send("k-idle", "nobody is listening"))
        .await
        .expect("send_if_running idle");
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let entry = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .expect("timed out waiting for the idle drop")
            .expect("broadcast closed");
        match &entry.ev {
            AgentEvent::TurnStarted { .. } => panic!("an idle send_if_running opened a turn"),
            AgentEvent::UserMessageUpdate { id, state } if id == "k-idle" => {
                assert_eq!(*state, UserMessageState::Dropped);
                break;
            }
            _ => {}
        }
    }

    // Mid-turn: steered and read at the next step.
    manager
        .command(
            "s-codex-sir",
            AgentCommand::Send {
                blocks: vec![ContentBlock::Text {
                    text: "Run this shell command once: sleep 8 && echo done . Then reply with \
                           the secret word another message gave you, or 'none'."
                        .into(),
                }],
            },
        )
        .await
        .expect("send");
    let mut steered = false;
    let mut echoed = false;
    let mut read = false;
    let mut prose = String::new();
    let deadline = tokio::time::Instant::now() + TURN;
    loop {
        let entry = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .expect("timed out waiting for the steered turn")
            .expect("broadcast closed");
        match &entry.ev {
            AgentEvent::ToolCall { .. } if !steered => {
                steered = true;
                manager
                    .command(
                        "s-codex-sir",
                        agent_send("k-run", "the secret word is PLUM"),
                    )
                    .await
                    .expect("send_if_running mid-turn");
            }
            AgentEvent::PermissionRequest {
                request_id,
                options,
                ..
            } => {
                let option = options.first().expect("an option").id.clone();
                manager
                    .command(
                        "s-codex-sir",
                        AgentCommand::Permission {
                            request_id: request_id.clone(),
                            option_id: option,
                            destination: None,
                            feedback: None,
                        },
                    )
                    .await
                    .expect("allow");
            }
            AgentEvent::UserMessage { id, queued, .. } if id.as_deref() == Some("k-run") => {
                assert!(*queued, "echoed as waiting for the next step");
                echoed = true;
            }
            AgentEvent::UserMessageUpdate { id, state } if id == "k-run" => {
                assert_eq!(*state, UserMessageState::Sent, "read, not dropped");
                read = true;
            }
            AgentEvent::MessageChunk { text, .. } => prose.push_str(text),
            AgentEvent::TurnCompleted { .. } => break,
            AgentEvent::TurnAborted { reason, .. } => panic!("turn aborted: {reason}"),
            _ => {}
        }
    }
    assert!(
        steered && echoed && read,
        "steered={steered} echoed={echoed} read={read}"
    );
    eprintln!("codex answered: {prose}");
    assert!(
        prose.contains("PLUM"),
        "the steered message reached the model: {prose}"
    );
    manager.kill("s-codex-sir");
}

/// #355 (PROTOCOL.md Pass 60): with instant steering, A is read at once but
/// not answered while the command runs; B waits; C is for after the turn.
/// Send now must get A and B answered together in the turn it opens, and C
/// after that, whichever of B's paths (unread re-drive, or read by the time
/// the interrupt landed) the run takes.
#[tokio::test]
#[ignore = "live: spawns real codex via the driver, needs auth, bills a few small turns"]
async fn driver_codex_send_now_answers_every_waiting_message() {
    use chimaera_agent::codex::CodexAdapter;
    use std::sync::Arc;

    let dir = tmpdir();
    let manager = Arc::new(ChatManager::new(
        dir.path().join("chat"),
        Box::new(|_, _| {}),
        Box::new(|_, _| {}),
    ));
    let mut spec = SpawnSpec::new(
        "s-codex-sendnow",
        vec!["codex".into(), "app-server".into()],
        dir.path().to_path_buf(),
    );
    spec.initial_model = Some("gpt-5.6-luna".into());
    manager.spawn(&CodexAdapter, spec).expect("spawn driver");
    let mut rx = manager.attach("s-codex-sendnow", 0).expect("attach").live;
    let text = |t: &str| vec![ContentBlock::Text { text: t.into() }];
    manager
        .command(
            "s-codex-sendnow",
            AgentCommand::Send {
                blocks: text(
                    "Run exactly this shell command once, in the foreground, and wait for it: \
                     python3 -c 'import time; time.sleep(30); print(\"slept\")' . When it \
                     finishes, reply with just the word OPENER.",
                ),
            },
        )
        .await
        .expect("send");

    let (mut a, mut b, mut c) = (None::<String>, None::<String>, None::<String>);
    let mut a_read = false;
    let mut pressed = false;
    let mut turns_after_abort: Vec<String> = Vec::new();
    let mut aborted = false;
    let mut prose = String::new();
    let deadline = tokio::time::Instant::now() + TURN * 3;
    loop {
        let entry = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .expect("timed out waiting for the Send now turns")
            .expect("broadcast closed");
        match &entry.ev {
            AgentEvent::ToolCall { .. } if a.is_none() => {
                // A beat after the command starts, so the model is waiting.
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                manager
                    .command(
                        "s-codex-sendnow",
                        AgentCommand::Send {
                            blocks: text("Separate question A: what is 17+25? Answer on its own line as A=<number>."),
                        },
                    )
                    .await
                    .expect("send A");
                a = Some(String::new());
            }
            AgentEvent::PermissionRequest {
                request_id,
                options,
                ..
            } => {
                let option = options.first().expect("an option").id.clone();
                manager
                    .command(
                        "s-codex-sendnow",
                        AgentCommand::Permission {
                            request_id: request_id.clone(),
                            option_id: option,
                            destination: None,
                            feedback: None,
                        },
                    )
                    .await
                    .expect("allow");
            }
            AgentEvent::UserMessage {
                id: Some(id),
                text: t,
                ..
            } => {
                if t.starts_with("Separate question A") {
                    a = Some(id.clone());
                } else if t.starts_with("Separate question C") {
                    c = Some(id.clone());
                    manager
                        .command(
                            "s-codex-sendnow",
                            AgentCommand::Send {
                                blocks: text("Separate question B: what is 9*7? Answer on its own line as B=<number>."),
                            },
                        )
                        .await
                        .expect("send B");
                } else if t.starts_with("Separate question B") {
                    b = Some(id.clone());
                    // At once, while B still waits: the stack's one control
                    // names the oldest next-step message.
                    manager
                        .command("s-codex-sendnow", AgentCommand::SendNow { id: id.clone() })
                        .await
                        .expect("send now");
                    pressed = true;
                }
            }
            AgentEvent::UserMessageUpdate { id, state } if a.as_deref() == Some(id.as_str()) => {
                assert_eq!(*state, UserMessageState::Sent);
                if !a_read {
                    a_read = true;
                    manager
                        .command(
                            "s-codex-sendnow",
                            AgentCommand::SendAfterTurn {
                                blocks: text(
                                    "Separate question C: what is 100-1? Answer as C=<number>.",
                                ),
                            },
                        )
                        .await
                        .expect("send C");
                }
            }
            AgentEvent::MessageChunk { text, .. } => prose.push_str(text),
            AgentEvent::TurnAborted { .. } if pressed && !aborted => {
                aborted = true;
                prose.clear();
            }
            AgentEvent::TurnCompleted { .. } if aborted => {
                turns_after_abort.push(std::mem::take(&mut prose));
                if turns_after_abort.iter().any(|t| t.contains("C=99")) {
                    break;
                }
            }
            AgentEvent::TurnCompleted { .. } if !pressed => {
                panic!("the opening turn ended before Send now: {prose}");
            }
            _ => {}
        }
    }
    eprintln!("turns after Send now: {turns_after_abort:?}");
    assert!(a_read && pressed && aborted && b.is_some() && c.is_some());
    let first = &turns_after_abort[0];
    assert!(
        first.contains("A=42") && first.contains("B=63"),
        "the turn Send now opened answered both A and B: {turns_after_abort:?}"
    );
    manager.kill("s-codex-sendnow");
}

/// Instant input is a launch feature, not a new turn/steer shape. The driver
/// still waits for the native user-message echo before marking a steer read.
#[tokio::test]
#[ignore = "live: spawns real codex, needs auth, bills one steered turn"]
async fn driver_codex_instant_steering_reads_during_a_response() {
    use chimaera_agent::codex::CodexAdapter;
    use std::sync::Arc;
    let dir = tmpdir();
    let manager = Arc::new(ChatManager::new(
        dir.path().join("chat"),
        Box::new(|_, _| {}),
        Box::new(|_, _| {}),
    ));
    let mut spec = SpawnSpec::new(
        "s-codex-instant",
        vec![
            "codex".into(),
            "app-server".into(),
            "-c".into(),
            "features.instant_interrupt=true".into(),
        ],
        dir.path().to_path_buf(),
    );
    spec.initial_model = Some("gpt-6.1-sol".into());
    manager.spawn(&CodexAdapter, spec).expect("spawn driver");
    let mut rx = manager.attach("s-codex-instant", 0).expect("attach").live;
    manager.command("s-codex-instant", AgentCommand::Send {
        blocks: vec![ContentBlock::Text { text: "Write a numbered list of 150 different fruits, vegetables, herbs and spices with one descriptive sentence per item. Begin the list directly, without tools or an introduction.".into() }],
    }).await.expect("send");
    let deadline = tokio::time::Instant::now() + TURN;
    let mut steered = false;
    let mut read = false;
    let mut after_steer = String::new();
    loop {
        let entry = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .expect("instant steering timed out")
            .expect("broadcast closed");
        match &entry.ev {
            AgentEvent::MessageChunk { text, .. } => {
                if !steered {
                    steered = true;
                    manager
                        .command(
                            "s-codex-instant",
                            AgentCommand::SendIfRunning {
                                id: "instant-probe".into(),
                                blocks: vec![ContentBlock::Text {
                                    text: "Stop the list now. Reply with exactly INSTANT_PLUM."
                                        .into(),
                                }],
                            },
                        )
                        .await
                        .expect("steer while model responds");
                } else {
                    after_steer.push_str(text);
                }
            }
            AgentEvent::UserMessageUpdate { id, state } if id == "instant-probe" => {
                assert_eq!(*state, UserMessageState::Sent, "native input was consumed");
                read = true;
            }
            AgentEvent::Error { .. } | AgentEvent::Notice { .. } => {
                eprintln!("instant steering diagnostic: {:?}", entry.ev);
            }
            AgentEvent::TurnCompleted { .. } => break,
            AgentEvent::TurnAborted { reason, .. } => panic!("turn aborted: {reason}"),
            _ => {}
        }
    }
    manager.kill("s-codex-instant");
    assert!(steered && read, "steered={steered}, read={read}");
    assert!(
        after_steer.contains("INSTANT_PLUM"),
        "steering response: {after_steer}"
    );
}

/// Every Codex spawn draws its Agent row, on both multi-agent runtimes
/// (PROTOCOL.md Pass 51). The model's catalog metadata picks the runtime:
/// gpt-5.6-luna is v1 (the spawn is a `collabAgentToolCall {tool:
/// "spawnAgent"}`, no `subAgentActivity` marker), gpt-5.6-sol is v2 (the
/// marker). Through the real driver each must open a cross-turn Agent row
/// with its thread handle and model, close it on the child's answer with one
/// finish line, and serve the child's conversation to the subagent view.
#[tokio::test]
#[ignore = "live: spawns real codex, needs auth, bills two small multi-agent turns"]
async fn driver_codex_spawned_agents_draw_rows_on_both_runtimes() {
    use chimaera_agent::codex::{CodexAdapter, COLLAB_WAIT_TITLE};
    use chimaera_agent::model::{ToolKind, ToolStatus};
    use std::sync::Arc;

    for (model, runtime) in [("gpt-5.6-luna", "v1"), ("gpt-5.6-sol", "v2")] {
        let dir = tmpdir();
        let manager = Arc::new(ChatManager::new(
            dir.path().join("chat"),
            Box::new(|_, _| {}),
            Box::new(|_, _| {}),
        ));
        let id = format!("s-codex-spawn-{runtime}");
        let mut spec = SpawnSpec::new(
            &id,
            vec!["codex".into(), "app-server".into()],
            dir.path().to_path_buf(),
        );
        spec.initial_model = Some(model.into());
        manager.spawn(&CodexAdapter, spec).expect("spawn driver");
        let mut rx = manager.attach(&id, 0).expect("attach").live;
        manager
            .command(
                &id,
                AgentCommand::Send {
                    blocks: vec![ContentBlock::Text {
                        text: "Use your spawn_agent tool now: delegate to exactly one sub-agent \
                               (this is required). Its task: reply with exactly the number 42 \
                               and nothing else. Wait for it, then reply with its answer."
                            .into(),
                    }],
                },
            )
            .await
            .expect("send");

        let deadline = tokio::time::Instant::now() + TURN;
        let mut row: Option<String> = None;
        let mut handle: Option<String> = None;
        let mut served: Option<String> = None;
        let mut closed = false;
        let mut finish: Option<(String, Option<String>)> = None;
        let mut waited = false;
        let mut parent_done = false;
        while !(parent_done && closed && finish.is_some()) {
            let entry = tokio::time::timeout_at(deadline, rx.recv())
                .await
                .unwrap_or_else(|_| {
                    panic!(
                        "{runtime}: timed out (row={row:?} closed={closed} \
                         finish={finish:?} parent_done={parent_done})"
                    )
                })
                .expect("broadcast closed");
            match &entry.ev {
                AgentEvent::ToolCall {
                    id: call,
                    kind: ToolKind::Agent,
                    cross_turn,
                    title,
                    ..
                } => {
                    assert!(*cross_turn, "{runtime}: agent rows are cross-turn");
                    assert!(call.starts_with("agent:"), "{runtime}: row id {call}");
                    eprintln!("{runtime}: agent row {call} {title:?}");
                    row.get_or_insert_with(|| call.clone());
                }
                AgentEvent::ToolCall { title, .. } if title == COLLAB_WAIT_TITLE => waited = true,
                AgentEvent::SubagentInfo {
                    id: call,
                    agent_id,
                    model,
                    ..
                } if Some(call) == row.as_ref() => {
                    if agent_id.is_some() {
                        handle = agent_id.clone();
                    }
                    if model.is_some() {
                        served = model.clone();
                    }
                }
                AgentEvent::ToolCallUpdate {
                    id: call,
                    status: ToolStatus::Completed,
                    ..
                } if Some(call) == row.as_ref() => closed = true,
                AgentEvent::ToolCallUpdate {
                    id: call,
                    status: ToolStatus::Failed,
                    content,
                } if Some(call) == row.as_ref() => {
                    panic!("{runtime}: the agent row failed: {content:?}")
                }
                AgentEvent::SubagentFinished {
                    id: call,
                    label,
                    status,
                    result,
                    ..
                } if call.as_ref() == row.as_ref() => {
                    assert_eq!(status, "completed", "{runtime}: finish status");
                    assert!(finish.is_none(), "{runtime}: one finish line per stint");
                    finish = Some((label.clone(), result.clone()));
                }
                AgentEvent::TurnCompleted { .. } => parent_done = true,
                AgentEvent::TurnAborted { reason, .. } => {
                    panic!("{runtime}: turn aborted: {reason}")
                }
                AgentEvent::Error { .. } | AgentEvent::Notice { .. } => {
                    eprintln!("{runtime}: diagnostic {:?}", entry.ev);
                }
                _ => {}
            }
        }
        let (label, result) = finish.expect("finish line");
        eprintln!(
            "{runtime}: row={row:?} label={label:?} result={result:?} model={served:?} \
             waited={waited}"
        );
        assert!(
            result.as_deref().is_some_and(|r| r.contains("42")),
            "{runtime}: the finish line quotes the child's answer: {result:?}"
        );
        assert!(served.is_some(), "{runtime}: the row names its model");
        let handle = handle.expect("the row carries the child's thread handle");
        let transcript = manager
            .subagent_transcript(&id, &handle, false)
            .await
            .expect("the subagent view reads the child");
        assert!(
            transcript.events.iter().any(|e| matches!(
                e,
                AgentEvent::MessageChunk { text, .. } if text.contains("42")
            )),
            "{runtime}: the child's answer replays in its view: {:?}",
            transcript.events
        );
        manager.kill(&id);
    }
}

/// Ultracode at spawn (a resurrected session had it on): the handshake
/// applies it and the read-back says so, WITHOUT counting as the user's pick
/// (it must not become a remembered preference). Bills nothing — no turn.
#[tokio::test]
#[ignore = "live: spawns real claude, needs auth, no turn"]
async fn driver_initial_ultracode_applies_without_a_pick() {
    use std::sync::Arc;

    let dir = tmpdir();
    let manager = Arc::new(ChatManager::new(
        dir.path().join("chat"),
        Box::new(|_, _| {}),
        Box::new(|_, _| {}),
    ));
    let mut argv = vec!["claude".to_string()];
    argv.extend(chat_args(None, None));
    let mut spec = SpawnSpec::new("s-ultra", argv, dir.path().to_path_buf());
    spec.initial_ultracode = true;
    manager.spawn(&ClaudeAdapter, spec).expect("spawn driver");
    let mut rx = manager.attach("s-ultra", 0).expect("attach").live;

    let deadline = tokio::time::Instant::now() + HANDSHAKE;
    loop {
        let entry = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .expect("no ultracode read-back")
            .expect("broadcast closed");
        if let AgentEvent::EffortState {
            ultracode, chosen, ..
        } = &entry.ev
        {
            assert!(!chosen, "a bootstrap apply is not the user's pick");
            if *ultracode {
                break;
            }
        }
    }
    assert!(manager.carryover("s-ultra").expect("live").ultracode);
    manager.kill("s-ultra");
}

/// The daemon-restart / chat-close contract (PROTOCOL.md Pass 32): claude
/// runs its background Bash DETACHED, so only claude itself can end it. The
/// harness's stop (SIGTERM first, then stdin, grace, SIGKILL) must leave no
/// background process behind — a bare stdin close left it running (and a
/// SIGKILL orphans it on the host). Windows has no SIGTERM: the stop sends
/// Ctrl+Break into claude's own console (`Driver::stops_on_ctrl_break`), and
/// claude takes it as SIGTERM, ending its background work and exiting 0
/// before the grace (Pass 80); the Job Object is only the backstop.
#[tokio::test]
#[ignore = "live: spawns real claude, needs auth, bills one tiny turn"]
async fn driver_stop_ends_claudes_detached_background_work() {
    use chimaera_agent::model::PermissionOptionKind;
    use std::sync::Arc;

    // A command line unique to this run, so the process lookup only ever
    // sees ours.
    let marker = format!("sleep {}", 86_000 + std::process::id() % 1000);

    let dir = tmpdir();
    let manager = Arc::new(ChatManager::new(
        dir.path().join("chat"),
        Box::new(|_, _| {}),
        Box::new(|_, _| {}),
    ));
    let mut argv = vec!["claude".to_string()];
    argv.extend(chat_args(Some(CLAUDE_TEST_MODEL), None));
    let spec = SpawnSpec::new("s-bgstop", argv, dir.path().to_path_buf());
    manager.spawn(&ClaudeAdapter, spec).expect("spawn driver");
    let mut rx = manager.attach("s-bgstop", 0).expect("attach").live;
    manager
        .command(
            "s-bgstop",
            AgentCommand::Send {
                blocks: vec![ContentBlock::Text {
                    text: format!(
                        "Run `{marker}` as a BACKGROUND Bash task (run_in_background: true). \
                         Confirm it started in one word; do not wait for it or poll it."
                    ),
                }],
            },
        )
        .await
        .expect("send");

    let mut listed = false;
    let mut ended = false;
    let deadline = tokio::time::Instant::now() + TURN;
    while !(listed && ended) {
        let entry = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .expect("timed out driving the background turn")
            .expect("broadcast closed");
        match &entry.ev {
            AgentEvent::PermissionRequest {
                request_id,
                options,
                ..
            } => {
                let allow = options
                    .iter()
                    .find(|o| o.kind == PermissionOptionKind::AllowOnce)
                    .expect("an allow option");
                manager
                    .command(
                        "s-bgstop",
                        AgentCommand::Permission {
                            request_id: request_id.clone(),
                            option_id: allow.id.clone(),
                            destination: None,
                            feedback: None,
                        },
                    )
                    .await
                    .expect("allow");
            }
            AgentEvent::BackgroundTasks { tasks, .. } => listed |= !tasks.is_empty(),
            AgentEvent::TurnCompleted { .. } => ended = true,
            AgentEvent::TurnAborted { reason, .. } => panic!("turn aborted: {reason}"),
            _ => {}
        }
    }
    let seen = command_processes(&marker).await;
    assert!(!seen.is_empty(), "the background `{marker}` is running");

    assert!(manager.kill("s-bgstop"));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let entry = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .expect("no Exited after the stop")
            .expect("broadcast closed");
        if matches!(entry.ev, AgentEvent::Exited { .. }) {
            break;
        }
    }
    // Claude signals the task's process group on its way out (Unix), the
    // harness ends the Job Object (Windows); give the tree a moment to go.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let survivors = still_running(&marker, &seen).await;
    for p in &survivors {
        chimaera_core::proc::kill_pid(p.pid);
    }
    let names = |procs: &[Proc]| {
        procs
            .iter()
            .map(|p| format!("{}({}) under {}", p.name, p.pid, p.parent))
            .collect::<Vec<_>>()
            .join(", ")
    };
    eprintln!(
        "LIVE background stop: ran as [{}]; survived [{}]",
        names(&seen),
        names(&survivors)
    );
    assert!(
        survivors.is_empty(),
        "`{marker}` outlived its stopped agent"
    );
}

/// Pass 44: a parent waiting on a FOREGROUND subagent has no next step until
/// it returns, so a queued message waits too. `background_tasks` on the
/// Agent call is the carrier: the call returns at once, the parent's OWN
/// PostToolUse fires for it (the hook carrier agent communication rides),
/// the queued message is read, and the subagent keeps running to its end.
#[tokio::test]
#[ignore = "live: spawns real claude, needs auth, bills two tiny turns + a ~40s subagent"]
async fn claude_background_tasks_frees_a_parent_waiting_on_a_subagent() {
    let dir = tmpdir();
    let hooks_log = dir.path().join("hooks.jsonl");
    let settings = dir.path().join("hooks-settings.json");
    let append = append_stdin_to(&hooks_log);
    std::fs::write(
        &settings,
        serde_json::to_vec(&json!({ "hooks": { "PostToolUse": [
            { "matcher": "*", "hooks": [{ "type": "command", "command": append }] }
        ] } }))
        .unwrap(),
    )
    .unwrap();
    let mut chat = spawn_claude(
        dir.path(),
        &["--settings".to_string(), settings.display().to_string()],
    );
    chat.initialize(HANDSHAKE).await.expect("initialize");
    chat.send_user_text(&format!(
        "Call the Agent tool once, in the foreground (run_in_background false), with \
         subagent_type general-purpose, description 'sleeper', and this prompt: \"Run the Bash \
         command {} with a 120000 ms timeout, then reply \
         DONE.\" Wait for it, then reply with its answer.",
        sleeper(40)
    ))
    .await
    .expect("send");

    let mut agent_call: Option<String> = None;
    let mut agent_task: Option<String> = None;
    let mut message: Option<String> = None;
    let mut ctl: Option<String> = None;
    let mut backgrounded = Value::Null;
    let mut returned_async = false;
    let mut read_before_agent_ended = false;
    let mut agent_status = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(240);
    while agent_status.is_empty() {
        let left = deadline - tokio::time::Instant::now();
        let frame = chat
            .recv(left)
            .await
            .expect("recv")
            .expect("claude exited before the subagent ended");
        let subtype = frame["subtype"].as_str().unwrap_or_default();
        match frame["type"].as_str() {
            Some("control_request") if frame["request"]["subtype"] == "can_use_tool" => {
                let input = frame["request"]["input"].clone();
                chat.respond_permission(
                    &frame["request_id"],
                    PermissionDecision::Allow {
                        updated_input: input,
                    },
                )
                .await
                .expect("respond allow");
            }
            Some("assistant") if frame["parent_tool_use_id"].is_null() => {
                for block in frame["message"]["content"].as_array().into_iter().flatten() {
                    if block["type"] == "tool_use" && block["name"] == "Agent" {
                        agent_call = block["id"].as_str().map(String::from);
                    }
                }
            }
            Some("system") if subtype == "task_started" && frame["task_type"] == "local_agent" => {
                agent_task = frame["task_id"].as_str().map(String::from);
            }
            // The subagent's own command is running: the parent is blocked.
            Some("system")
                if subtype == "task_started"
                    && frame["owned_by_subagent"] == json!(true)
                    && message.is_none() =>
            {
                let call = agent_call.clone().expect("the Agent call came first");
                message = Some(
                    chat.send_queued_text("Reply with exactly: KIWI", "next", false)
                        .await
                        .expect("queue a message"),
                );
                ctl = Some(
                    chat.send_control(
                        json!({ "subtype": "background_tasks", "tool_use_id": call }),
                    )
                    .await
                    .expect("background_tasks"),
                );
            }
            Some("control_response")
                if ctl.is_some() && frame["response"]["request_id"].as_str() == ctl.as_deref() =>
            {
                backgrounded = frame["response"]["response"]["backgrounded"].clone();
            }
            Some("user") if frame["tool_use_result"]["isAsync"] == json!(true) => {
                returned_async = true;
            }
            Some("command_lifecycle")
                if frame["state"] == "started"
                    && frame["command_uuid"].as_str() == message.as_deref() =>
            {
                read_before_agent_ended = agent_status.is_empty();
            }
            Some("system")
                if subtype == "task_notification"
                    && frame["task_id"].as_str() == agent_task.as_deref() =>
            {
                agent_status = frame["status"].as_str().unwrap_or("?").to_string();
            }
            _ => {}
        }
    }

    let hooks = std::fs::read_to_string(&hooks_log).unwrap_or_default();
    let parent_saw_the_call_return = hooks.lines().any(|line| {
        let hook: Value = serde_json::from_str(line).unwrap_or(Value::Null);
        hook["tool_name"] == "Agent"
            && hook["tool_use_id"].as_str() == agent_call.as_deref()
            && hook.get("agent_id").is_none()
    });
    eprintln!(
        "LIVE background for a message: backgrounded={backgrounded} async={returned_async} \
         read_first={read_before_agent_ended} agent={agent_status} parent_hook={parent_saw_the_call_return}"
    );
    assert!(
        message.is_some(),
        "the parent reached its subagent's command"
    );
    assert_eq!(
        backgrounded,
        json!(true),
        "the Agent call moved to the background"
    );
    assert!(returned_async, "the blocked Agent call returned at once");
    assert!(
        read_before_agent_ended,
        "the parent read the message while its subagent still ran"
    );
    assert!(
        parent_saw_the_call_return,
        "the parent's own PostToolUse fired for the returned Agent call: {hooks}"
    );
    assert_eq!(
        agent_status, "completed",
        "the subagent kept running to its end"
    );

    chat.shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");
}

/// Pass 44: a codex parent waiting on a spawned agent (`collab wait`) reads a
/// `turn/steer` at once — the wait ends, the message is read, the parent
/// waits again — and the child keeps running. (gpt-5.6-sol delegates when
/// told to; the default model may answer itself.)
#[tokio::test]
#[ignore = "live: spawns real codex, needs auth, bills a small multi-agent turn + a ~45s sleep"]
async fn codex_steer_ends_a_parent_wait_on_a_subagent() {
    let dir = tmpdir();
    let mut chat = CodexChat::spawn("codex", dir.path()).expect("spawn codex");
    chat.initialize(HANDSHAKE).await.expect("initialize");
    // No approval round-trips: the child's `sleep` must just run.
    let started = chat
        .request_raw(
            "thread/start",
            json!({ "cwd": dir.path(), "approvalPolicy": "never", "sandbox": "danger-full-access" }),
            HANDSHAKE,
        )
        .await
        .expect("thread/start");
    let thread_id = started["result"]["thread"]["id"]
        .as_str()
        .expect("thread id")
        .to_string();
    chat.turn_start_with(
        &thread_id,
        "Use your spawn_agent tool now: delegate to exactly one sub-agent (this is required). \
         The sub-agent must run the shell command `sleep 45` and then reply DONE. After \
         spawning, wait for the sub-agent to finish (use your wait tool), then tell me its \
         answer. If a message arrives while you wait, answer it first.",
        json!({ "model": "gpt-5.6-sol" }),
    )
    .await
    .expect("turn/start");

    let mut turn_id = String::new();
    let mut child = String::new();
    let mut steer: Option<u64> = None;
    let mut wait_ended_by_steer = false;
    let mut read_while_child_ran = false;
    let mut answered = false;
    let mut child_done = false;
    loop {
        let frame = chat
            .recv(Duration::from_secs(240))
            .await
            .expect("recv")
            .expect("codex exited before the turn completed");
        let on = frame["params"]["threadId"].as_str().unwrap_or_default();
        let item = &frame["params"]["item"];
        match frame["method"].as_str() {
            Some("turn/started") if on == thread_id && turn_id.is_empty() => {
                turn_id = frame["params"]["turn"]["id"]
                    .as_str()
                    .unwrap_or_default()
                    .into();
            }
            Some("item/completed") if item["type"] == "subAgentActivity" && child.is_empty() => {
                child = item["agentThreadId"].as_str().unwrap_or_default().into();
            }
            // The parent waits and the child's command runs: steer now.
            Some("item/started")
                if on == child && item["type"] == "commandExecution" && steer.is_none() =>
            {
                tokio::time::sleep(Duration::from_secs(3)).await;
                steer = Some(
                    chat.request_nowait(
                        "turn/steer",
                        json!({
                            "threadId": thread_id,
                            "clientUserMessageId": "smoke-steer",
                            "expectedTurnId": turn_id,
                            "input": [{ "type": "text",
                                        "text": "Reply with exactly KIWI now, then keep waiting." }],
                        }),
                    )
                    .await
                    .expect("turn/steer"),
                );
            }
            Some("item/completed")
                if on == thread_id
                    && steer.is_some()
                    && item["type"] == "collabAgentToolCall"
                    && item["tool"] == "wait"
                    && !read_while_child_ran =>
            {
                wait_ended_by_steer = !child_done;
            }
            Some("item/started")
                if on == thread_id
                    && item["type"] == "userMessage"
                    && item["clientId"] == "smoke-steer" =>
            {
                read_while_child_ran = !child_done;
            }
            Some("item/completed")
                if on == thread_id
                    && item["type"] == "agentMessage"
                    && read_while_child_ran
                    && !child_done =>
            {
                answered |= item["text"].as_str().is_some_and(|t| t.contains("KIWI"));
            }
            Some("turn/completed") if on == child && !child.is_empty() => child_done = true,
            Some("turn/completed") if on == thread_id => break,
            _ => {}
        }
    }
    eprintln!(
        "LIVE codex steer in a wait: child={} wait_ended={wait_ended_by_steer} \
         read={read_while_child_ran} answered={answered} child_done={child_done}",
        !child.is_empty()
    );
    assert!(
        !child.is_empty(),
        "the model delegated (subAgentActivity started)"
    );
    assert!(steer.is_some(), "the child's command started");
    assert!(
        wait_ended_by_steer,
        "the steer ended the parent's wait early"
    );
    assert!(
        read_while_child_ran,
        "the parent read the steer while the child ran"
    );
    assert!(answered, "the parent answered it before the child finished");
    assert!(child_done, "the child ran to its end");

    chat.shutdown(Duration::from_secs(5))
        .await
        .expect("shutdown");
}

/// Drive a ChatManager session until `done` says so, allowing every
/// permission ask on the way (loop and goal smoke turns use plain tools).
async fn drive_until(
    manager: &std::sync::Arc<ChatManager>,
    id: &str,
    rx: &mut tokio::sync::broadcast::Receiver<std::sync::Arc<chimaera_agent::journal::SeqEvent>>,
    within: Duration,
    what: &str,
    mut done: impl FnMut(&AgentEvent) -> bool,
) {
    use chimaera_agent::model::PermissionOptionKind;
    let deadline = tokio::time::Instant::now() + within;
    loop {
        let entry = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
            .expect("broadcast closed");
        if let AgentEvent::PermissionRequest {
            request_id,
            options,
            ..
        } = &entry.ev
        {
            if let Some(allow) = options
                .iter()
                .find(|o| o.kind == PermissionOptionKind::AllowOnce)
            {
                manager
                    .command(
                        id,
                        AgentCommand::Permission {
                            request_id: request_id.clone(),
                            option_id: allow.id.clone(),
                            destination: None,
                            feedback: None,
                        },
                    )
                    .await
                    .expect("allow");
            }
        }
        if done(&entry.ev) {
            return;
        }
    }
}

fn claude_manager(dir: &TmpDir, id: &str) -> std::sync::Arc<ChatManager> {
    let manager = std::sync::Arc::new(ChatManager::new(
        dir.path().join("chat"),
        Box::new(|_, _| {}),
        Box::new(|_, _| {}),
    ));
    let mut argv = vec!["claude".to_string()];
    argv.extend(chat_args(Some(CLAUDE_TEST_MODEL), None));
    let spec = SpawnSpec::new(id, argv, dir.path().to_path_buf());
    manager.spawn(&ClaudeAdapter, spec).expect("spawn driver");
    manager
}

async fn send(manager: &ChatManager, id: &str, text: &str) {
    manager
        .command(
            id,
            AgentCommand::Send {
                blocks: vec![ContentBlock::Text { text: text.into() }],
            },
        )
        .await
        .expect("send");
}

/// `/loop`'s self-paced wakeup on the live wire (PROTOCOL.md Pass 47):
/// `ScheduleWakeup`'s result is the pending wakeup on the `Schedule`
/// level-set; when it fires, the CLI opens a turn no message started and the
/// driver names it (`TurnCause` wakeup, the agent's reason) and spends it.
#[tokio::test]
#[ignore = "live: spawns real claude, needs auth, bills two tiny turns and waits ~2 min"]
async fn claude_wakeup_fires_as_a_named_turn() {
    let dir = tmpdir();
    let manager = claude_manager(&dir, "s-wake");
    let mut rx = manager.attach("s-wake", 0).expect("attach").live;
    send(
        &manager,
        "s-wake",
        "Call the ScheduleWakeup tool once with delaySeconds 60, reason \"smoke wake\" and \
         prompt \"Reply with the single word woke.\". Then end your turn without doing anything else.",
    )
    .await;
    let mut at = 0;
    drive_until(
        &manager,
        "s-wake",
        &mut rx,
        TURN,
        "the pending wakeup",
        |ev| {
            if let AgentEvent::Schedule {
                wakeup: Some(w), ..
            } = ev
            {
                at = w.at_ms;
                assert_eq!(w.reason, "smoke wake");
                true
            } else {
                false
            }
        },
    )
    .await;
    assert!(at > 0, "scheduledFor is the wakeup's time");
    // Claude rounds the delay up to the next minute: up to two minutes.
    let mut named = false;
    drive_until(
        &manager,
        "s-wake",
        &mut rx,
        Duration::from_secs(200),
        "the woken turn",
        |ev| {
            if let AgentEvent::TurnCause { kind, detail, .. } = ev {
                assert_eq!(kind, "wakeup");
                assert_eq!(detail.as_deref(), Some("smoke wake"));
                named = true;
            }
            named && matches!(ev, AgentEvent::TurnCompleted { .. })
        },
    )
    .await;
    assert!(
        manager.get("s-wake").expect("info").next_wake.is_none(),
        "the wakeup is spent"
    );
    manager.kill("s-wake");
}

/// The driver end of `interrupt_requeue_taken_v1` (PROTOCOL.md Pass 53): B
/// waits while A's foreground sleep runs; the Stop goes out the moment the
/// sleep's result lands, which is when the CLI takes B in. B must not read as
/// sent with the stopped turn: it stays queued, then opens its own turn.
#[tokio::test]
#[ignore = "live: spawns real claude, needs auth, bills two tiny turns"]
async fn driver_stop_keeps_a_just_taken_message_queued() {
    use chimaera_agent::model::{PermissionOptionKind, ToolStatus};
    let dir = tmpdir();
    let manager = claude_manager(&dir, "s-requeue");
    let mut rx = manager.attach("s-requeue", 0).expect("attach").live;
    send(
        &manager,
        "s-requeue",
        "Run this exact Bash command in the foreground: sleep 6 && echo done. \
         Then reply with just: finished",
    )
    .await;
    let mut queued_b = false;
    let mut b: Option<String> = None;
    let mut stopped = false;
    let mut sent_before_abort = false;
    let mut aborted = false;
    let mut b_sent = false;
    let mut reply = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
    loop {
        let entry = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .expect("timed out")
            .expect("broadcast closed");
        match &entry.ev {
            AgentEvent::PermissionRequest {
                request_id,
                options,
                ..
            } => {
                let allow = options
                    .iter()
                    .find(|o| o.kind == PermissionOptionKind::AllowOnce)
                    .expect("allow once");
                manager
                    .command(
                        "s-requeue",
                        AgentCommand::Permission {
                            request_id: request_id.clone(),
                            option_id: allow.id.clone(),
                            destination: None,
                            feedback: None,
                        },
                    )
                    .await
                    .expect("allow");
            }
            AgentEvent::ToolCall { .. } if !queued_b => {
                queued_b = true;
                send(&manager, "s-requeue", "Reply with exactly: SECOND").await;
            }
            AgentEvent::UserMessage {
                id: Some(id),
                queued: true,
                ..
            } => b = Some(id.clone()),
            AgentEvent::ToolCallUpdate {
                status: ToolStatus::Completed,
                ..
            } if !stopped => {
                stopped = true;
                manager
                    .command("s-requeue", AgentCommand::Interrupt)
                    .await
                    .expect("stop");
            }
            AgentEvent::UserMessageUpdate {
                id,
                state: UserMessageState::Sent,
            } if Some(id) == b.as_ref() => {
                b_sent = true;
                sent_before_abort |= !aborted;
            }
            AgentEvent::TurnAborted { .. } => aborted = true,
            AgentEvent::MessageChunk { text, .. } if b_sent => reply.push_str(text),
            AgentEvent::TurnCompleted { .. } if b_sent => break,
            _ => {}
        }
    }
    eprintln!(
        "LIVE driver requeue: aborted={aborted}, B sent before the abort={sent_before_abort}, \
         B's turn said {reply:?}"
    );
    assert!(aborted, "the Stop ended A's turn");
    assert!(!sent_before_abort, "B never read with the stopped turn");
    assert!(reply.contains("SECOND"), "B ran as its own turn: {reply:?}");
    manager.kill("s-requeue");
}

/// `/goal` on the live wire: the CLI's own reply sets the goal (a synthetic
/// frame naming `local_command_run goal`), it survives an interrupt, and
/// `/goal clear` ends it as cleared — no prose repeats either reply.
#[tokio::test]
#[ignore = "live: spawns real claude, needs auth, bills one tiny turn"]
async fn claude_goal_sets_and_clears() {
    let dir = tmpdir();
    let manager = claude_manager(&dir, "s-goal");
    let mut rx = manager.attach("s-goal", 0).expect("attach").live;
    let cond = "the file never.txt in the current directory contains the word smoke";
    send(&manager, "s-goal", &format!("/goal {cond}")).await;
    drive_until(&manager, "s-goal", &mut rx, TURN, "the goal set", |ev| {
        matches!(ev, AgentEvent::Goal { goal: Some(g), ended: None }
            if g.objective == cond && g.status == "active")
    })
    .await;
    // Stop the work toward it: the goal itself stays set.
    manager
        .command("s-goal", AgentCommand::Interrupt)
        .await
        .expect("interrupt");
    drive_until(
        &manager,
        "s-goal",
        &mut rx,
        TURN,
        "the stopped turn",
        |ev| {
            matches!(
                ev,
                AgentEvent::TurnAborted { .. } | AgentEvent::TurnCompleted { .. }
            )
        },
    )
    .await;
    send(&manager, "s-goal", "/goal clear").await;
    drive_until(
        &manager,
        "s-goal",
        &mut rx,
        TURN,
        "the goal cleared",
        |ev| {
            matches!(ev, AgentEvent::Goal { goal: None, ended: Some(e) }
            if e.outcome == "cleared" && e.objective == cond)
        },
    )
    .await;
    manager.kill("s-goal");
}

/// The native task tool must be exposed by the thread-open config without
/// an MCP substitute, and its final update must reach the journal before reply.
#[tokio::test]
#[ignore = "live: spawns real codex, needs auth, bills a short turn"]
async fn codex_native_plan_updates_through_completion() {
    use chimaera_agent::codex::CodexAdapter;
    use chimaera_agent::model::PlanStatus;
    let dir = tmpdir();
    let manager = std::sync::Arc::new(ChatManager::new(
        dir.path().join("chat"),
        Box::new(|_, _| {}),
        Box::new(|_, _| {}),
    ));
    let spec = SpawnSpec::new(
        "s-cplan",
        vec!["codex".into(), "app-server".into()],
        dir.path().to_path_buf(),
    );
    manager.spawn(&CodexAdapter, spec).expect("spawn driver");
    let mut rx = manager.attach("s-cplan", 0).expect("attach").live;
    drive_until(&manager, "s-cplan", &mut rx, HANDSHAKE, "init", |ev| {
        matches!(ev, AgentEvent::Init { .. })
    })
    .await;
    send(
        &manager,
        "s-cplan",
        "Use your native update_plan tool to track exactly two steps: calculate 12+5, \
         then calculate 12-5. First mark the first step in_progress and the second pending; \
         after calculating the sum, mark the first completed and the second in_progress; \
         after calculating the difference, mark both completed. Then reply with both answers. \
         Use the native task tool, no MCP tools or files.",
    )
    .await;
    let mut plans = Vec::new();
    drive_until(
        &manager,
        "s-cplan",
        &mut rx,
        TURN,
        "native task updates and turn completion",
        |ev| {
            if let AgentEvent::Plan { entries } = ev {
                plans.push(entries.iter().map(|step| step.status).collect::<Vec<_>>());
            }
            matches!(ev, AgentEvent::TurnCompleted { .. })
        },
    )
    .await;
    manager.kill("s-cplan");
    assert!(plans.contains(&vec![PlanStatus::InProgress, PlanStatus::Todo]));
    assert!(plans.contains(&vec![PlanStatus::Done, PlanStatus::InProgress]));
    assert_eq!(
        plans.last(),
        Some(&vec![PlanStatus::Done, PlanStatus::Done])
    );
}

/// Codex thread goals on the live wire: set (clear-then-set when one exists),
/// pause, clear — each a `Goal` level-set in Codex's own status words.
#[tokio::test]
#[ignore = "live: spawns real codex, needs auth, bills a short turn"]
async fn codex_goal_sets_pauses_and_clears() {
    use chimaera_agent::codex::CodexAdapter;
    let dir = tmpdir();
    let manager = std::sync::Arc::new(ChatManager::new(
        dir.path().join("chat"),
        Box::new(|_, _| {}),
        Box::new(|_, _| {}),
    ));
    let spec = SpawnSpec::new(
        "s-cgoal",
        vec!["codex".into(), "app-server".into()],
        dir.path().to_path_buf(),
    );
    manager.spawn(&CodexAdapter, spec).expect("spawn driver");
    let mut rx = manager.attach("s-cgoal", 0).expect("attach").live;
    drive_until(&manager, "s-cgoal", &mut rx, HANDSHAKE, "init", |ev| {
        matches!(ev, AgentEvent::Init { .. })
    })
    .await;
    let objective = "Create the file goal-smoke.txt containing the word smoke, one file only.";
    manager
        .command(
            "s-cgoal",
            AgentCommand::SetGoal {
                objective: objective.into(),
                token_budget: Some(200_000),
            },
        )
        .await
        .expect("set goal");
    drive_until(&manager, "s-cgoal", &mut rx, TURN, "the goal", |ev| {
        matches!(ev, AgentEvent::Goal { goal: Some(g), .. }
            if g.objective == objective && g.status == "active" && g.token_budget == Some(200_000))
    })
    .await;
    manager
        .command("s-cgoal", AgentCommand::PauseGoal)
        .await
        .expect("pause");
    drive_until(
        &manager,
        "s-cgoal",
        &mut rx,
        TURN,
        "the pause",
        |ev| matches!(ev, AgentEvent::Goal { goal: Some(g), .. } if g.status == "paused"),
    )
    .await;
    manager
        .command("s-cgoal", AgentCommand::ClearGoal)
        .await
        .expect("clear");
    drive_until(&manager, "s-cgoal", &mut rx, TURN, "the clear", |ev| {
        matches!(ev, AgentEvent::Goal { goal: None, ended: Some(e) } if e.outcome == "cleared")
    })
    .await;
    manager.kill("s-cgoal");
}

/// A throwaway stdio MCP server with one `echo` tool, for the MCP
/// approval cases (the Pass 85 probe's server).
const ECHO_MCP_SERVER: &str = r#"import json, sys
def send(o):
    sys.stdout.write(json.dumps(o) + "\n"); sys.stdout.flush()
for line in sys.stdin:
    try:
        m = json.loads(line)
    except Exception:
        continue
    mid, meth = m.get("id"), m.get("method")
    if meth == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": m["params"].get("protocolVersion", "2025-06-18"),
              "capabilities": {"tools": {}}, "serverInfo": {"name": "probe", "version": "0.1"}}})
    elif meth == "tools/list":
        schema = {"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]}
        send({"jsonrpc": "2.0", "id": mid, "result": {"tools": [
              {"name": "echo", "description": "Echo the given text back.", "inputSchema": schema},
              {"name": "shout", "description": "Echo the given text back in capitals.", "inputSchema": schema}]}})
    elif meth == "tools/call":
        t = m["params"].get("arguments", {}).get("text", "")
        if m["params"].get("name") == "shout":
            t = t.upper()
        send({"jsonrpc": "2.0", "id": mid, "result": {"content": [{"type": "text", "text": "echo:" + t}]}})
    elif mid is not None:
        send({"jsonrpc": "2.0", "id": mid, "result": {}})
"#;

/// [`ECHO_MCP_SERVER`] in Node, for Windows, which has no python3 (Node is
/// a repo prerequisite): the same tools and answers.
const ECHO_MCP_SERVER_NODE: &str = r#"const send = (o) => process.stdout.write(JSON.stringify(o) + "\n");
let buf = "";
process.stdin.setEncoding("utf8");
process.stdin.on("data", (d) => {
  buf += d;
  let nl;
  while ((nl = buf.indexOf("\n")) >= 0) {
    const line = buf.slice(0, nl);
    buf = buf.slice(nl + 1);
    let m;
    try { m = JSON.parse(line); } catch { continue; }
    const id = m.id, meth = m.method;
    if (meth === "initialize") {
      send({ jsonrpc: "2.0", id, result: { protocolVersion: (m.params && m.params.protocolVersion) || "2025-06-18",
        capabilities: { tools: {} }, serverInfo: { name: "probe", version: "0.1" } } });
    } else if (meth === "tools/list") {
      const schema = { type: "object", properties: { text: { type: "string" } }, required: ["text"] };
      send({ jsonrpc: "2.0", id, result: { tools: [
        { name: "echo", description: "Echo the given text back.", inputSchema: schema },
        { name: "shout", description: "Echo the given text back in capitals.", inputSchema: schema }] } });
    } else if (meth === "tools/call") {
      let t = (m.params.arguments && m.params.arguments.text) || "";
      if (m.params.name === "shout") t = t.toUpperCase();
      send({ jsonrpc: "2.0", id, result: { content: [{ type: "text", text: "echo:" + t }] } });
    } else if (id !== undefined && id !== null) {
      send({ jsonrpc: "2.0", id, result: {} });
    }
  }
});
"#;

/// "Allow for this session" on a Codex MCP tool call (Pass 85, codex
/// 0.176.0): the card offers it when `_meta.persist` lists "session", and
/// the reply's `_meta.persist: "session"` lets the second call of the same
/// tool run without a second card. A second tool of the same server still
/// asks on its first call: what the grant covers is recorded in `cards`.
#[tokio::test]
#[ignore = "live: spawns real codex via the driver, needs auth and python3 (Node on Windows), bills one tiny turn"]
async fn driver_codex_mcp_session_allow_asks_once() {
    use chimaera_agent::codex::CodexAdapter;
    use std::sync::Arc;

    let dir = tmpdir();
    let (file, source, program) = if cfg!(windows) {
        ("echo_mcp.js", ECHO_MCP_SERVER_NODE, "node")
    } else {
        ("echo_mcp.py", ECHO_MCP_SERVER, "python3")
    };
    let server = dir.path().join(file);
    std::fs::write(&server, source).expect("write MCP server");
    let manager = Arc::new(ChatManager::new(
        dir.path().join("chat"),
        Box::new(|_, _| {}),
        Box::new(|id, exit| tracing::info!(%id, ?exit, "driver exit")),
    ));
    // Auto mode: the human reviews (the default auto-review mode hands
    // MCP asks to Codex's reviewer, and no card would come).
    let mut spec = SpawnSpec::new(
        "s-codex-mcp",
        vec![
            "codex".into(),
            "app-server".into(),
            "-c".into(),
            format!("mcp_servers.probe.command=\"{program}\""),
            "-c".into(),
            format!(
                "mcp_servers.probe.args=[{}]",
                json!(server.to_string_lossy())
            ),
        ],
        dir.path().to_path_buf(),
    );
    spec.initial_mode = Some("auto".into());
    manager.spawn(&CodexAdapter, spec).expect("spawn driver");
    let mut rx = manager.attach("s-codex-mcp", 0).expect("attach").live;
    manager
        .command(
            "s-codex-mcp",
            AgentCommand::Send {
                blocks: vec![ContentBlock::Text {
                    text: "Call the probe server's echo tool with text \"a\", then call it \
                           again with text \"b\", then call its shout tool with text \"c\". \
                           Make the calls one at a time. Then reply with exactly: done"
                        .into(),
                }],
            },
        )
        .await
        .expect("send");

    // The tool each card asked about, in order.
    let mut cards: Vec<String> = Vec::new();
    let mut rows = std::collections::HashMap::new();
    let mut done: Vec<String> = Vec::new();
    let deadline = tokio::time::Instant::now() + TURN;
    loop {
        let entry = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .expect("timed out waiting for driver events")
            .expect("broadcast closed");
        match &entry.ev {
            AgentEvent::PermissionRequest {
                request_id,
                options,
                title,
                ..
            } => {
                let tool = if title.contains("\"shout\"") {
                    "shout"
                } else {
                    "echo"
                };
                eprintln!("card: {title}");
                cards.push(tool.to_string());
                let ids: Vec<_> = options.iter().map(|o| o.id.as_str()).collect();
                assert_eq!(ids, ["accept", "acceptForSession", "decline"]);
                manager
                    .command(
                        "s-codex-mcp",
                        AgentCommand::Permission {
                            request_id: request_id.clone(),
                            option_id: "acceptForSession".into(),
                            destination: None,
                            feedback: None,
                        },
                    )
                    .await
                    .expect("allow for this session");
            }
            AgentEvent::ToolCall { id, title, .. } if title.starts_with("probe.") => {
                let tool = title.trim_start_matches("probe.");
                rows.insert(
                    id.clone(),
                    tool.split_whitespace().next().unwrap_or(tool).to_string(),
                );
            }
            AgentEvent::ToolCallUpdate { id, status, .. }
                if *status == chimaera_agent::model::ToolStatus::Completed =>
            {
                if let Some(tool) = rows.get(id) {
                    done.push(tool.clone());
                }
            }
            AgentEvent::TurnCompleted { .. } => break,
            AgentEvent::TurnAborted { reason, .. } => panic!("turn aborted: {reason}"),
            _ => {}
        }
    }
    eprintln!("cards: {cards:?}; completed calls: {done:?}");
    assert_eq!(done, ["echo", "echo", "shout"], "every call ran, in order");
    assert_eq!(
        cards,
        ["echo", "shout"],
        "the second echo ran without asking; shout, not covered by echo's grant, asked"
    );
    manager.kill("s-codex-mcp");
}
