//! A scripted stand-in for the claude CLI's stream-json surface, so driver
//! and registry tests run hermetically in CI (no network, no auth, no
//! billing). It speaks just enough of the live-verified protocol: the
//! initialize handshake, one canned turn with streaming deltas + a Bash
//! tool_use, a can_use_tool permission round-trip, and result frames (each
//! successful turn is followed by a `post_turn_summary` status line — the
//! live 2.1.207 order).
//! Back-to-back user frames queue natively (one content-bearing follow-up turn
//! each, after the running turn's) and an interrupt ends the turn with an
//! is_error result that drops the queue — mirroring the real CLI. The driver
//! HOLDS queued sends and flushes them only at a turn boundary, so it never
//! writes a frame mid-turn; the queue here only fills when the driver flushes
//! two-or-more held sends back-to-back and the CLI queues the later ones.
//!
//! Modes (argv[1]): `normal` (default), `background` (the turn backgrounds a
//! Bash task and then ENDS, leaving an idle turn with live background work —
//! the state the dashboard/rail "still working off-screen" cues render),
//! `question` (the turn asks an
//! AskUserQuestion instead of running a tool — ask-lifecycle tests), `plan`
//! (publishes a TodoWrite level-set and parks on ExitPlanMode approval),
//! `subagent` (parks a turn with one live Task row and progress), `showcase`
//! (one self-ending turn over every 2.1.281 transcript surface: reasoning,
//! narration, per-batch tool labels, a finished subagent, a background command
//! and a Monitor whose closes follow after `FAKE_SHOWCASE_SETTLE_MS`),
//! `narration` (one self-ending turn whose long narration block — two shell
//! commands in a fenced block — streams past the driver's hold before its
//! signature names it narration; `FAKE_NARRATION_FRAME=after` sends the
//! per-block assistant frame after `content_block_stop`, `none` omits it, and
//! `FAKE_NARRATION_DELAY_MS` paces the deltas for a live UI check), `hang`
//! (opens a turn, streams content, never ends it, and acks an interrupt with NO
//! result — the interrupt-watchdog recovery tests), `silent` (never answers —
//! handshake watchdog tests), `startup-hooks` (SessionStart hooks, held until
//! `FAKE_STARTUP_HOOK_RELEASE` exists when set), `die` (exit 3 immediately — spawn-crash tests),
//! `die-after-handshake` (answer initialize, print a diagnostic on stderr, exit
//! 2 — the post-update failure-at-birth tests), `artifacts` (self-ending turns
//! that really write files under the cwd — documents by Write, a figure, a
//! table and a report "by a shell command", one figure embedded in the prose —
//! so the made-this-turn gallery can be driven without billing; odd turns
//! touch documents only), `loop` (live 2.1.300 `/loop` and `/goal` frames: a
//! first message schedules a `ScheduleWakeup` that fires after
//! `FAKE_LOOP_DELAY_MS` as a turn opened by an unsent command, `FAKE_LOOP_TICKS`
//! times, plus an every-10-minutes `CronCreate` job; `/goal <cond>` sets a goal
//! and fails one check; `/goal clear` clears it; "Stop the loop." stops both;
//! a message with "everything" runs the `showcase` turn instead),
//! `resume-notice` (a resume that left a background shell unfinished, as
//! 2.1.337 frames it: the CLI closes the shell at startup and writes a
//! `result` for that, with no API call, before it reads the first message,
//! so the result lands between the message's `queued` and `started`; every
//! turn ends itself).
//!
//! `FAKE_REPLY_TEXT=<markdown>`: the canned turn says this instead of "hello".
//!
//! `FAKE_ENV_DUMP=<file>`: every start appends its arguments and its whole
//! environment to that file, so a live check can see what an agent spawn
//! was given (the environment prelude, the user's profile) without billing.

use std::io::{BufRead, Write};

use serde_json::{json, Value};

fn emit(value: Value) {
    let mut stdout = std::io::stdout().lock();
    let mut line = serde_json::to_vec(&value).expect("serialize");
    line.push(b'\n');
    stdout.write_all(&line).expect("stdout write");
    stdout.flush().expect("stdout flush");
}

/// The JSON file a `--settings <path>` argument names (the launcher passes
/// one per session), wherever it sits in argv.
fn flag_settings() -> Option<Value> {
    let args: Vec<String> = std::env::args().collect();
    let path = args.windows(2).find(|w| w[0] == "--settings")?[1].clone();
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn main() {
    dump_env();
    let mode = std::env::args().nth(1).unwrap_or_else(|| "normal".into());
    match mode.as_str() {
        "die" => std::process::exit(3),
        "silent" => {
            // Swallow stdin forever; say nothing (handshake must time out).
            let stdin = std::io::stdin().lock();
            for _ in stdin.lines() {}
            return;
        }
        _ => {}
    }

    // The real CLI's queueing state: mid-turn user frames wait their turn
    // (one result each after the running turn's), and an aborted turn drops
    // the queue with it.
    let mut turn_active = false;
    let mut queued = 0u32;
    // Background mode gives each turn its own task id, so a second prompt
    // adds to the live set rather than re-listing the same one.
    let mut turn_count = 0u32;
    // Session-scoped flag state, so an apply_flag_settings shows up in the
    // next get_settings read-back like the real CLI's.
    let mut ultracode = false;
    // Auto-compact as the real CLI resolves it (2.1.302): the `--settings`
    // flag layer's `autoCompactEnabled`, else the default (on); an
    // apply_flag_settings changes it for the session. Read back in
    // get_settings' merged `effective` view.
    let mut auto_compact = flag_settings()
        .and_then(|s| s["autoCompactEnabled"].as_bool())
        .unwrap_or(true);
    // Loop mode: set by "Stop the loop." so a pending wake never fires.
    let loop_stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));

    let stdin = std::io::stdin().lock();
    for line in stdin.lines() {
        let Ok(line) = line else { break };
        let Ok(frame) = serde_json::from_str::<Value>(&line) else {
            continue;
        };

        if frame["type"] == "control_request" && frame["request"]["subtype"] == "initialize" {
            if mode == "startup-hooks" {
                for id in ["hook-1", "hook-2"] {
                    emit(
                        json!({"type":"system","subtype":"hook_started","hook_id":id,"hook_name":"SessionStart:startup"}),
                    );
                }
                emit(
                    json!({"type":"system","subtype":"hook_response","hook_id":"hook-1","outcome":"success","stdout":"private hook context"}),
                );
                if let Some(release) = std::env::var_os("FAKE_STARTUP_HOOK_RELEASE") {
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
                    while !std::path::Path::new(&release).exists() {
                        assert!(
                            std::time::Instant::now() < deadline,
                            "startup hook not released"
                        );
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                } else {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                }
                emit(
                    json!({"type":"system","subtype":"hook_response","hook_id":"hook-2","outcome":"cancelled"}),
                );
            }
            // Live 2.1.337: it lands before the answer to `initialize`.
            if mode == "resume-notice" {
                emit(unfinished_shell_notification());
            }
            emit(json!({
                "type": "control_response",
                "response": {
                    "subtype": "success",
                    "request_id": frame["request_id"],
                    "response": {
                        "commands": [
                            { "name": "compact", "description": "Compact history" },
                        ],
                        // 2.1.259 initialize extras: the Remote Control offer
                        // and the seeded permission mode.
                        "remote_control_available": mode != "rc-unavailable",
                        "remote_control_auto_enable": false,
                        "current_permission_mode": "default",
                    },
                },
            }));
            // Failure-at-birth: the handshake succeeds, then the "updated"
            // binary crashes before serving anything — stderr is the only
            // diagnostic (the driver must preserve it).
            if mode == "die-after-handshake" {
                eprintln!("fake-claude: post-update crash (kaboom)");
                std::process::exit(2);
            }
        } else if frame["type"] == "user" {
            if turn_active {
                // Mid-turn frames queue natively in the real CLI; count them
                // so the scripted turn-end runs each as its own follow-up turn.
                queued += 1;
            } else {
                turn_active = true;
                match mode.as_str() {
                    "elicitation" => {
                        emit(
                            json!({"type":"system","subtype":"init","session_id":"fake-native-1","model":"fixture","tools":[],"mcp_servers":[]}),
                        );
                        let is_url = frame.to_string().contains("browser");
                        emit(
                            json!({"type":"control_request","request_id":"req-elicit","request":{
                                "subtype":"elicitation","mcp_server_name":"Fixture","message":"Configure the workspace report","mode":if is_url {"url"} else {"form"},
                                "url":if is_url {Some("http://localhost:8080/authorize")} else {None},
                                "requested_schema":{"type":"object","required":["name","count","enabled","profile"],"properties":{
                                    "name":{"type":"string","title":"Report name","minLength":1},
                                    "count":{"type":"integer","title":"Count","minimum":0,"maximum":10,"default":0},
                                    "enabled":{"type":"boolean","title":"Enabled","default":false},
                                    "tags":{"type":"array","title":"Topics","items":{"type":"string","enum":["alpha","beta"]}},
                                    "profile":{"type":"object","title":"Profile","required":["owner"],"properties":{"owner":{"type":"string","title":"Owner","minLength":1}}}
                                }}
                            }}),
                        );
                    }
                    "question" => run_question_turn(),
                    "plan" => run_plan_turn(),
                    "subagent" => run_subagent_turn(),
                    // A complete, self-ending turn over every 2.1.281
                    // transcript surface; its background closes follow.
                    "showcase" => {
                        run_showcase_turn();
                        turn_active = false;
                    }
                    // A self-ending turn whose long narration (commands in
                    // it) streams as thought before its signature says prose.
                    "narration" => {
                        run_narration_turn();
                        turn_active = false;
                    }
                    // Streams content, then never ends — the driver's interrupt
                    // watchdog is the only thing that can recover it.
                    "hang" => run_hang_turn(),
                    // Ends its own turn (no permission round-trip), so the
                    // session settles idle with the task still running.
                    "background" => {
                        run_background_turn(turn_count);
                        turn_active = false;
                        turn_count += 1;
                    }
                    "artifacts" => {
                        run_artifacts_turn(turn_count);
                        turn_active = false;
                        turn_count += 1;
                    }
                    // `/loop` and `/goal` as 2.1.300 frames them: a wakeup
                    // that really fires, an interval job, a goal with a
                    // failed check. Every turn ends itself.
                    "loop" => {
                        run_loop_turn(&frame, &loop_stop);
                        turn_active = false;
                    }
                    "resume-notice" => {
                        run_resume_notice_turn(&frame, turn_count == 0);
                        turn_active = false;
                        turn_count += 1;
                    }
                    _ => run_canned_turn(),
                }
            }
        } else if frame["type"] == "control_response" {
            // Only the scripted round-trips (req-1 permission, req-q1
            // question) drive the turn; ignore any other control_response so
            // a future non-permission answer (get_settings, title, …) can't
            // corrupt this state machine.
            if frame["response"]["request_id"] == "req-elicit" {
                turn_active = false;
                emit(
                    json!({"type":"result","subtype":"success","is_error":false,"session_id":"fake-native-1","duration_ms":1,"result":"MCP fixture received the response","usage":{}}),
                );
            } else if frame["response"]["request_id"] == "req-1" {
                let response = &frame["response"]["response"];
                let allowed = response["behavior"] == "allow";
                let feedback_denial = !allowed && response["interrupt"] == json!(false);
                if allowed {
                    finish_turn(true);
                } else if feedback_denial {
                    // Feedback-denial (live-verified): the tool errors but the
                    // turn keeps running and ends with a SUCCESS result.
                    finish_feedback_denial();
                } else {
                    finish_turn(false);
                }
                turn_active = false;
                if allowed || feedback_denial {
                    // A successful turn end (allow, or a feedback-denial that
                    // keeps the turn running) dequeues each pending message —
                    // the sends the driver flushed back-to-back and this CLI
                    // queued behind the running turn — as its own content-
                    // bearing follow-up turn.
                    while queued > 0 {
                        queued -= 1;
                        emit_followup_turn();
                    }
                } else {
                    // The deny's interrupt:true aborted the turn — the CLI's
                    // native queue dies with it.
                    queued = 0;
                }
            } else if frame["response"]["request_id"] == "req-q1" {
                // The AskUserQuestion answer (allow + updatedInput.answers)
                // ends the turn with a plain success, like the real CLI. Reset
                // turn state so a subsequent user frame starts a fresh turn.
                turn_active = false;
                emit(json!({
                    "type": "result", "subtype": "success", "is_error": false,
                    "result": "noted", "session_id": "fake-native-1",
                    "total_cost_usd": 0.001, "duration_ms": 7,
                    "usage": { "input_tokens": 3, "output_tokens": 2 },
                }));
            } else if frame["response"]["request_id"] == "req-plan" {
                turn_active = false;
                emit(json!({
                    "type": "result", "subtype": "success", "is_error": false,
                    "result": "plan approved", "session_id": "fake-native-1",
                    "total_cost_usd": 0.001, "duration_ms": 9,
                    "usage": { "input_tokens": 5, "output_tokens": 3 },
                }));
            }
        } else if frame["type"] == "control_request" && frame["request"]["subtype"] == "interrupt" {
            emit(json!({
                "type": "control_response",
                "response": {
                    "subtype": "success",
                    "request_id": frame["request_id"],
                    "response": {},
                },
            }));
            if turn_active && mode == "hang" {
                // A wedged turn: ack the interrupt but emit NO result, exactly
                // the state the interrupt watchdog exists to recover. turn_active
                // stays true on the fake side — the fake never speaks again.
            } else if turn_active {
                // The real CLI ends the interrupted turn with an is_error
                // result whose `result` string is free text — omitted here so
                // tests exercise the driver's structural classification, not
                // a string heuristic. The queue drops with the turn.
                turn_active = false;
                queued = 0;
                emit(json!({
                    "type": "result", "subtype": "error_during_execution",
                    "is_error": true, "session_id": "fake-native-1",
                    "duration_ms": 7,
                    "usage": { "input_tokens": 10, "output_tokens": 2 },
                }));
            }
        } else if frame["type"] == "control_request"
            && frame["request"]["subtype"] == "remote_control"
        {
            // The live 2.1.259 shape: enable → `bridge_state ready` lands
            // BEFORE the ack, the ack carries the session link, then
            // `bridge_state connected`; disable acks with a null response.
            // Mode "rc-refuse" answers the CLI's own refusal sentence.
            let request_id = frame["request_id"].clone();
            if frame["request"]["enabled"] == json!(true) {
                if mode == "rc-refuse" {
                    emit(json!({
                        "type": "control_response",
                        "response": {
                            "subtype": "error",
                            "request_id": request_id,
                            "error": "Remote Control is only available with claude.ai subscriptions. Please use `/login` to sign in with your claude.ai account.",
                        },
                    }));
                    continue;
                }
                emit(json!({
                    "type": "system", "subtype": "bridge_state", "state": "ready",
                    "uuid": "bs-1", "session_id": "fake-native-1",
                }));
                emit(json!({
                    "type": "control_response",
                    "response": {
                        "subtype": "success",
                        "request_id": request_id,
                        "response": {
                            "session_url": "https://claude.ai/code/session_fake01",
                            "connect_url": "https://claude.ai/code?environment=",
                            "environment_id": "",
                            "bridge_epoch": 1,
                            "bridge_session_id": "cse_fake01",
                        },
                    },
                }));
                emit(json!({
                    "type": "system", "subtype": "bridge_state", "state": "connected",
                    "bridge_epoch": 1, "uuid": "bs-2", "session_id": "fake-native-1",
                }));
            } else {
                emit(json!({
                    "type": "control_response",
                    "response": {
                        "subtype": "success",
                        "request_id": request_id,
                        "response": null,
                    },
                }));
            }
        } else if frame["type"] == "control_request"
            && frame["request"]["subtype"] == "get_settings"
        {
            emit(json!({
                "type": "control_response",
                "response": {
                    "subtype": "success",
                    "request_id": frame["request_id"],
                    "response": {
                        "applied": { "ultracode": ultracode },
                        "effective": { "autoCompactEnabled": auto_compact },
                    },
                },
            }));
        } else if frame["type"] == "control_request"
            && frame["request"]["subtype"] == "get_context_usage"
        {
            // The CLI's own resolution: the setting, unless the environment
            // holds it off (2.1.302 reads both variables).
            let held_off = ["DISABLE_AUTO_COMPACT", "DISABLE_COMPACT"]
                .iter()
                .any(|var| std::env::var(var).is_ok_and(|v| !v.is_empty() && v != "0"));
            emit(json!({
                "type": "control_response",
                "response": {
                    "subtype": "success",
                    "request_id": frame["request_id"],
                    "response": { "isAutoCompactEnabled": auto_compact && !held_off },
                },
            }));
        } else if frame["type"] == "control_request" {
            if let Some(on) = frame["request"]["settings"]["ultracode"].as_bool() {
                ultracode = on;
            }
            if let Some(on) = frame["request"]["settings"]["autoCompactEnabled"].as_bool() {
                auto_compact = on;
            }
            // set_permission_mode / set_model / apply_flag_settings / …:
            // acknowledge.
            emit(json!({
                "type": "control_response",
                "response": {
                    "subtype": "success",
                    "request_id": frame["request_id"],
                    "response": {},
                },
            }));
        }
    }
}

/// A dequeued (previously mid-turn) message runs as its own follow-up turn.
/// It MUST stream content before the result: the driver opens the turn
/// boundary LAZILY (ensure_turn, on the first real frame), so a bare result
/// would resolve the message `sent` without ever opening a turn — exactly the
/// live CLI's shape, where every real turn produces content.
fn emit_followup_turn() {
    emit(json!({
        "type": "stream_event",
        "event": { "type": "message_start", "message": { "id": "mq" } },
    }));
    emit(json!({
        "type": "stream_event",
        "event": { "type": "content_block_delta",
                   "delta": { "type": "text_delta", "text": "ok" } },
    }));
    emit(json!({
        "type": "result", "subtype": "success", "is_error": false,
        "result": "done", "session_id": "fake-native-1",
        "total_cost_usd": 0.005, "duration_ms": 21,
        "usage": { "input_tokens": 4, "output_tokens": 2 },
    }));
}

/// Open a turn and stream content, then say nothing more — no result ever.
/// Paired with the hang-mode interrupt branch (ack, no result), this is the
/// wedged-turn state the driver's interrupt watchdog must recover from.
fn run_hang_turn() {
    emit(json!({
        "type": "system", "subtype": "init",
        "session_id": "fake-native-1", "model": "fake-model",
        "permissionMode": "default", "slash_commands": ["compact"],
    }));
    emit(json!({
        "type": "stream_event",
        "event": { "type": "message_start", "message": { "id": "mh" } },
    }));
    emit(json!({
        "type": "stream_event",
        "event": { "type": "content_block_delta",
                   "delta": { "type": "text_delta", "text": "working" } },
    }));
}

fn run_canned_turn() {
    emit(json!({
        "type": "system", "subtype": "init",
        "session_id": "fake-native-1", "model": "fake-model",
        "permissionMode": "default", "slash_commands": ["compact"],
    }));
    emit(json!({
        "type": "stream_event",
        "event": { "type": "message_start", "message": { "id": "m1" } },
    }));
    // `FAKE_REPLY_TEXT` replaces the canned "hello", so a live UI check can
    // show any markdown (a fenced block to run, say) without billing.
    let reply = std::env::var("FAKE_REPLY_TEXT").ok();
    let deltas = match &reply {
        Some(text) => vec![text.as_str()],
        None => vec!["hel", "lo"],
    };
    for delta in deltas {
        emit(json!({
            "type": "stream_event",
            "event": { "type": "content_block_delta",
                       "delta": { "type": "text_delta", "text": delta } },
        }));
    }
    emit(json!({
        "type": "assistant",
        "message": { "id": "m1", "content": [
            { "type": "text", "text": reply.as_deref().unwrap_or("hello") },
            { "type": "tool_use", "id": "tu-1", "name": "Bash",
              "input": { "command": "touch probe" } },
        ]},
    }));
    emit(json!({
        "type": "control_request",
        "request_id": "req-1",
        "request": {
            "subtype": "can_use_tool",
            "tool_name": "Bash",
            "display_name": "Bash",
            "input": { "command": "touch probe" },
            "tool_use_id": "tu-1",
            "permission_suggestions": [
                { "type": "addRules",
                  "rules": [{ "toolName": "Bash", "ruleContent": "touch *" }],
                  "behavior": "allow", "destination": "localSettings" },
            ],
        },
    }));
}

/// A turn that backgrounds a Bash task and then ends. Background work is
/// cross-turn — once the result lands the session is idle with the task still
/// in the live set. That is the exact state the "still working off-screen"
/// cues render, and nothing clears it until the process dies.
///
/// The frames mirror the real spawn order (PROTOCOL.md Pass 23):
/// `background_tasks_changed` carrying the task arrives FIRST and is what
/// admits it to the set, then `task_started` enriches it. `task_started`
/// alone can't mean background — the real CLI emits an identical one for a
/// long-running FOREGROUND Bash. Since the set change is a REPLACE, each turn
/// re-announces every task spawned so far, which is what lets them accumulate.
fn run_background_turn(n: u32) {
    emit(json!({
        "type": "system", "subtype": "init",
        "session_id": "fake-native-1", "model": "fake-model",
        "permissionMode": "default", "slash_commands": ["compact"],
    }));
    emit(json!({
        "type": "stream_event",
        "event": { "type": "message_start", "message": { "id": "mb" } },
    }));
    emit(json!({
        "type": "stream_event",
        "event": { "type": "content_block_delta",
                   "delta": { "type": "text_delta", "text": "running that in the background" } },
    }));
    // The authoritative level-set: every task spawned so far (this frame is a
    // REPLACE, so dropping the earlier ones would retire them).
    let tasks: Vec<Value> = (0..=n)
        .map(|i| {
            json!({
                "task_id": format!("bg-{i}"),
                "task_type": "local_bash",
                "description": format!("npm run build ({i})"),
            })
        })
        .collect();
    emit(json!({
        "type": "system", "subtype": "background_tasks_changed", "tasks": tasks,
    }));
    emit(json!({
        "type": "system", "subtype": "task_started",
        "task_id": format!("bg-{n}"),
        "task_type": "local_bash",
        "description": format!("npm run build ({n})"),
    }));
    emit(json!({
        "type": "result", "subtype": "success", "is_error": false,
        "result": "backgrounded", "session_id": "fake-native-1",
        "total_cost_usd": 0.002, "duration_ms": 12,
        "usage": { "input_tokens": 5, "output_tokens": 4 },
    }));
}

/// A thinking-block signature whose envelope names `kind` the way the server
/// nests it (base64 → field 2 → field 1 → string field 8) — `narration` or
/// `thinking`, the tag the driver classifies on (PROTOCOL.md Pass 31).
fn signature(kind: &str) -> String {
    fn len_field(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![tag, body.len() as u8];
        out.extend_from_slice(body);
        out
    }
    let mut header = vec![0x08, 0x12, 0x18, 0x02, 0x38, 0x01];
    header.extend(len_field(0x42, kind.as_bytes()));
    let mut envelope = len_field(0x0a, &header);
    envelope.extend(len_field(0x12, b"fake-nonce"));
    let mut raw = vec![0x08, 0x04];
    raw.extend(len_field(0x12, &envelope));
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in raw.chunks(3) {
        let n =
            chunk.iter().fold(0u32, |acc, b| (acc << 8) | u32::from(*b)) << (8 * (3 - chunk.len()));
        for i in 0..=chunk.len() {
            out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    while !out.len().is_multiple_of(4) {
        out.push('=');
    }
    out
}

fn stream(event: Value) {
    emit(json!({ "type": "stream_event", "event": event }));
}

/// One streamed thinking block: deltas, then the signature that names its
/// kind, then the per-block assistant frame (2.1.280+ lists narration in
/// `narration_block_indexes`), then the stop — the live order.
fn stream_thinking(msg: &str, text: &str, kind: &str) {
    stream(json!({ "type": "content_block_start",
                   "content_block": { "type": "thinking", "thinking": "", "signature": "" } }));
    stream(json!({ "type": "content_block_delta",
                   "delta": { "type": "thinking_delta", "thinking": text } }));
    let sig = signature(kind);
    stream(json!({ "type": "content_block_delta",
                   "delta": { "type": "signature_delta", "signature": sig } }));
    let mut frame = json!({
        "type": "assistant",
        "message": { "id": msg, "content": [
            { "type": "thinking", "thinking": text, "signature": sig },
        ]},
    });
    if kind == "narration" {
        frame["narration_block_indexes"] = json!([0]);
    }
    emit(frame);
    stream(json!({ "type": "content_block_stop" }));
}

/// Text of the `narration` mode's narration block: past the driver's 8 KiB
/// hold cap, with the commands the user must run in a fenced block.
fn long_narration() -> String {
    let mut text = String::from(
        "Sign in to the cloud project first, then start the upload. Run these two commands:\n\n\
         ```bash\nfake-cloud auth login --no-browser\nfake-cloud storage cp ./results gs://fake-bucket/results\n```\n\n",
    );
    let mut n = 1;
    while text.len() < 9 * 1024 {
        text.push_str(&format!(
            "Note {n}: the upload resumes where it stopped if the connection drops, so a second run only sends the files that are missing.\n\n"
        ));
        n += 1;
    }
    text.push_str("I'll check the upload once you have signed in.");
    text
}

/// One turn whose narration outlasts the driver's hold: a short reasoning
/// block, then a long narration block streamed in four deltas, its signature,
/// the per-block assistant frame (before or after the stop, or none, per
/// `FAKE_NARRATION_FRAME`), a tool call and a short closing text.
fn run_narration_turn() {
    emit(json!({
        "type": "system", "subtype": "init",
        "session_id": "fake-native-1", "model": "fake-model",
        "permissionMode": "default", "slash_commands": ["compact"],
    }));
    let delay = std::env::var("FAKE_NARRATION_DELAY_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    let frame_at = std::env::var("FAKE_NARRATION_FRAME").unwrap_or_default();
    stream(json!({ "type": "message_start", "message": { "id": "mn-1" } }));
    stream_thinking(
        "mn-1",
        "The user needs to sign in before anything can upload.",
        "thinking",
    );
    let text = long_narration();
    stream(json!({ "type": "content_block_start",
                   "content_block": { "type": "thinking", "thinking": "", "signature": "" } }));
    let quarter = text.len() / 4;
    let mut start = 0;
    for i in 1..=4 {
        let mut end = if i == 4 { text.len() } else { quarter * i };
        while !text.is_char_boundary(end) {
            end += 1;
        }
        stream(json!({ "type": "content_block_delta",
                       "delta": { "type": "thinking_delta", "thinking": &text[start..end] } }));
        start = end;
        if delay > 0 {
            std::thread::sleep(std::time::Duration::from_millis(delay));
        }
    }
    let sig = signature("narration");
    stream(json!({ "type": "content_block_delta",
                   "delta": { "type": "signature_delta", "signature": sig } }));
    let frame = json!({
        "type": "assistant", "narration_block_indexes": [0],
        "message": { "id": "mn-1", "content": [
            { "type": "thinking", "thinking": text, "signature": sig },
        ]},
    });
    if frame_at.is_empty() || frame_at == "before" {
        emit(frame.clone());
    }
    stream(json!({ "type": "content_block_stop" }));
    if frame_at == "after" {
        emit(frame);
    }
    tool_use(
        "mn-1",
        "tu-check",
        "Bash",
        json!({ "command": "fake-cloud auth list", "description": "Check sign-in" }),
    );
    stream(json!({ "type": "message_delta", "usage": { "output_tokens": 2400 } }));
    tool_result("tu-check", "No credentialed accounts.");
    stream(json!({ "type": "message_start", "message": { "id": "mn-2" } }));
    stream_text("mn-2", "Waiting for you to sign in.");
    emit(json!({
        "type": "result", "subtype": "success", "is_error": false,
        "result": "Waiting for you to sign in.", "session_id": "fake-native-1",
        "total_cost_usd": 0.003, "duration_ms": 40,
        "usage": { "input_tokens": 12, "output_tokens": 2400 },
    }));
}

fn stream_text(msg: &str, text: &str) {
    stream(
        json!({ "type": "content_block_start", "content_block": { "type": "text", "text": "" } }),
    );
    stream(
        json!({ "type": "content_block_delta", "delta": { "type": "text_delta", "text": text } }),
    );
    emit(
        json!({ "type": "assistant", "message": { "id": msg, "content": [
            { "type": "text", "text": text },
        ]}}),
    );
    stream(json!({ "type": "content_block_stop" }));
}

fn tool_use(msg: &str, id: &str, name: &str, input: Value) {
    emit(
        json!({ "type": "assistant", "message": { "id": msg, "content": [
            { "type": "tool_use", "id": id, "name": name, "input": input },
        ]}}),
    );
}

fn tool_result(id: &str, content: &str) {
    emit(json!({ "type": "user", "message": { "content": [
        { "type": "tool_result", "tool_use_id": id, "content": content, "is_error": false },
    ]}}));
}

/// Every transcript surface the 2.1.281 wire feeds, in one turn: reasoning,
/// prose, narration (prose shipped as thinking), per-batch tool labels, a
/// foreground subagent with its hand-back report and close, a backgrounded
/// command and a Monitor watch — then, after `FAKE_SHOWCASE_SETTLE_MS`, their
/// closes in the live settle order (set shrink → task_updated → notification).
fn run_showcase_turn() {
    emit(json!({
        "type": "system", "subtype": "init",
        "session_id": "fake-native-1", "model": "fake-model",
        "permissionMode": "default", "slash_commands": ["compact"],
    }));
    stream(json!({ "type": "message_start", "message": { "id": "ms-1" } }));
    stream_thinking(
        "ms-1",
        "The user wants a quick survey; listing the workspace first.",
        "thinking",
    );
    stream_text("ms-1", "I'll start by looking at what's in the workspace.");
    tool_use(
        "ms-1",
        "tu-ls",
        "Bash",
        json!({ "command": "ls", "description": "List files" }),
    );
    stream(json!({ "type": "message_delta", "usage": { "output_tokens": 180 } }));
    tool_result("tu-ls", "a.txt\nb.txt");

    // A second reasoning step and call before the narration: the run of
    // activity lines that the reply after it folds away.
    stream(json!({ "type": "message_start", "message": { "id": "ms-1b" } }));
    stream_thinking(
        "ms-1b",
        "Both names look like plain text; peeking at one before measuring.",
        "thinking",
    );
    tool_use("ms-1b", "tu-read", "Read", json!({ "file_path": "a.txt" }));
    tool_result("tu-read", "hello\n");

    stream(json!({ "type": "message_start", "message": { "id": "ms-2" } }));
    stream_thinking(
        "ms-2",
        "There are two small text files. I'm handing the size check to a helper agent, so this thread stays free to set up the background work that comes next.",
        "narration",
    );
    tool_use(
        "ms-2",
        "tu-agent",
        "Agent",
        json!({
            "description": "Measure file sizes", "subagent_type": "general-purpose",
            "prompt": "Report the byte size of every file here.",
        }),
    );
    emit(
        json!({ "type": "tool_use_summary", "summary": "Listed files in the workspace",
                 "preceding_tool_use_ids": ["tu-ls"] }),
    );
    emit(
        json!({ "type": "system", "subtype": "task_started", "task_id": "ta-1",
                 "tool_use_id": "tu-agent", "description": "Measure file sizes",
                 "subagent_type": "general-purpose", "is_backgrounded": false,
                 "task_type": "local_agent" }),
    );
    stream(json!({ "type": "message_delta", "usage": { "output_tokens": 1240 } }));
    emit(json!({ "type": "system", "subtype": "task_summary", "detail": "Measuring file sizes" }));
    emit(
        json!({ "type": "system", "subtype": "task_progress", "task_id": "ta-1",
                 "tool_use_id": "tu-agent", "description": "Running wc -c",
                 "usage": { "total_tokens": 9100, "tool_uses": 1, "duration_ms": 2100 },
                 "last_tool_name": "Bash" }),
    );
    // A live UI check can hold the turn here — subagent running, status
    // line populated — before it settles.
    if let Some(ms) = std::env::var("FAKE_SHOWCASE_PAUSE_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
    emit(
        json!({ "type": "system", "subtype": "task_updated", "task_id": "ta-1",
                 "patch": { "status": "completed", "end_time": 1 } }),
    );
    emit(
        json!({ "type": "system", "subtype": "task_notification", "task_id": "ta-1",
                 "tool_use_id": "tu-agent", "status": "completed",
                 "output_file": "/tmp/ta-1.output",
                 "summary": "Both files are 6 bytes:\n\n| file | bytes |\n|---|---|\n| a.txt | 6 |\n| b.txt | 6 |",
                 "usage": { "total_tokens": 12345, "tool_uses": 2, "duration_ms": 4200 } }),
    );
    tool_result(
        "tu-agent",
        "[Subagent hand-back] The text below is the final report of a subagent. The report follows:\n  \
         Both files are 6 bytes:\n  \n  | file | bytes |\n  |---|---|\n  | a.txt | 6 |\n  | b.txt | 6 |\n\
         agentId: ta-1 (use SendMessage to continue this agent)\n<usage>subagent_tokens: 12345</usage>",
    );

    stream(json!({ "type": "message_start", "message": { "id": "ms-3" } }));
    tool_use(
        "ms-3",
        "tu-bg",
        "Bash",
        json!({
            "command": "sleep 30", "description": "Warm the cache", "run_in_background": true,
        }),
    );
    emit(
        json!({ "type": "system", "subtype": "background_tasks_changed", "tasks": [
            { "task_id": "bg-1", "task_type": "local_bash", "description": "Warm the cache" },
        ]}),
    );
    emit(
        json!({ "type": "system", "subtype": "task_started", "task_id": "bg-1",
                 "tool_use_id": "tu-bg", "description": "Warm the cache",
                 "is_backgrounded": true, "task_type": "local_bash" }),
    );
    tool_result("tu-bg", "Command running in background with ID: bg-1.");
    tool_use(
        "ms-3",
        "tu-mon",
        "Monitor",
        json!({
            "description": "Watch the build log", "command": "tail -f build.log", "timeout_ms": 60000,
        }),
    );
    emit(
        json!({ "type": "system", "subtype": "background_tasks_changed", "tasks": [
            { "task_id": "bg-1", "task_type": "local_bash", "description": "Warm the cache" },
            { "task_id": "mon-1", "task_type": "local_bash", "description": "Watch the build log" },
        ]}),
    );
    emit(
        json!({ "type": "system", "subtype": "task_started", "task_id": "mon-1",
                 "tool_use_id": "tu-mon", "description": "Watch the build log",
                 "is_backgrounded": true, "task_type": "local_bash" }),
    );
    tool_result(
        "tu-mon",
        "Monitor started (task mon-1). You will be notified on each event.",
    );
    emit(
        json!({ "type": "tool_use_summary", "summary": "Measured file sizes with a helper",
                 "preceding_tool_use_ids": ["tu-agent"] }),
    );

    stream(json!({ "type": "message_start", "message": { "id": "ms-4" } }));
    stream_text(
        "ms-4",
        "Both files are 6 bytes; the cache warm-up and the build-log watch keep running in the background.\n\n- `a.txt` — 6 bytes\n- `b.txt` — 6 bytes",
    );
    stream(json!({ "type": "message_delta", "usage": { "output_tokens": 310 } }));
    emit(json!({ "type": "system", "subtype": "task_summary", "detail": null }));
    emit(json!({ "type": "tool_use_summary",
                 "summary": "Started a cache warm-up and a build-log watch",
                 "preceding_tool_use_ids": ["tu-bg", "tu-mon"] }));
    emit(json!({
        "type": "result", "subtype": "success", "is_error": false,
        "result": "done", "session_id": "fake-native-1",
        "total_cost_usd": 0.004, "duration_ms": 5400,
        "usage": { "input_tokens": 12, "output_tokens": 40 },
    }));

    let settle_ms: u64 = std::env::var("FAKE_SHOWCASE_SETTLE_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(settle_ms));
        emit(
            json!({ "type": "system", "subtype": "background_tasks_changed", "tasks": [
                { "task_id": "mon-1", "task_type": "local_bash", "description": "Watch the build log" },
            ]}),
        );
        emit(
            json!({ "type": "system", "subtype": "task_updated", "task_id": "bg-1",
                     "patch": { "status": "completed", "end_time": 2 } }),
        );
        emit(
            json!({ "type": "system", "subtype": "task_notification", "task_id": "bg-1",
                     "tool_use_id": "tu-bg", "status": "completed", "output_file": "/tmp/bg-1.output",
                     "summary": "Background command \"Warm the cache\" completed (exit code 0)" }),
        );
        std::thread::sleep(std::time::Duration::from_millis(settle_ms / 2));
        // A monitor event wakes the agent into a turn nobody typed (the CLI
        // injects the event into its own queue; nothing of it crosses
        // stdout) — the reply is all a host sees.
        stream(json!({ "type": "message_start", "message": { "id": "ms-wake" } }));
        stream_text(
            "ms-wake",
            "The build log shows the first compile step finished.",
        );
        emit(json!({
            "type": "result", "subtype": "success", "is_error": false,
            "result": "noted", "session_id": "fake-native-1",
            "total_cost_usd": 0.001, "duration_ms": 900,
            "usage": { "input_tokens": 4, "output_tokens": 12 },
        }));
        std::thread::sleep(std::time::Duration::from_millis(settle_ms / 2));
        emit(json!({ "type": "system", "subtype": "background_tasks_changed", "tasks": [] }));
        emit(
            json!({ "type": "system", "subtype": "task_updated", "task_id": "mon-1",
                     "patch": { "status": "completed", "end_time": 3 } }),
        );
        emit(
            json!({ "type": "system", "subtype": "task_notification", "task_id": "mon-1",
                     "tool_use_id": "tu-mon", "status": "completed", "output_file": "/tmp/mon-1.output",
                     "summary": "Monitor \"Watch the build log\" stream ended" }),
        );
    });
}

/// A self-ending turn that makes real files, the way a working agent does:
/// two markdown documents through Write (their absolute `file_path` is what
/// the gallery's edit-tool path carries), then "a script" that saves a figure,
/// a table and an HTML report — named only in the command line, its output
/// and the closing prose, which also embeds the figure inline. Even turns do
/// all of it; odd turns only rewrite the documents, the shape of a turn that
/// edited docs and nothing else, and embed the plan the way agents do
/// (`![the plan](plan.md)`: the chat draws it as a chip).
fn run_artifacts_turn(n: u32) {
    let cwd = std::env::current_dir().expect("cwd");
    let abs = |rel: &str| cwd.join(rel).to_string_lossy().into_owned();
    let write = |rel: &str, body: &str| {
        let path = cwd.join(rel);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).expect("mkdir");
        }
        std::fs::write(path, body).expect("write");
    };
    let full = n.is_multiple_of(2);
    // Tool ids are unique per turn, as the real CLI mints them: the store
    // upserts a repeated id onto the earlier row.
    let id = |name: &str| format!("tu-{name}-{n}");
    emit(json!({
        "type": "system", "subtype": "init",
        "session_id": "fake-native-1", "model": "fake-model",
        "permissionMode": "default", "slash_commands": ["compact"],
    }));
    stream(json!({ "type": "message_start", "message": { "id": "ma-1" } }));
    stream_text("ma-1", "Writing the notes and the plan first.");
    let notes = format!("# Notes\n\nTurn {n}: the clusters separate on PC1.\n");
    write("notes.md", &notes);
    tool_use(
        "ma-1",
        &id("w1"),
        "Write",
        json!({ "file_path": abs("notes.md"), "content": notes }),
    );
    tool_result(&id("w1"), "File written");
    let plan = format!("# Plan\n\n- [x] turn {n}\n- [ ] next: batch effects\n");
    write("plan.md", &plan);
    tool_use(
        "ma-1",
        &id("w2"),
        "Write",
        json!({ "file_path": abs("plan.md"), "content": plan }),
    );
    tool_result(&id("w2"), "File written");
    if full {
        // A second notes.md in another folder: the gallery must tell them apart.
        let lab = format!("# Lab notes\n\nTurn {n}: reagent lot changed.\n");
        write("docs/notes.md", &lab);
        tool_use(
            "ma-1",
            &id("w3"),
            "Write",
            json!({ "file_path": abs("docs/notes.md"), "content": lab }),
        );
        tool_result(&id("w3"), "File written");
        write(
            "figs/umap.svg",
            "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 160 120'>\
             <rect width='160' height='120' fill='#f4f4f8'/>\
             <circle cx='50' cy='60' r='22' fill='#2e9e6b'/>\
             <circle cx='110' cy='50' r='18' fill='#4a76c4'/></svg>\n",
        );
        write(
            "out/summary.csv",
            "cluster,n,marker\nA,412,CD3E\nB,198,MS4A1\n",
        );
        // A wide figure the prose never names: the gallery's own chip.
        write(
            "figs/heatmap.svg",
            "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 320 120'>\
             <rect width='320' height='120' fill='#f4f4f8'/>\
             <rect x='20' y='20' width='60' height='80' fill='#2e9e6b'/>\
             <rect x='100' y='20' width='60' height='80' fill='#8fd0b0'/>\
             <rect x='180' y='20' width='60' height='80' fill='#4a76c4'/>\
             <rect x='260' y='20' width='40' height='80' fill='#c9d6f0'/></svg>\n",
        );
        write(
            "report.html",
            "<!doctype html><title>QC report</title><h1>QC report</h1><p>412 + 198 cells.</p>\n",
        );
        tool_use(
            "ma-1",
            &id("b1"),
            "Bash",
            // The real CLI prefixes an absolute `cd`, which alone overflows
            // the title's 120 chars: the files are only in `command`.
            json!({ "command": format!(
                "cd \"{}\" && python scripts/plot.py --out figs/umap.svg --heatmap figs/heatmap.svg --table out/summary.csv --report report.html",
                cwd.display()
            ) }),
        );
        tool_result(
            &id("b1"),
            "wrote figs/umap.svg\nwrote figs/heatmap.svg\nwrote out/summary.csv\nwrote report.html\n",
        );
        stream(json!({ "type": "message_start", "message": { "id": "ma-2" } }));
        stream_text(
            "ma-2",
            "Done. The UMAP:\n\n![umap](figs/umap.svg)\n\nNotes are in notes.md, the plan in plan.md, \
             the counts in out/summary.csv, and the rendered report.html has the QC summary.",
        );
    } else {
        stream(json!({ "type": "message_start", "message": { "id": "ma-2" } }));
        stream_text(
            "ma-2",
            "Updated the plan with this turn's findings:\n\n![the plan](plan.md)",
        );
    }
    emit(json!({
        "type": "result", "subtype": "success", "is_error": false,
        "result": "done", "session_id": "fake-native-1",
        "total_cost_usd": 0.004, "duration_ms": 30,
        "usage": { "input_tokens": 12, "output_tokens": 40 },
    }));
}

/// A turn that parks on an AskUserQuestion (the mined can_use_tool shape) —
/// it stays pending until a control_response for req-q1 lands or the
/// process dies, which is exactly the lifecycle the ask tests exercise.
fn run_question_turn() {
    emit(json!({
        "type": "system", "subtype": "init",
        "session_id": "fake-native-1", "model": "fake-model",
        "permissionMode": "default", "slash_commands": ["compact"],
    }));
    emit(json!({
        "type": "control_request",
        "request_id": "req-q1",
        "request": {
            "subtype": "can_use_tool",
            "tool_name": "AskUserQuestion",
            "tool_use_id": "tu-q1",
            "input": { "questions": [{
                "question": "Which database?",
                "header": "Storage",
                "options": [
                    { "label": "SQLite", "description": "single file" },
                    { "label": "Postgres" },
                ],
                "multiSelect": false,
            }]},
        },
    }));
}

/// Publish the plan level-set and park on the dedicated ExitPlanMode prompt.
/// This gives UI/live tests both plan surfaces in one deterministic turn: the
/// pinned progress tray and the markdown approval card with its three official
/// choices. Any response settles the fake turn; response-shape correctness is
/// covered by the driver's focused mapper tests.
fn run_plan_turn() {
    emit(json!({
        "type": "system", "subtype": "init",
        "session_id": "fake-native-1", "model": "fake-model",
        "permissionMode": "plan", "slash_commands": ["compact"],
    }));
    emit(json!({
        "type": "assistant",
        "message": { "id": "m-plan", "content": [{
            "type": "tool_use", "id": "tu-todos", "name": "TodoWrite",
            "input": { "todos": [
                { "content": "Audit the current behavior", "status": "completed" },
                { "content": "Implement the robust path", "status": "in_progress",
                  "activeForm": "Implementing the robust path" },
                { "content": "Verify every lifecycle", "status": "pending" }
            ]}
        }]}
    }));
    emit(json!({
        "type": "control_request",
        "request_id": "req-plan",
        "request": {
            "subtype": "can_use_tool",
            "tool_name": "ExitPlanMode",
            "tool_use_id": "tu-plan",
            "input": { "plan": "## Plan\n\n1. Audit the current behavior.\n2. Implement the robust path.\n3. Verify every lifecycle." }
        }
    }));
}

/// Park a turn with one live subagent and a representative progress update.
/// The ordinary interrupt branch settles it, exercising the tray's complete
/// running → reconciled lifecycle without a real child process.
fn run_subagent_turn() {
    emit(json!({
        "type": "system", "subtype": "init",
        "session_id": "fake-native-1", "model": "fake-model",
        "permissionMode": "default", "slash_commands": ["compact"],
    }));
    emit(json!({
        "type": "assistant",
        "message": { "id": "m-agent", "content": [{
            "type": "tool_use", "id": "tu-agent", "name": "Task",
            "input": { "description": "audit helper", "prompt": "inspect the lifecycle" }
        }]}
    }));
    emit(json!({
        "type": "system", "subtype": "task_started",
        "task_type": "local_agent", "task_id": "task-agent",
        "tool_use_id": "tu-agent", "description": "audit helper",
    }));
    emit(json!({
        "type": "system", "subtype": "task_progress", "task_id": "task-agent",
        "summary": "checking lifecycle edges",
        "usage": { "tool_uses": 3, "total_tokens": 1200, "duration_ms": 7000 },
    }));
}

/// An interrupt:false denial errors the tool, then the model reacts to the
/// feedback and the turn completes normally (NOT the TurnAborted path).
fn finish_feedback_denial() {
    emit(json!({
        "type": "user",
        "message": { "content": [
            { "type": "tool_result", "tool_use_id": "tu-1",
              "content": "User rejected this action", "is_error": true },
        ]},
    }));
    emit(json!({
        "type": "assistant",
        "message": { "id": "m2", "content": [
            { "type": "text", "text": "understood" },
        ]},
    }));
    emit(json!({
        "type": "result", "subtype": "success", "is_error": false,
        "result": "understood", "session_id": "fake-native-1",
        "total_cost_usd": 0.01, "duration_ms": 42,
        "usage": { "input_tokens": 10, "output_tokens": 5 },
    }));
}

fn finish_turn(allowed: bool) {
    if allowed {
        emit(json!({
            "type": "user",
            "message": { "content": [
                { "type": "tool_result", "tool_use_id": "tu-1",
                  "content": "done", "is_error": false },
            ]},
        }));
        emit(json!({
            "type": "result", "subtype": "success", "is_error": false,
            "result": "done", "session_id": "fake-native-1",
            "total_cost_usd": 0.01, "duration_ms": 42,
            "usage": { "input_tokens": 10, "output_tokens": 5 },
        }));
        // Post-turn status line, AFTER the result — the live order (real
        // CLIs emit it on workflow-lifecycle turns). The counter makes each
        // turn's summary distinct so latest-wins folds are assertable;
        // `needs_action` is a STRING on the live wire (empty = nothing
        // needed) — the first turn's is empty, later ones non-empty, so both
        // truthiness mappings get exercised; summarizes_uuid mirrors the
        // live shape and must be dropped by the driver.
        use std::sync::atomic::{AtomicU32, Ordering};
        static TURNS: AtomicU32 = AtomicU32::new(0);
        let n = TURNS.fetch_add(1, Ordering::Relaxed) + 1;
        emit(json!({
            "type": "system", "subtype": "post_turn_summary",
            "session_id": "fake-native-1",
            "summarizes_uuid": "uuid-m1",
            "status_category": "review_ready",
            "status_detail": format!("turn {n} reviewed, awaiting your look"),
            "needs_action": if n == 1 { "" } else { "review the workflow output" },
        }));
    } else {
        // The driver's deny sends `interrupt:true`, which ABORTS the turn on
        // the real CLI: the tool errors, then the turn ends is_error (the
        // TurnAborted path) — NOT a success result.
        emit(json!({
            "type": "user",
            "message": { "content": [
                { "type": "tool_result", "tool_use_id": "tu-1",
                  "content": "User rejected this action", "is_error": true },
            ]},
        }));
        emit(json!({
            "type": "result", "subtype": "error", "is_error": true,
            "result": "turn aborted by user", "session_id": "fake-native-1",
            "duration_ms": 42,
            "usage": { "input_tokens": 10, "output_tokens": 5 },
        }));
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn env_ms(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// A tool result carrying the structured `tool_use_result` (what the driver
/// reads a schedule from).
fn tool_result_with(id: &str, content: &str, result: Value) {
    emit(
        json!({ "type": "user", "parent_tool_use_id": null, "message": { "content": [
        { "type": "tool_result", "tool_use_id": id, "content": content, "is_error": false },
    ]}, "tool_use_result": result }),
    );
}

/// What a resumed 2.1.337 writes at startup for a background shell the
/// previous process left unfinished (captured live, PROTOCOL.md Pass 71).
fn unfinished_shell_notification() -> Value {
    json!({ "type": "system", "subtype": "task_notification", "task_id": "b52mbecjc",
        "tool_use_id": "toolu_0156Xpb3rigEuPofnkwkcqHZ", "status": "stopped",
        "reason": "unfinished_at_resume", "output_file": "",
        "summary": "Background shell command didn't finish before the previous session ended",
        "session_id": "fake-native-1" })
}

/// A message sent while a resumed 2.1.337 is still closing a background
/// shell the previous process left unfinished (PROTOCOL.md Pass 71). The CLI
/// writes a `result` for that close (no API call, no message uuids,
/// `origin: task-notification`; captured live) before it reads the message,
/// so the result lands between the message's `queued` and `started`
/// (captured live too).
/// The message is then answered by a result that names it.
fn run_resume_notice_turn(frame: &Value, first: bool) {
    let uuid = frame["uuid"].as_str().unwrap_or_default().to_string();
    let lifecycle = |state: &str| {
        emit(json!({ "type": "command_lifecycle", "command_uuid": uuid, "state": state }));
    };
    let init = || {
        emit(
            json!({ "type": "system", "subtype": "init", "session_id": "fake-native-1",
            "model": "fake-model", "permissionMode": "default", "slash_commands": ["compact"],
            "capabilities": ["msg_lifecycle_v1"] }),
        );
    };
    lifecycle("queued");
    if first {
        init();
        emit(
            json!({ "type": "result", "subtype": "success", "is_error": false,
            "session_id": "fake-native-1", "num_turns": 0, "duration_ms": 1103,
            "duration_api_ms": 0, "stop_reason": null, "total_cost_usd": 0, "result": "",
            "result_index": 0, "origin": { "kind": "task-notification" },
            "usage": { "input_tokens": 0, "output_tokens": 0, "iterations": [] } }),
        );
    }
    lifecycle("started");
    init();
    stream(json!({ "type": "message_start", "message": { "id": "mr-1" } }));
    stream_text("mr-1", "You first asked me to read notes.md.");
    emit(
        json!({ "type": "result", "subtype": "success", "is_error": false,
        "session_id": "fake-native-1", "num_turns": 1, "duration_ms": 900,
        "stop_reason": "end_turn", "total_cost_usd": 0.43, "result_index": 1,
        "usage": { "input_tokens": 12, "output_tokens": 9 },
        "user_message_uuid": uuid, "user_message_uuids": [uuid] }),
    );
    lifecycle("completed");
}

/// `loop` mode's `system/init`: 2.1.310 names each scheduler fire on its
/// `started` frame and says so with `lifecycle_wakeup_source_v1`.
fn loop_init() -> Value {
    json!({ "type": "system", "subtype": "init", "session_id": "fake-native-1",
        "model": "fake-model", "permissionMode": "default", "slash_commands": ["compact"],
        "capabilities": ["lifecycle_wakeup_source_v1"] })
}

fn loop_result() {
    emit(
        json!({ "type": "result", "subtype": "success", "is_error": false,
        "stop_reason": "end_turn", "usage": { "output_tokens": 20 }, "duration_ms": 900 }),
    );
}

/// Arms the wakeup; returns its `scheduledFor`, which the fire's `started`
/// frame repeats as `scheduled_for` (2.1.310).
fn schedule_wakeup(msg: &str, id: &str, reason: &str, delay_ms: u64) -> u64 {
    let at = now_ms() + delay_ms;
    tool_use(
        msg,
        id,
        "ScheduleWakeup",
        json!({
            "delaySeconds": delay_ms / 1000, "reason": reason,
            "prompt": "/loop check whether the staging deploy finished",
        }),
    );
    tool_result_with(
        id,
        "Next wakeup scheduled.",
        json!({
            "scheduledFor": at, "clampedDelaySeconds": delay_ms / 1000,
            "wasClamped": false,
        }),
    );
    at
}

/// One `loop`-mode turn, chosen by the message: a goal command, the stop
/// request, or anything else starting the loop.
fn run_loop_turn(frame: &Value, stop: &std::sync::Arc<std::sync::atomic::AtomicBool>) {
    use std::sync::atomic::Ordering;
    let text = frame["message"]["content"]
        .as_array()
        .and_then(|blocks| blocks.iter().find_map(|b| b["text"].as_str()))
        .or_else(|| frame["message"]["content"].as_str())
        .unwrap_or_default()
        .to_string();
    emit(loop_init());
    let synthetic = |text: String, args: &str| {
        emit(json!({ "type": "assistant", "parent_tool_use_id": null,
            "message": { "id": format!("syn-{}", now_ms()), "model": "<synthetic>",
                "role": "assistant", "content": [{ "type": "text", "text": text }] },
            "local_command_run": { "command": "goal", "args": args } }));
    };
    if let Some(cond) = text.strip_prefix("/goal ").map(str::trim) {
        if cond == "clear" {
            synthetic("Goal cleared: all tests in tests/api pass".into(), "clear");
            loop_result();
            return;
        }
        synthetic(format!("Goal set: {cond}"), cond);
        stream(json!({ "type": "message_start", "message": { "id": "mg-1" } }));
        stream_text("mg-1", "Goal acknowledged. Running the tests first.");
        tool_use(
            "mg-1",
            "tu-g1",
            "Bash",
            json!({ "command": "pytest tests/api", "description": "Run the API tests" }),
        );
        tool_result("tu-g1", "46 passed, 2 failed");
        stream(json!({ "type": "message_start", "message": { "id": "mg-2" } }));
        stream_text(
            "mg-2",
            "Two tests still fail; fixing the token refresh next.",
        );
        emit(
            json!({ "type": "user", "isSynthetic": true, "parent_tool_use_id": null,
            "message": { "role": "user", "content": [{ "type": "text", "text": format!(
                "Stop hook feedback:\n[{cond}]: The last pytest run shows 2 failures in \
                 test_auth.py (token refresh), so the condition is not met.") }] } }),
        );
        stream(json!({ "type": "message_start", "message": { "id": "mg-3" } }));
        stream_text("mg-3", "Still working on the token refresh.");
        loop_result();
        return;
    }
    // The showcase turn leaves background work running: with a loop and a
    // goal that is three kinds of work at once (the folded strip).
    if text.contains("everything") {
        run_showcase_turn();
        return;
    }
    if text.trim() == "Stop the loop." || text.starts_with("Cancel scheduled job") {
        stop.store(true, Ordering::SeqCst);
        stream(json!({ "type": "message_start", "message": { "id": "mx-1" } }));
        tool_use("mx-1", "tu-stop", "ScheduleWakeup", json!({ "stop": true }));
        tool_result_with(
            "tu-stop",
            "Loop stopped.",
            json!({ "scheduledFor": 0,
            "clampedDelaySeconds": 0, "wasClamped": false, "stopped": true, "cancelledWakeups": 1 }),
        );
        tool_use("mx-1", "tu-del", "CronDelete", json!({ "id": "f2143f41" }));
        tool_result_with(
            "tu-del",
            "Cancelled job f2143f41.",
            json!({ "id": "f2143f41" }),
        );
        stream_text("mx-1", "Stopped the loop and cancelled the job.");
        loop_result();
        return;
    }
    stop.store(false, Ordering::SeqCst);
    let delay = env_ms("FAKE_LOOP_DELAY_MS", 45_000);
    let ticks = env_ms("FAKE_LOOP_TICKS", 3);
    stream(json!({ "type": "message_start", "message": { "id": "ml-1" } }));
    stream_text(
        "ml-1",
        "Staging is still rolling out (3 of 5 pods). I'll check again shortly.",
    );
    let mut set_for = schedule_wakeup(
        "ml-1",
        "tu-w0",
        "Checking whether the staging deploy finished",
        delay,
    );
    let next = (now_ms() / 600_000 + 1) * 600_000 + 13_370;
    tool_use(
        "ml-1",
        "tu-c0",
        "CronCreate",
        json!({ "cron": "*/10 * * * *",
        "prompt": "post the error-rate graph", "recurring": true }),
    );
    tool_result_with(
        "tu-c0",
        "Scheduled recurring job f2143f41 (Every 10 minutes).",
        json!({
        "id": "f2143f41", "humanSchedule": "Every 10 minutes", "recurring": true,
        "durable": false, "nextFireAt": next as f64 }),
    );
    loop_result();
    let stop = std::sync::Arc::clone(stop);
    std::thread::spawn(move || {
        for tick in 1..=ticks {
            std::thread::sleep(std::time::Duration::from_millis(delay));
            if stop.load(Ordering::SeqCst) {
                return;
            }
            let uuid = format!("fake-wake-{tick}");
            emit(
                json!({ "type": "command_lifecycle", "command_uuid": uuid, "state": "started",
                "wakeup_source": "loop_wakeup", "scheduled_for": set_for }),
            );
            emit(loop_init());
            let msg = format!("mt-{tick}");
            stream(json!({ "type": "message_start", "message": { "id": msg } }));
            tool_use(
                &msg,
                &format!("tu-k{tick}"),
                "Bash",
                json!({
                "command": "kubectl rollout status deploy/api", "description": "Check the rollout" }),
            );
            tool_result(
                &format!("tu-k{tick}"),
                "Waiting for rollout: 4 of 5 updated",
            );
            if tick < ticks {
                stream_text(
                    &msg,
                    &format!("Tick {tick}: 4 of 5 pods updated. Checking again shortly."),
                );
                set_for = schedule_wakeup(
                    &msg,
                    &format!("tu-w{tick}"),
                    "Checking whether the staging deploy finished",
                    delay,
                );
            } else {
                stream_text(
                    &msg,
                    "All 5 pods serve build 1483. The deploy is live, so the loop is done.",
                );
                tool_use(&msg, "tu-wstop", "ScheduleWakeup", json!({ "stop": true }));
                tool_result_with(
                    "tu-wstop",
                    "Loop stopped.",
                    json!({ "scheduledFor": 0,
                    "clampedDelaySeconds": 0, "wasClamped": false, "stopped": true, "cancelledWakeups": 0 }),
                );
            }
            loop_result();
            emit(
                json!({ "type": "command_lifecycle", "command_uuid": uuid, "state": "completed" }),
            );
        }
    });
}

/// `FAKE_ENV_DUMP`: append this start's arguments and environment to the
/// named file (see the module doc). Best effort: a fixture never fails on it.
fn dump_env() {
    use std::io::Write as _;
    let Some(path) = std::env::var_os("FAKE_ENV_DUMP").filter(|p| !p.is_empty()) else {
        return;
    };
    let mut text = format!(
        "=== fake-claude {:?}\n",
        std::env::args().skip(1).collect::<Vec<_>>()
    );
    let mut vars: Vec<(String, String)> = std::env::vars().collect();
    vars.sort();
    for (name, value) in vars {
        text.push_str(&format!("{name}={value}\n"));
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = file.write_all(text.as_bytes());
    }
}
