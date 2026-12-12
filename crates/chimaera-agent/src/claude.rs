//! Claude Code bidirectional stream-json client and driver.
//!
//! Wire facts below were live-verified against the pinned version (see
//! [`TESTED_CLAUDE_VERSION`]); the protocol is officially *semantically*
//! documented but the frames themselves are unversioned, so any behavior
//! change here must be re-verified with `just chat-smoke`:
//!
//! - `system/init` is NOT emitted at spawn — only once the first user message
//!   arrives. The spawn handshake is therefore a client-initiated `initialize`
//!   control request, which the CLI answers immediately (with the slash-command
//!   catalog) before any turn runs.
//! - `--session-id <uuid>` pins the native session id at spawn (verified:
//!   `system/init` echoes it), so the resume handle for the chat⇄terminal
//!   toggle exists before the first turn.
//! - Permission prompts only flow to the client as `can_use_tool` control
//!   requests when the CLI is started with `--permission-prompt-tool stdio`;
//!   without it the CLI resolves permissions alone (allowlist or deny).
//! - A `control_response` must carry `request_id` NESTED inside `response`
//!   (mirroring the CLI's own frames). A top-level `request_id` is silently
//!   ignored and the CLI hangs waiting for the answer.

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::Hasher;
use std::path::Path;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use tokio::task::JoinHandle;

use crate::driver::{
    run_driver, AgentAdapter, Driver, DriverExit, DriverIo, DriverStep, Handshake, Mapper,
    SpawnSpec, INTERRUPT_GRACE_TICKS,
};
use crate::elicitation::{Elicitation, ElicitationAction, ELICITATION_PENDING};
use crate::model::{
    cap_head_tail, cap_output, cap_slash_catalog, clip_command, fmt_elapsed_secs, fmt_tokens,
    truncate_label, AgentCommand, AgentEvent, BackgroundTask, BackgroundTaskClose, ChunkKind,
    Coalescer, CompactionPhase, CompactionTrigger, ContentBlock, ModeInfo, PermissionOption,
    PermissionOptionKind, PlanEntry, PlanStatus, SlashCommand, ToolContent, ToolKind, ToolStatus,
    Usage, UsageWindow, UserMessageState, WorkflowAgent, BG_LABEL_MAX, BG_PATH_MAX, BG_TASKS_CAP,
    COMMAND_ID_MAX, DIFF_FILE_BUDGET, DIFF_TURN_BUDGET, NO_PROMPT_MODE_LABEL, PLAN_BLOCKED_CAP,
    PLAN_DESC_MAX, PLAN_LABEL_MAX, PLAN_TASKS_CAP, SLASH_DESCRIPTION_MAX, SLASH_NAME_MAX,
    STATUS_DETAIL_MAX, SUBAGENT_RESULT_MAX, TOOL_SUMMARY_IDS_CAP, TOOL_SUMMARY_MAX,
    UNHANDLED_REQUESTS_CAP, UNHANDLED_REQUEST_NAME_MAX, WF_AGENTS_CAP, WF_AGENTS_SET_BUDGET,
    WF_AGENT_LABEL_MAX,
};
use crate::model::{RemoteControlSnapshot, RemoteControlState};
use crate::ndjson::{JsonlChild, JsonlSink, JsonlStream};

/// CLI version these frame shapes were verified against (2026-12-11, the
/// Claude part of chat-smoke, PROTOCOL.md Pass 88).
pub const TESTED_CLAUDE_VERSION: &str = "2.1.346";

/// The environment variable that lowers Claude Code's auto-compact
/// threshold to a percentage of its window (PROTOCOL.md Pass 55). Chimaera
/// writes it into a session's generated `--settings` `env`.
pub const AUTOCOMPACT_PCT_VAR: &str = "CLAUDE_AUTOCOMPACT_PCT_OVERRIDE";

/// The token reserve between the window less its output reserve and the
/// threshold `get_context_usage` reports (`autoCompactThreshold` is that
/// window minus 13,000; 2.1.310 bundle, Pass 55).
const AUTOCOMPACT_SUMMARY_RESERVE: u64 = 13_000;

/// The CLI's reading of an `env` value (`parseFloat`; used only when above
/// 0 and at most 100). A JSON number is taken as written.
fn autocompact_pct(value: &Value) -> Option<f64> {
    let pct = match value {
        Value::Number(n) => n.as_f64()?,
        Value::String(text) => {
            // `parseFloat`: skip JS whitespace (BOM yes, NEL no), then take
            // the longest decimal prefix, exponent included ("8e1" is 80).
            // Its one other spelling, `Infinity`, is outside (0, 100].
            let text = text.trim_start_matches(|c: char| {
                (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
            });
            let bytes = text.as_bytes();
            let digits = |from: usize| {
                bytes.get(from..).map_or(0, |rest| {
                    rest.iter().take_while(|b| b.is_ascii_digit()).count()
                })
            };
            let mut end = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
            let int = digits(end);
            end += int;
            let mut frac = 0;
            if bytes.get(end) == Some(&b'.') {
                frac = digits(end + 1);
                if int + frac > 0 {
                    end += 1 + frac;
                }
            }
            if int + frac == 0 {
                return None;
            }
            if matches!(bytes.get(end), Some(b'e' | b'E')) {
                let exp = end + 1 + usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
                let exp_digits = digits(exp);
                if exp_digits > 0 {
                    end = exp + exp_digits;
                }
            }
            text[..end].parse::<f64>().ok()?
        }
        _ => return None,
    };
    (pct > 0.0 && pct <= 100.0).then_some(pct)
}

/// Where a percentage override makes the CLI compact, from its own
/// `get_context_usage`: `min(floor(window × pct / 100), threshold)`, the
/// window being the reported threshold plus the summary reserve. Nothing
/// while the CLI compacts only on "prompt is too long" (`autocompactSource`
/// `auto`, where the percentage is ignored; a CLI that names no source is
/// not assumed to compact early) or not at all.
fn autocompact_at(usage: &Value, pct: f64) -> Option<u64> {
    let enforced = usage["autocompactSource"]
        .as_str()
        .is_some_and(|source| source != "auto");
    if usage["isAutoCompactEnabled"] != json!(true) || !enforced {
        return None;
    }
    let threshold = usage["autoCompactThreshold"].as_u64()?;
    let window = threshold + AUTOCOMPACT_SUMMARY_RESERVE;
    Some((((window as f64) * pct / 100.0).floor() as u64).min(threshold))
}

/// Arguments for a structured chat session, before server-side extras
/// (`--settings`, `--mcp-config`, `--session-id`) and login-shell wrapping.
pub fn chat_args(model: Option<&str>, resume: Option<&str>) -> Vec<String> {
    let mut args: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--permission-prompt-tool",
        "stdio",
        // Unlocks `set_permission_mode bypassPermissions` mid-session without
        // activating bypass mode at startup (verified live on 2.1.337, #527).
        "--allow-dangerously-skip-permissions",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    if let Some(model) = model {
        args.push("--model".into());
        args.push(model.into());
    }
    if let Some(resume) = resume {
        args.push("--resume".into());
        args.push(resume.into());
    }
    args
}

// --- frame builders (shared by the probe client and the driver) -------------

fn initialize_request(id: &str) -> Value {
    json!({
        "type": "control_request",
        "request_id": id,
        "request": {
            "subtype": "initialize",
            "hooks": {},
            // Declared kinds MUST be answered (undeclared = the CLI parks
            // and decides per settings); we render native cards for both.
            "supportedDialogKinds": ["refusal_fallback_prompt", "fable_overage_consent_prompt"],
        },
    })
}

fn user_message(content: Value) -> Value {
    json!({
        "type": "user",
        "message": { "role": "user", "content": content },
    })
}

/// The driver's user frame carries a client-minted uuid — that uuid IS the
/// checkpoint key for rewind_files (the extension does exactly this:
/// `{type:"user", uuid: crypto.randomUUID(), session_id:"", …}`).
fn user_message_frame(uuid: &str, content: Value) -> Value {
    json!({
        "type": "user",
        "uuid": uuid,
        "session_id": "",
        "parent_tool_use_id": null,
        "message": { "role": "user", "content": content },
    })
}

/// A message sent while a turn runs, for the CLI's own queue: `"next"` is read
/// at the agent's next step (folded in between tool rounds), `"later"` waits
/// for the turn to end. Only written to a CLI that advertises
/// [`MSG_LIFECYCLE_CAPABILITY`], whose `command_lifecycle` frames report
/// when it was read.
fn queued_message_frame(uuid: &str, content: Value, priority: &str, requeue: bool) -> Value {
    let mut frame = user_message_frame(uuid, content);
    frame["priority"] = json!(priority);
    if requeue {
        frame["requeue_if_interrupted_within_ms"] = json!(REQUEUE_WINDOW_MS);
    }
    frame
}

/// Built-in catalog rows only a server-launched session can run ("server-
/// launched sessions only", "workflow_launch event sessions only"; listed
/// since at least 2.1.332, Pass 85): a person typing them gets nothing.
const CLAUDE_INTERNAL_COMMANDS: [&str; 2] = ["__remote-workflow", "workflow-launch-exec"];

/// The composer catalog from the CLI's command list: the `initialize`
/// response's `commands`, or a later `system/commands_changed` push, which
/// replaces it. Names are kept whole or dropped (a cut name would invoke
/// something else; one with a control character is not a name, and an MCP
/// server chooses its prompts' and skills' names), duplicates fold
/// case-insensitively, the server-launch-only rows are left out, and the
/// rows are bounded by [`cap_slash_catalog`]. The row's `menuDescription`
/// (2.1.341: one short line written for a menu) is preferred over its
/// `description`, which for a skill is the model-facing trigger text.
fn claude_slash_commands(list: &Value) -> Vec<SlashCommand> {
    let mut seen = HashSet::new();
    cap_slash_catalog(list.as_array().into_iter().flatten().filter_map(|c| {
        let name = c["name"].as_str()?;
        if name.is_empty()
            || name.len() > SLASH_NAME_MAX
            || name.chars().any(char::is_control)
            || (c["builtin"] == json!(true) && CLAUDE_INTERNAL_COMMANDS.contains(&name))
            || !seen.insert(name.to_ascii_lowercase())
        {
            return None;
        }
        let description = c["menuDescription"]
            .as_str()
            .filter(|d| !d.trim().is_empty())
            .or_else(|| c["description"].as_str())
            .unwrap_or_default();
        Some(SlashCommand {
            name: name.to_string(),
            description: truncate_label(
                description,
                SLASH_DESCRIPTION_MAX.saturating_sub('…'.len_utf8()),
            ),
            skill_path: None,
        })
    }))
}

/// One Notice for the plugins `system/init.plugin_errors` says did not load
/// (2.1.323 lists the ones managed settings enable too): `[{plugin, type,
/// message, path?}]`, where `plugin` is `name@marketplace` or a positional
/// `inline[N]` tag for a `--plugin-dir` entry, whose `path` then names it.
/// `None` when the list is absent or names nothing.
fn plugin_errors_notice(errors: &Value) -> Option<String> {
    let rows: Vec<String> = errors
        .as_array()?
        .iter()
        .take(8)
        .filter_map(|e| {
            let name = e["path"]
                .as_str()
                .or_else(|| e["plugin"].as_str())
                .filter(|name| !name.is_empty())?;
            let name = truncate_label(name, 120);
            Some(match e["message"].as_str().filter(|m| !m.is_empty()) {
                Some(m) => format!("{name} ({})", truncate_label(m, 160)),
                None => name,
            })
        })
        .collect();
    (!rows.is_empty()).then(|| format!("Plugin not loaded: {}", rows.join(", ")))
}

/// The one line for `system/session_writes_lost {error_code, lost}`
/// (2.1.317): what the CLI could not save, and why. `None` when it names
/// nothing it lost; a kind this driver does not know still says so.
fn writes_lost_notice(frame: &Value) -> Option<String> {
    let lost: Vec<&str> = frame["lost"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    if lost.is_empty() {
        return None;
    }
    let transcript = lost.contains(&"transcript");
    let what = match (transcript, lost.contains(&"global_config")) {
        (true, true) => "this conversation or ~/.claude.json",
        (true, false) => "this conversation",
        (false, true) => "~/.claude.json",
        (false, false) => "some of its files",
    };
    let why = match frame["error_code"].as_str() {
        Some("ENOSPC") => "the disk is full".to_string(),
        Some("EDQUOT") => "the disk quota is used up".to_string(),
        Some(code) if !code.is_empty() => truncate_label(code, 40),
        _ => "a write failed".to_string(),
    };
    let after = if transcript {
        " Reopening it may miss the latest turns."
    } else {
        ""
    };
    Some(format!("Claude couldn't save {what}: {why}.{after}"))
}

/// A waiting message the CLI has just taken in, which a Stop can still put
/// back ([`REQUEUE_CAPABILITY`]). It shows as read only once that can no
/// longer happen: the model's reply began, the window passed, or the Stop's
/// receipt left it with the stopped turn.
struct Taken {
    id: String,
    /// It opens the next turn (taken while idle), so it is a rewind boundary.
    opener: bool,
    deadline: std::time::Instant,
}

/// The message an idle send opened a turn with, while the CLI has not yet
/// reported reading it (`command_lifecycle started`).
struct UnreadOpener {
    id: String,
    /// The CLI said it waits in its queue (`queued`), so a `result` that
    /// does not name it belongs to a turn the CLI ran ahead of it.
    queued: bool,
    /// Such a result was set aside. If the CLI then drops the message, no
    /// other frame ends the turn the send opened.
    result_set_aside: bool,
}

/// `system/init` capability: the CLI reports each queued message's fate on
/// `command_lifecycle` frames (`queued` → `started` → a terminal state).
const MSG_LIFECYCLE_CAPABILITY: &str = "msg_lifecycle_v1";

/// The `system/init` capability of a CLI whose `interrupt` takes
/// `send_now: true` (2.1.289): the waiting messages are read now, and nothing
/// outside the running turn is ended. A plain `interrupt` is the CLI's Stop,
/// which also kills every background agent and marks it "stopped by the
/// user" — the CLI then refuses to resume it.
const SEND_NOW_CAPABILITY: &str = "interrupt_send_now_v1";

/// The `system/init` capability of a CLI (2.1.310) that takes
/// `requeue_if_interrupted_within_ms` on a stdin `user` frame: a Stop that
/// crosses a turn just taking that prompt in puts it back in the queue
/// (`queued` again, and the receipt's `put_back`) instead of losing it with
/// the stopped turn. The same build reads `interrupt {for_user_message_uuids}`.
const REQUEUE_CAPABILITY: &str = "interrupt_requeue_taken_v1";

/// How long after a turn takes a waiting message in that a Stop still means
/// "stop what was running", not "stop this message": the bubble said
/// "queued" until the `started` frame crossed the wire, and the Stop was
/// already on its way. One human reaction time (~0.3 s) plus the frame's trip
/// to the window and the Stop's trip back over a slow SSH link (≤ 0.5 s
/// each way), with margin. Longer would put back a prompt the user had seen
/// being read and meant to stop. The CLI also ends the window the moment the
/// model's reply begins, and the driver shows the message as read then.
const REQUEUE_WINDOW_MS: u64 = 2_000;

/// `interrupt.for_user_message_uuids` takes one to eight uuids.
const STOP_FOR_MESSAGES_MAX: usize = 8;

/// The `system/init` capability of a CLI (2.1.310) whose `command_lifecycle
/// started` for a scheduler fire names it: `wakeup_source: "loop_wakeup"`
/// (a ScheduleWakeup, with `scheduled_for`) or `"schedule_wakeup"` (any other
/// scheduled task, a CronCreate job among them).
const WAKEUP_SOURCE_CAPABILITY: &str = "lifecycle_wakeup_source_v1";

/// The `system/init` capability of a CLI (2.1.341) whose `command_lifecycle
/// cancelled` frame may carry `idle: true`: "as this frame is written, no
/// turn is under way and nothing that would start one is queued, held or
/// taken, so no result frame is owed".
const LIFECYCLE_IDLE_CAPABILITY: &str = "lifecycle_idle_v1";

fn control_request_frame(id: &str, request: Value) -> Value {
    json!({
        "type": "control_request",
        "request_id": id,
        "request": request,
    })
}

/// One construction site for a wire-adopted background task. There is exactly
/// ONE adopt path — `background_tasks_changed` — because only that frame can
/// tell a backgrounded task from a foreground one (see
/// [`ClaudeMapper::on_background_started`]). The start is the entry's
/// `start_time` (epoch ms, 2.1.341, Pass 85) when it carries one, so a task
/// first seen late (a reattach, a straggler set) keeps its real age; else
/// `now`, the driver's first sight. Never later than `now`: a skewed or
/// hostile value cannot show a negative age. The stamp is journaled so
/// replayed ages stay truthful. The description falls back to the lane name
/// so a tray row is never blank.
fn background_task_from_wire(t: &Value, now: u64) -> Option<BackgroundTask> {
    let id = t["task_id"].as_str().filter(|id| !id.is_empty())?;
    let task_type = t["task_type"].as_str().unwrap_or("unknown");
    let started_at_ms = t["start_time"]
        .as_u64()
        .filter(|&start| start > 0)
        .map_or(now, |start| start.min(now));
    Some(BackgroundTask {
        id: id.to_string(),
        task_type: truncate_label(task_type, BG_LABEL_MAX),
        description: truncate_label(t["description"].as_str().unwrap_or(task_type), BG_LABEL_MAX),
        status: "running".into(),
        started_at_ms,
        // Always None on today's wire: only task_started carries these, and
        // it no longer constructs. Parsed anyway because the wire is pinned,
        // not trusted — if a set change ever starts carrying them we take
        // them for free. Until then on_background_started folds them on.
        workflow_name: wire_workflow_name(t),
        agents: Vec::new(),
        agents_total: 0,
        agents_done: 0,
        monitor: false,
        ambient: t["ambient"] == json!(true),
        model: None,
        tool_use_id: wire_tool_use_id(t),
    })
}

/// What the wire has said about one subagent (see `ClaudeMapper::subagents`).
#[derive(Default, PartialEq, Eq)]
struct SubagentFacts {
    /// The task id — also the name of its transcript file.
    agent_id: Option<String>,
    model: Option<String>,
    agent_type: Option<String>,
}

/// The two workflow-binding fields, extracted ONCE for both frames that can
/// carry them — the set change (adoption) and task_started (enrichment) — so
/// their sanitization can't drift. A whitespace-only `meta.name` counts as
/// absent: the UI branches on the name being present, and a blank title would
/// beat the description fallback.
fn wire_workflow_name(v: &Value) -> Option<String> {
    opt_label(&v["workflow_name"], BG_LABEL_MAX)
}

fn wire_tool_use_id(v: &Value) -> Option<String> {
    v["tool_use_id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(String::from)
}

/// One shape for every line the driver lands on a workflow's launching card
/// (the mid-run count ticks and the close verdict) — the client applies the
/// content and lets terminal statuses through its in-progress guard.
fn card_update(card: String, status: ToolStatus, text: String) -> AgentEvent {
    AgentEvent::ToolCallUpdate {
        id: card,
        status,
        content: Some(ToolContent::Output {
            text,
            truncated: false,
        }),
    }
}

/// The final line a workflow run leaves on its launching card — the launch
/// text it held was scaffolding; verdict + agent count + elapsed is what the
/// transcript should keep. Terminal status always applies client-side, so a
/// `failed` verdict flips the (launch-completed) card red. None when the
/// task isn't a card-bound workflow (bash lanes tell their own story).
fn workflow_card_close(
    task: &BackgroundTask,
    status: &str,
    elapsed_ms: Option<u64>,
) -> Option<AgentEvent> {
    if task.task_type != "local_workflow" {
        return None;
    }
    let card = task.tool_use_id.clone()?;
    let mut line = match &task.workflow_name {
        Some(name) => format!("workflow “{name}” {status}"),
        None => format!("workflow {status}"),
    };
    if task.agents_total > 0 {
        line.push_str(&format!(
            " · {}/{} agents",
            task.agents_done, task.agents_total
        ));
    }
    if let Some(ms) = elapsed_ms.filter(|ms| *ms >= 1000) {
        line.push_str(&format!(" · {}", fmt_elapsed_secs(ms / 1000)));
    }
    Some(card_update(
        card,
        if status == "failed" {
            ToolStatus::Failed
        } else {
            ToolStatus::Completed
        },
        line,
    ))
}

fn permission_response_frame(request_id: &Value, response: Value) -> Value {
    json!({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": request_id,
            "response": response,
        },
    })
}

/// The answer to a `can_use_tool` control request.
pub enum PermissionDecision {
    /// `updated_input` echoes (or edits) the tool input; the CLI applies it.
    Allow { updated_input: Value },
    /// `message` is shown to the model as the tool error, so it can react.
    /// `interrupt:true` ABORTS the turn (the bare-deny directive path);
    /// `interrupt:false` keeps it alive — the feedback-denial path, where
    /// the message carries the user's reason for the model to react to.
    Deny { message: String, interrupt: bool },
}

impl PermissionDecision {
    fn to_response(&self) -> Value {
        match self {
            PermissionDecision::Allow { updated_input } => {
                json!({ "behavior": "allow", "updatedInput": updated_input })
            }
            PermissionDecision::Deny { message, interrupt } => {
                json!({ "behavior": "deny", "message": message, "interrupt": interrupt })
            }
        }
    }
}

/// The official extension's deny directive: directive stops beat bare
/// rejections (the model otherwise retries with a different tool).
const DENY_DIRECTIVE: &str = "The user doesn't want to proceed with this tool use. \
    The tool use was rejected (eg. if it was a file edit, the new_string was NOT written to the \
    file). STOP what you are doing and wait for the user to tell you how to proceed.";

// --- probe client (used by the live smoke tests) ----------------------------

pub struct ClaudeChat {
    io: JsonlChild,
    next_control_id: u64,
}

impl ClaudeChat {
    pub fn spawn(
        bin: &str,
        cwd: &Path,
        model: Option<&str>,
        resume: Option<&str>,
        extra_args: &[String],
    ) -> Result<Self> {
        let mut args = chat_args(model, resume);
        args.extend(extra_args.iter().cloned());
        // The daemon pins what it verified against; the CLI must not swap
        // itself out underneath a live protocol session.
        let env = vec![
            ("DISABLE_AUTOUPDATER".to_string(), "1".to_string()),
            // Checkpoints: same opt-in the driver uses.
            (
                "CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING".to_string(),
                "true".to_string(),
            ),
        ];
        let io = JsonlChild::spawn(bin, &args, cwd, &env, &[])?;
        Ok(Self {
            io,
            next_control_id: 0,
        })
    }

    /// The spawn handshake: send an `initialize` control request and wait for
    /// its response. Returns the response payload (slash-command catalog with
    /// descriptions — richer than `system/init`'s bare name list). A timeout
    /// or early exit here is the degrade-to-PTY signal.
    pub async fn initialize(&mut self, timeout: Duration) -> Result<Value> {
        let id = self.control_id();
        self.io.send(&initialize_request(&id)).await?;

        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let remaining = deadline
                .checked_duration_since(tokio::time::Instant::now())
                .context("timed out waiting for initialize response")?;
            match self.io.recv(remaining).await? {
                Some(value) => {
                    if value["type"] == "control_response"
                        && value["response"]["request_id"] == json!(id)
                    {
                        if value["response"]["subtype"] != "success" {
                            bail!("initialize rejected: {value}");
                        }
                        return Ok(value["response"]["response"].clone());
                    }
                    tracing::debug!(frame = %value["type"], "pre-initialize frame skipped");
                }
                None => bail!(
                    "claude exited during initialize; stderr: {}",
                    self.io.stderr_tail()
                ),
            }
        }
    }

    /// Send one user turn as content blocks (text, base64 images, documents).
    pub async fn send_user_blocks(&mut self, blocks: Value) -> Result<()> {
        self.io.send(&user_message(blocks)).await
    }

    pub async fn send_user_text(&mut self, text: &str) -> Result<()> {
        self.send_user_blocks(json!([{ "type": "text", "text": text }]))
            .await
    }

    /// Send a user turn with a client-minted uuid (the checkpoint key for
    /// `rewind_files`); returns that uuid.
    pub async fn send_user_text_with_uuid(&mut self, text: &str) -> Result<String> {
        let uuid = crate::model::fresh_uuid();
        self.io
            .send(&user_message_frame(
                &uuid,
                json!([{ "type": "text", "text": text }]),
            ))
            .await?;
        Ok(uuid)
    }

    /// A mid-turn message for the CLI's own queue, with the driver's exact
    /// frame (`priority` `"next"` or `"later"`; `requeue` adds
    /// `requeue_if_interrupted_within_ms`); returns its uuid.
    pub async fn send_queued_text(
        &mut self,
        text: &str,
        priority: &str,
        requeue: bool,
    ) -> Result<String> {
        let uuid = crate::model::fresh_uuid();
        self.io
            .send(&queued_message_frame(
                &uuid,
                json!([{ "type": "text", "text": text }]),
                priority,
                requeue,
            ))
            .await?;
        Ok(uuid)
    }

    /// Next raw protocol frame. `Ok(None)` = the CLI exited.
    pub async fn recv(&mut self, timeout: Duration) -> Result<Option<Value>> {
        self.io.recv(timeout).await
    }

    /// Answer a `can_use_tool` control request.
    pub async fn respond_permission(
        &mut self,
        request_id: &Value,
        decision: PermissionDecision,
    ) -> Result<()> {
        self.io
            .send(&permission_response_frame(
                request_id,
                decision.to_response(),
            ))
            .await
    }

    /// Client-initiated control request (interrupt, set_permission_mode,
    /// set_model). Fire-and-forget: the matching control_response surfaces
    /// through `recv` like any other frame.
    pub async fn send_control(&mut self, request: Value) -> Result<String> {
        let id = self.control_id();
        self.io.send(&control_request_frame(&id, request)).await?;
        Ok(id)
    }

    pub fn stderr_tail(&self) -> String {
        self.io.stderr_tail()
    }

    pub async fn shutdown(self, grace: Duration) -> Result<Option<i32>> {
        self.io.shutdown(grace).await
    }

    fn control_id(&mut self) -> String {
        self.next_control_id += 1;
        format!("ctl_{}", self.next_control_id)
    }
}

// --- structured driver -------------------------------------------------------

pub struct ClaudeAdapter;

impl AgentAdapter for ClaudeAdapter {
    fn kind(&self) -> &'static str {
        "claude"
    }

    fn spawn(&self, spec: SpawnSpec, io: DriverIo) -> Result<JoinHandle<DriverExit>> {
        anyhow::ensure!(!spec.argv.is_empty(), "empty argv");
        Ok(tokio::spawn(run_driver(ClaudeDriver, spec, io)))
    }
}

struct ClaudeDriver;

impl Driver for ClaudeDriver {
    type Mapper = ClaudeMapper;

    fn kind(&self) -> &'static str {
        "claude"
    }

    fn tested_version(&self) -> &'static str {
        TESTED_CLAUDE_VERSION
    }

    /// Claude handles Ctrl+Break as it does SIGTERM: idle, mid-turn or with a
    /// `run_in_background` Bash running, it exited 0 within 0.75 s with
    /// nothing left in its job (PROTOCOL.md Pass 80, claude 2.1.337 on
    /// Windows). A closed stdin alone left that shell running past the grace.
    fn stops_on_ctrl_break(&self) -> bool {
        true
    }

    fn env_extra(&self) -> Vec<(String, String)> {
        vec![
            ("DISABLE_AUTOUPDATER".to_string(), "1".to_string()),
            // File checkpointing (rewind_files) is gated off under -p unless the
            // client opts in — the SDK's own enablement env (live: without it
            // every rewind answers "File rewinding is not enabled.").
            (
                "CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING".to_string(),
                "true".to_string(),
            ),
        ]
    }

    async fn handshake<'a>(
        &'a self,
        sink: &'a mut JsonlSink,
        stream: &'a mut JsonlStream,
        spec: &'a SpawnSpec,
        progress: &'a tokio::sync::mpsc::Sender<AgentEvent>,
    ) -> std::result::Result<Handshake<ClaudeMapper>, String> {
        // The spawn handshake is a client-initiated `initialize` control
        // request; the CLI answers with the slash-command + model catalog.
        if let Err(err) = sink.send(&initialize_request("init")).await {
            return Err(format!("initialize write failed: {err:#}"));
        }
        let commands_catalog = await_initialize(stream, progress).await?;

        let mut mapper = ClaudeMapper::new(
            spec.pinned_native_id.clone(),
            spec.agent_version.clone(),
            &commands_catalog,
        );
        // The argv model is the session's model from the first frame on —
        // `system/init` (which reports the RESOLVED id) only arrives with the
        // first turn, and the header chip must not claim the catalog default
        // until then when a remembered `--model` was passed.
        mapper.model = spec.initial_model.clone();
        mapper.grants = spec.session_grants.clone();
        // What `--resume` restored (the manager journaled the same at spawn).
        mapper
            .schedule
            .seed(spec.carried_jobs.clone(), crate::now_ms());
        mapper.goal.seed(spec.carried_goal.clone());
        let mut initial: Vec<DriverStep> = Vec::new();
        // Seed the effort/ultracode chips with the CLI's applied settings.
        let mut step = DriverStep::default();
        mapper.request_settings(&mut step);
        initial.push(step);
        // The remembered effort (the daemon's per-agent prefs): applied like
        // a header pick, session-scoped, skipped where the catalog says the
        // model has no effort knob (haiku) — the apply would just error.
        mapper.bootstrapping = true;
        if let Some(effort) = spec.initial_effort.as_deref() {
            if effort_applies(&mapper.models, spec.initial_model.as_deref(), effort) {
                initial.push(mapper.on_command(AgentCommand::SetEffort {
                    effort_id: effort.to_string(),
                }));
            }
        }
        // The remembered permission mode, applied like a header pick when it
        // differs from the CLI's current one and is one this surface offers.
        if let Some(mode) = spec.initial_mode.as_deref() {
            if mapper.current_mode.as_deref() != Some(mode)
                && claude_modes().iter().any(|m| m.id == mode)
            {
                initial.push(mapper.on_command(AgentCommand::SetMode {
                    mode_id: mode.to_string(),
                }));
            }
        }
        // Ultracode after the effort: it raises effort itself, so applying
        // the remembered effort second would undo it.
        if spec.initial_ultracode {
            initial.push(mapper.on_command(AgentCommand::SetUltracode { enabled: true }));
        }
        // What the user allowed for this session before its last process
        // was stopped: the CLI keeps such rules in memory only.
        if let Some(step) = mapper.restore_session_grants() {
            initial.push(step);
        }
        mapper.bootstrapping = false;
        // Remote Control at start — the embedder's standing choice, honored
        // only where the CLI offers the bridge. It rides the ordinary command
        // path so the ack + bridge_state frames journal the state exactly as
        // a mid-session toggle would (live 2.1.259: enabling right after
        // initialize is accepted).
        if let Some(name) = spec.remote_control.clone() {
            if mapper.remote_control_available {
                initial.push(mapper.on_command(AgentCommand::SetRemoteControl {
                    enabled: true,
                    name: Some(name),
                }));
            } else {
                let mut step = DriverStep::default();
                step.events.push(AgentEvent::Notice {
                    text: "Remote Control is not offered on this deployment, so it was \
                           not turned on at start"
                        .into(),
                });
                initial.push(step);
            }
        }
        // Parked prompts survive client swaps: the initialize response
        // redelivers unanswered permission/dialog requests — replay them
        // through the mapper so a reattach shows the cards, not a wedge.
        for key in [
            "pending_permission_requests",
            "pending_user_dialog_requests",
        ] {
            let Some(parked) = commands_catalog[key].as_array() else {
                continue;
            };
            for envelope in parked {
                let frame = json!({
                    "type": "control_request",
                    "request_id": envelope["request_id"],
                    "request": envelope["request"],
                });
                initial.push(mapper.on_frame(&frame));
            }
        }
        Ok(Handshake { mapper, initial })
    }
}

/// An explicit model may be a custom provider ID. Apply remembered effort
/// only when its catalog entry advertises a control; an unlisted model must
/// keep its native settings instead of inheriting another model's effort.
fn effort_applies(models: &[crate::model::ModelInfo], model: Option<&str>, effort: &str) -> bool {
    let Some(model) = model else {
        return true;
    };
    match models
        .iter()
        .find(|m| m.id == model || m.resolved.as_deref() == Some(model))
    {
        Some(entry) => entry.efforts.iter().any(|candidate| candidate == effort),
        None => false,
    }
}

async fn await_initialize(
    stream: &mut JsonlStream,
    progress: &tokio::sync::mpsc::Sender<AgentEvent>,
) -> std::result::Result<Value, String> {
    let mut hooks = StartupHooks::default();
    loop {
        match stream.next().await {
            Ok(Some(frame)) => {
                if let Some(detail) = hooks.observe(&frame) {
                    crate::driver::startup_progress(progress, detail).await;
                }
                if frame["type"] == "control_response" && frame["response"]["request_id"] == "init"
                {
                    if frame["response"]["subtype"] != "success" {
                        return Err(format!("initialize rejected: {frame}"));
                    }
                    return Ok(frame["response"]["response"].clone());
                }
            }
            Ok(None) => return Err("claude exited during handshake".to_string()),
            Err(err) => return Err(format!("{err:#}")),
        }
    }
}

/// Claude emits these while SessionStart hooks block initialize. Retain only
/// bounded IDs; hook stdout can contain private context and is never a status.
#[derive(Default)]
struct StartupHooks {
    pending: std::collections::HashSet<String>,
}
impl StartupHooks {
    fn observe(&mut self, frame: &Value) -> Option<&'static str> {
        if frame["type"] != "system" {
            return None;
        }
        let id = frame["hook_id"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 512)?;
        match frame["subtype"].as_str()? {
            "hook_started" if self.pending.len() < 128 => {
                let was_empty = self.pending.is_empty();
                self.pending.insert(id.to_owned());
                was_empty.then_some("Running startup hooks…")
            }
            "hook_response" if self.pending.remove(id) && self.pending.is_empty() => {
                Some("Loading agent settings and tools…")
            }
            _ => None,
        }
    }
}

/// A parked can_use_tool request: everything the eventual answer needs.
struct PendingPermission {
    /// Tool name — ExitPlanMode answers get plan-approval shaping.
    tool: String,
    /// Verbatim input (an allow response must echo it exactly).
    input: Value,
    /// permission_suggestions from the request — all types:
    /// addRules/addDirectories/setMode.
    suggestions: Vec<Value>,
}

enum PendingControl {
    /// set_permission_mode ack → ModeChanged. `chosen` = the user's own
    /// header pick (fed to the prefs), not the plan-approval follow-up.
    SetMode {
        mode: String,
        chosen: bool,
    },
    SetModel(String),
    Interrupt,
    SetThinking,
    /// get_context_usage round-trip. `meter`: the turn-end refresh feeding
    /// the context meter; without it, the auto-compact check that follows a
    /// settings read and wants only `isAutoCompactEnabled`. `setting`: the
    /// flag-layer auto-compact when it was asked (`None` while an apply was
    /// still unread) and `applies` the auto-compact applies sent by then, so
    /// a reply that crossed a switch on either side never blames the
    /// environment. `picked`: the user's auto-compact pick the check settles.
    ContextUsage {
        meter: bool,
        setting: Option<bool>,
        applies: u64,
        picked: Option<bool>,
    },
    GetUsage,
    /// rewind_files round-trip; `dry_run` shapes the RewindResult.
    Rewind {
        user_message_id: String,
        dry_run: bool,
    },
    /// get_settings round-trip → EffortState (applied.{effort,ultracode}).
    /// `chosen` = the read follows the user's own apply (a pick), not the
    /// spawn bootstrap.
    Settings {
        chosen: bool,
        /// The user's auto-compact pick this read settles (remembered for
        /// the conversation); never an effort/ultracode pick too.
        picked: Option<bool>,
        /// `auto_compact_applies` when asked: the read reflects every
        /// auto-compact apply sent before it.
        applies: u64,
    },
    /// apply_flag_settings acknowledged → re-read the truth. `chosen` = the
    /// apply was the user's own effort/ultracode pick (fed to the prefs),
    /// not the handshake replaying the spawn's remembered effort;
    /// `auto_compact` = the user's auto-compact pick it carried.
    ApplyFlags {
        chosen: bool,
        auto_compact: Option<bool>,
    },
    /// mcp_status round-trip (the /mcp panel).
    McpStatus,
    /// mcp_toggle / mcp_reconnect: on success, refresh the panel.
    McpMutate,
    /// generate_session_title round-trip (feeds the naming chain).
    Title,
    /// background_tasks ack ({backgrounded}) — Ctrl-B parity per tool call.
    Background {
        for_message: bool,
    },
    /// stop_task ack (subagent stop).
    StopTask,
    /// `interrupt {send_now}` receipt: its `send_now` word says whether the
    /// running turn was stopped for the waiting messages.
    SendNow,
    /// cancel_async_message ack: `{cancelled}` for this queued message.
    CancelQueued(String),
    /// remote_control round-trip: enable answers `{session_url, connect_url,
    /// bridge_session_id, …}`; disable answers null. Either way the ack is
    /// what journals the RemoteControl state (the bridge_state frames refine
    /// it).
    RemoteControl {
        enabled: bool,
        name: Option<String>,
    },
}

/// The live Remote Control bridge as this driver knows it (None = off). Kept
/// so a `bridge_state` frame can re-emit the session link alongside the new
/// state — the frames themselves carry only the state word.
struct RemoteControlLive {
    state: RemoteControlState,
    session_url: Option<String>,
    name: Option<String>,
}

/// Bound on remembered client-minted send uuids (a `user` frame whose uuid we
/// never minted is a Remote Control injection — see `on_remote_user_text`).
const MINTED_UUIDS_CAP: usize = 256;

/// Bound on remembered subagent labels per turn (see `task_labels`).
const TASK_LABELS_CAP: usize = 256;

/// Harness ticks (~100 ms each) an undecided thinking block may hold its text
/// after the first delta before it streams as thought. Narration lands as one
/// burst (all deltas, then the signature, within ~10 ms live), so this only
/// ever delays the head of a genuine reasoning block.
const THINKING_HOLD_TICKS: u32 = 3;

/// Held-text bound: past it the block is long-form reasoning, not a burst.
const THINKING_HOLD_MAX: usize = 8 * 1024;

/// Bound on the text of a thinking block kept after it streamed as thought,
/// so a late narration verdict can retract it and re-emit it as prose
/// ([`AgentEvent::ThoughtRetracted`]). Past it the thought copy stays and
/// only the assistant frame's own text can still rescue the prose.
const RELEASED_THOUGHT_MAX: usize = 64 * 1024;

/// The text of the current thinking block that already streamed as thought
/// before its kind was known (see `ClaudeMapper::released_thought`).
#[derive(Default)]
struct ReleasedThought {
    text: String,
    /// The block outgrew [`RELEASED_THOUGHT_MAX`]: no exact retraction.
    overflow: bool,
}

/// Bound on the per-turn set of thinking blocks whose text reached the prose
/// stream (`ClaudeMapper::prose_blocks`).
const PROSE_BLOCKS_MAX: usize = 256;

/// A thinking block's identity by its whole text. Fed delta by delta while
/// the block streams; `Hasher::write` is split-invariant, so the streamed
/// hash equals [`thinking_text_hash`] of the assistant frame's text.
fn thinking_text_hash(text: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    h.write(text.as_bytes());
    h.finish()
}

impl ReleasedThought {
    fn push(&mut self, text: &str) {
        if self.overflow {
            return;
        }
        if self.text.len() + text.len() > RELEASED_THOUGHT_MAX {
            self.overflow = true;
            self.text = String::new();
            return;
        }
        self.text.push_str(text);
    }
}

/// An undecided streaming thinking block (see `ClaudeMapper::held_thinking`).
#[derive(Default)]
struct HeldThinking {
    text: String,
    /// Ticks since the first non-empty delta.
    ticks: u32,
}

/// Protocol → normalized-model translator. Pure state machine: consumes
/// frames/commands, yields events + outbound frames; owns no I/O, so it is
/// testable without a process. Implements the harness [`Mapper`] trait via a
/// thin delegator below.
struct ClaudeMapper {
    native_session_id: Option<String>,
    /// Launcher-probed `--version` line, echoed on every Init (journal truth,
    /// and the harness's drift-notice source). `None` = the probe failed.
    agent_version: Option<String>,
    model: Option<String>,
    current_mode: Option<String>,
    /// True only while the handshake replays the spawn's remembered effort
    /// and mode through the ordinary command arms: those acks must not read
    /// as user picks (they would re-record — or, for a recipe's explicit
    /// effort, overwrite — the prefs).
    bootstrapping: bool,
    slash_commands: Vec<SlashCommand>,
    /// Account model catalog from the initialize response (value ids the
    /// set_model request accepts, with per-model effort levels).
    models: Vec<crate::model::ModelInfo>,
    coalescer: Coalescer,
    turn_n: u64,
    turn_active: bool,
    /// Message ids whose text/thinking streamed as deltas — their complete
    /// `assistant` frames must not be emitted again.
    streamed: HashSet<String>,
    current_stream_msg: Option<String>,
    render_message_id: Option<String>,
    /// The streaming `thinking` block whose kind is still unknown — reasoning
    /// or narration (the prose between tool calls, which Opus 5.5+ ships as a
    /// thinking block; [`signature_is_narration`]). Its text waits HERE,
    /// outside the coalescer (the harness flushes that every tick), until the
    /// block's signature decides the route; a real reasoning block that keeps
    /// streaming is released as thought after [`THINKING_HOLD_TICKS`]. `None`
    /// outside an undecided block.
    held_thinking: Option<HeldThinking>,
    /// Where the open thinking block's later deltas go once it was released
    /// (thought after a hold timeout). Reset at every block start/stop.
    thinking_route: Option<ChunkKind>,
    /// A thinking block that streamed as thought before its kind was known
    /// (a hold timeout, the hold cap). A narration verdict arriving later —
    /// its `signature_delta`, or the per-block assistant frame, which may
    /// land after `content_block_stop` — retracts that thought and re-emits
    /// the text as prose. Lives until the next block starts or the turn ends.
    released_thought: Option<ReleasedThought>,
    /// The open thinking block's text hash, fed by every delta (see
    /// [`thinking_text_hash`]); `None` outside a thinking block.
    block_hash: Option<std::collections::hash_map::DefaultHasher>,
    /// This turn's thinking blocks whose text reached the prose stream, by
    /// [`thinking_text_hash`]: a narration frame that finds nothing left to
    /// retract (it came after the next block started, or the block was
    /// decided as thought) still emits its text as prose unless it is here,
    /// so a late frame never loses narration and never repeats it. Bounded
    /// by [`PROSE_BLOCKS_MAX`]; cleared at the turn's end.
    prose_blocks: HashSet<u64>,
    /// tool_use_id → kind, to choose result rendering; cleared per turn.
    tool_kinds: HashMap<String, ToolKind>,
    /// Outstanding can_use_tool requests, keyed by request_id.
    pending_permissions: HashMap<String, PendingPermission>,
    pending_elicitations: HashMap<String, Elicitation>,
    /// Outstanding AskUserQuestion prompts: request_id → original input
    /// (echoed back inside updatedInput.questions with the answers).
    pending_questions: HashMap<String, Value>,
    /// Outstanding request_user_dialog prompts (option_id becomes the
    /// completed result string; "dismiss" cancels).
    pending_dialogs: HashMap<String, ()>,
    pending_controls: HashMap<String, PendingControl>,
    native_ui: crate::native_ui::ClaudeUi,
    /// CLI→client control subtypes we don't handle and have already said so
    /// about — the notice fires once per subtype, not per frame.
    noticed_controls: HashSet<String>,
    /// Subagent task_id → transcript row id. task_id is NOT the Task tool's
    /// tool_use_id (mined: the extension treats it as an opaque key), so
    /// correlation is by description; unmatched tasks get their own row.
    task_rows: HashMap<String, String>,
    /// Open Task tool cards: tool_use_id → description, for that correlation.
    agent_tools: HashMap<String, String>,
    /// Subagent task_id → its description, for the `SubagentFinished` line
    /// (the close frame carries no description). Same lifetime as
    /// `task_rows`; bounded by [`TASK_LABELS_CAP`].
    task_labels: HashMap<String, String>,
    /// Subagent row id → what the wire has said about it so far (its task
    /// id, served model, kind). Opens with the row's `task_started`, closes
    /// with its `task_notification`; bounded by [`TASK_LABELS_CAP`].
    subagents: HashMap<String, SubagentFacts>,
    /// tool_use ids of this turn's `Monitor` calls: the lane their
    /// task_started announces is a watch, not a job (`BackgroundTask.monitor`).
    /// Bounded by [`TASK_LABELS_CAP`]; cleared per turn like `agent_tools`.
    monitor_tools: HashSet<String>,
    /// The agent's todo list, rebuilt from the `Task*` family (see
    /// [`TaskTracker`]). Cross-turn, like the list it mirrors.
    task_list: TaskTracker,
    /// The agent's live background tasks (backgrounded Bash / workflows on
    /// the same `task_*` frames, non-`local_agent` task types), in start
    /// order. Survives turn ends — background work is cross-turn by
    /// definition — and dies with the process (a fresh mapper starts empty).
    /// Every mutation re-emits the whole set as one `BackgroundTasks` event
    /// (level-set, so the client reducer replaces and replay converges).
    background_tasks: Vec<BackgroundTask>,
    /// Background tasks that LEFT the set before their verdict landed. At
    /// settle the wire removes first and closes second (live-verified order:
    /// background_tasks_changed [] → task_updated {terminal} →
    /// task_notification {verdict, summary}, ~ms apart) — so the identity
    /// parks here until the notification folds the verdict, and is dropped
    /// once noticed. FIFO-bounded; an entry whose notification never comes
    /// simply ages out.
    departed_background: VecDeque<BackgroundTask>,
    /// Whether the CLI advertised [`MSG_LIFECYCLE_CAPABILITY`] on its latest
    /// `system/init` (`None` before the first). With it, a message sent
    /// mid-turn goes straight to the CLI's own queue, which reads it at the
    /// agent's next step and reports when (`awaiting_read`) — the official
    /// clients' behavior. Without it, messages are held (`queued_sends`).
    native_queue: Option<bool>,
    /// Whether the CLI advertised [`SEND_NOW_CAPABILITY`] on its latest
    /// `system/init`.
    send_now_capable: bool,
    /// Mid-turn messages already written to the CLI's own queue that the
    /// agent has not read yet, in send order. Each resolves on its
    /// `command_lifecycle` frame: `started` → `sent` (folded into the running
    /// turn, or opening the next one), `cancelled` → `Cancelled` (the ✕),
    /// `discarded`/`refused` → `dropped`. A stop leaves them queued in the
    /// CLI, which runs them right after the aborted turn. Process death drops
    /// them (`drain_pending`).
    awaiting_read: VecDeque<String>,
    /// Waiting messages were just delivered as the next turn's opener (their
    /// `started`, or the fallback's flush) and that turn's first frame has not
    /// streamed yet. Model latency makes this seconds long — right after Send
    /// now especially — and a send in it waits too, like a send in codex's
    /// `turn_pending` window, instead of opening a turn of its own.
    turn_starting: bool,
    /// The fallback for a CLI without [`MSG_LIFECYCLE_CAPABILITY`] (and for a
    /// send made before the first `system/init` says which kind this is):
    /// mid-turn messages, FIFO of `(client uuid, stdin content, after_turn)`,
    /// HELD here — not written to the CLI mid-turn — and flushed to stdin all
    /// at once when the running turn's result lands (`on_result`), each
    /// resolving `sent` at that same boundary. Such a CLI gives no per-message
    /// signal, so holding is what keeps delivery deterministic (it can't
    /// coalesce them into fewer results than messages and strand an id). An
    /// init that advertises the capability hands a still-held batch to the
    /// CLI's queue. The queue survives a stop/failed turn — an abort ends only
    /// the CURRENT turn, and the held messages flush right after it (pull one
    /// back with its ✕ instead). Only genuinely-undeliverable ends drop them
    /// `dropped`: process death (`drain_pending`) or a flush whose write never
    /// shipped (`flushing`).
    queued_sends: VecDeque<(String, Value, bool)>,
    /// The uuids of the batch flushed on the most recent turn-end, awaiting
    /// confirmation that their stdin write shipped. `on_result` empties
    /// `queued_sends` into the flush step (writes + `sent` events) BEFORE
    /// `deliver` performs the write — so if that write fails (a child that
    /// wedged or died right after its result), the `sent` events are dropped
    /// and `queued_sends` is already empty, leaving the messages stranded
    /// "queued". Recording them here lets `drain_pending` (teardown) drop them.
    /// Cleared on the next frame: reaching `on_frame` again means `deliver`
    /// returned Ok, so the write shipped. A drop after a successful send is a
    /// harmless no-op (the reducer ignores an update for an already-resolved id).
    flushing: Vec<String>,
    /// We issued an interrupt control request and no result has landed
    /// since — the one deterministic "this abort was user-initiated" fact.
    /// The CLI's result string is free text and cannot carry that signal.
    interrupt_requested: bool,
    /// Interrupt watchdog: ticks remaining before we synthesize the abort the
    /// CLI never sent. Armed on `Interrupt`, counted down in `tick`, disarmed
    /// when a real result lands (a turn end) or a fresh turn opens. See
    /// `INTERRUPT_GRACE_TICKS`.
    interrupt_grace: Option<u32>,
    /// One title request per conversation, fired with the first user send
    /// (the extension's exact moment; description = the message text).
    title_requested: bool,
    /// The transcript-order anchor for conversation forks: the uuid of the
    /// last message seen (ours minted at send, or inbound assistant/user).
    last_msg_uuid: Option<String>,
    /// Last journaled thinking-token estimate (throttles the status frames
    /// to every ~256 tokens; reset per turn).
    thinking_emitted: u64,
    /// Output tokens of this turn's FINISHED API calls (each `message_delta`
    /// reports its own call's count; the result's total is their sum) — the
    /// base the live `TurnTokens` counter adds the thinking estimate to.
    /// Reset per turn like `thinking_emitted`.
    turn_output_tokens: u64,
    /// The running API call's thinking estimate: blocks already closed in
    /// this call (`estimated_tokens` restarts per block) plus the open one.
    call_thinking_base: u64,
    block_thinking_estimate: u64,
    /// Last `TurnTokens` journaled (the live counter's throttle).
    turn_tokens_emitted: u64,
    /// Last `ActivityLine` journaled (repeats of the CLI's line are dropped).
    activity_line: Option<String>,
    /// `system/status` starts/settles compaction while compact_boundary also
    /// settles successful runs. These guards turn the overlapping native
    /// signals into one normalized start + one terminal event.
    compaction_active: bool,
    compaction_completed: bool,
    /// `compact_result: "success"` landed and its `compact_boundary` (which
    /// carries the trigger and the token count) has not: 2.1.302 sends the
    /// boundary right AFTER the status, so the status alone must not
    /// complete the lifecycle. A turn end without a boundary completes it.
    compaction_awaiting_boundary: bool,
    /// The flag-layer auto-compact (`get_settings` `effective`); `None`
    /// until read, and for a CLI without the merged view (no switch then).
    auto_compact_setting: Option<bool>,
    /// `CLAUDE_AUTOCOMPACT_PCT_OVERRIDE` as the merged settings' `env`
    /// carries it (the CLI copies that into its process environment, over
    /// an inherited value, and reads it at every check; Pass 55). `None`
    /// when no settings layer sets a usable one.
    auto_compact_pct: Option<f64>,
    /// Auto-compact applies sent, and how many of them the cached setting
    /// reflects. While they differ the CLI may already run with a value
    /// the cache does not show, so no answer may blame the environment.
    auto_compact_applies: u64,
    auto_compact_read: u64,
    /// What holds auto-compact off from the environment: `None` = not
    /// known yet, `Some(None)` = nothing, `Some(Some(var))` = that variable.
    /// Fixed for the process's life, so learned once.
    auto_compact_env: Option<Option<&'static str>>,
    /// `/compact` is in the initialize catalog. `DISABLE_COMPACT` removes
    /// it, so its absence names that variable as the one holding
    /// auto-compact off (else `DISABLE_AUTO_COMPACT`).
    compact_offered: bool,
    /// The `mcp_server_errors` / `plugin_errors` lines already shown. `init`
    /// comes again at every turn start and repeats both lists, so each line
    /// is said once and again only when it changes.
    mcp_errors_shown: Option<String>,
    plugin_errors_shown: Option<String>,
    /// The last auto-compact state journaled (latest-wins dedupe).
    auto_compact: Option<(bool, Option<&'static str>)>,
    /// Remote Control offer flags from the initialize response (see
    /// `AgentEvent::Init`): whether the bridge can be offered at all here, and
    /// whether the user's/org's default says auto-on.
    remote_control_available: bool,
    remote_control_auto_enable: bool,
    /// The live bridge, if any. Process-owned: dies with the driver
    /// (`drain_pending` journals the Off).
    remote_control: Option<RemoteControlLive>,
    /// uuids of the user messages THIS driver minted, FIFO-bounded. A text
    /// `user` frame carrying a uuid not in here (and not a replay) was
    /// injected around us — a Remote Control client's message.
    minted_uuids: VecDeque<String>,
    /// The pending wakeup and the session jobs (`/loop`), from their tools'
    /// results — Claude has no control that lists them.
    schedule: crate::autonomy::ScheduleTracker,
    /// The `/goal` the CLI checks each time the agent stops.
    goal: crate::autonomy::GoalTracker,
    /// A `command_lifecycle` started a command nobody here sent: the CLI is
    /// opening a turn by itself (a wakeup, a job, a monitor event), and what
    /// the frame said fired it. Consumed when that turn opens.
    cli_turn: Option<crate::autonomy::FireSource>,
    /// Whether the latest `system/init` advertised [`REQUEUE_CAPABILITY`].
    requeue_capable: bool,
    /// Waiting messages written with `requeue_if_interrupted_within_ms`
    /// (a subset of `awaiting_read`; one put back leaves, as the CLI puts a
    /// message back at most once).
    requeue_armed: HashSet<String>,
    /// Waiting messages whose ✕ the CLI answered `cancelled: false` while
    /// they still waited here: it had read them but not yet queued them
    /// (held behind a model change or start-up work). Live 2.1.318 runs such
    /// a message once it queues, so its `queued` frame sends the cancel
    /// again (PROTOCOL.md Pass 59). A subset of `awaiting_read`.
    held_cancels: HashSet<String>,
    /// The last waiting message the CLI took in since the model last spoke,
    /// while a Stop can still put it back. Only the last can be (the CLI's
    /// rule), so a newer one releases it.
    taken: Option<Taken>,
    /// The client messages the current turn took in, its opener first
    /// (`interrupt.for_user_message_uuids`: a Stop names its own turn, so one
    /// that lands after that turn ended spares the next).
    turn_messages: Vec<String>,
    /// The message whose idle send opened the running turn, until the CLI
    /// reports reading it. The turn opens at the send, but the CLI may run
    /// a turn of its own first (after a resume, the notice for a background
    /// shell the previous process left unfinished), and that turn's `result`
    /// must not end this one.
    unread_opener: Option<UnreadOpener>,
    /// Whether the latest `system/init` advertised
    /// [`WAKEUP_SOURCE_CAPABILITY`]: then a self-opened turn's `started`
    /// names its scheduler fire, and one that names none was not a fire.
    wakeup_source_capable: bool,
    /// Whether the latest `system/init` advertised [`LIFECYCLE_IDLE_CAPABILITY`]:
    /// then a `cancelled` frame with `idle: true` says no result is owed.
    lifecycle_idle_capable: bool,
    next_ctl: u64,
    /// The session's "for this session" grants (`SpawnSpec.session_grants`).
    grants: crate::driver::SessionGrants,
}

impl ClaudeMapper {
    fn new(
        pinned_native_id: Option<String>,
        agent_version: Option<String>,
        commands_catalog: &Value,
    ) -> Self {
        // Read before the catalog is capped: a long skill list must not
        // push `/compact` out of the check.
        let compact_offered = commands_catalog["commands"]
            .as_array()
            .is_none_or(|cmds| cmds.iter().any(|c| c["name"] == "compact"));
        let slash_commands = claude_slash_commands(&commands_catalog["commands"]);
        // The initialize response IS the account model catalog: `value` is
        // what set_model accepts; supportedEffortLevels feeds the effort
        // menu (absent = the model has no effort knob, e.g. haiku).
        let models = commands_catalog["models"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| {
                        Some(crate::model::ModelInfo {
                            id: m["value"].as_str()?.to_string(),
                            label: m["displayName"]
                                .as_str()
                                .unwrap_or(m["value"].as_str()?)
                                .to_string(),
                            description: m["description"].as_str().map(String::from),
                            resolved: m["resolvedModel"].as_str().map(String::from),
                            efforts: m["supportedEffortLevels"]
                                .as_array()
                                .map(|levels| {
                                    levels
                                        .iter()
                                        .filter_map(|l| l.as_str().map(String::from))
                                        .collect()
                                })
                                .unwrap_or_default(),
                            default_effort: None,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        // Remote Control offer (2.1.259 initialize response). The CLI's own
        // docstring: absent `remote_control_available` (older CLI) = treat as
        // available; absent `remote_control_auto_enable` = no auto-on verdict.
        let remote_control_available = commands_catalog["remote_control_available"]
            .as_bool()
            .unwrap_or(true);
        let remote_control_auto_enable = commands_catalog["remote_control_auto_enable"]
            .as_bool()
            .unwrap_or(false);
        // `current_permission_mode` (2.1.259) seeds the mode chip at the
        // handshake — before this the chip stayed blank until the first
        // system/status frame carried one.
        let current_mode = commands_catalog["current_permission_mode"]
            .as_str()
            .filter(|m| !m.is_empty())
            .map(String::from);
        // 2.1.300 answers `initialize` with its own `claude_code_version`.
        // The launcher's `--version` line stays the journaled truth; the
        // wire's word fills in only when that probe failed.
        let agent_version = agent_version.or_else(|| {
            commands_catalog["claude_code_version"]
                .as_str()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(|v| truncate_label(v, 64))
        });
        Self {
            native_session_id: pinned_native_id,
            agent_version,
            model: None,
            current_mode,
            bootstrapping: false,
            slash_commands,
            models,
            coalescer: Coalescer::new(),
            turn_n: 0,
            turn_active: false,
            streamed: HashSet::new(),
            current_stream_msg: None,
            render_message_id: None,
            held_thinking: None,
            thinking_route: None,
            released_thought: None,
            block_hash: None,
            prose_blocks: HashSet::new(),
            tool_kinds: HashMap::new(),
            pending_permissions: HashMap::new(),
            pending_elicitations: HashMap::new(),
            pending_questions: HashMap::new(),
            pending_dialogs: HashMap::new(),
            pending_controls: HashMap::new(),
            native_ui: crate::native_ui::ClaudeUi::default(),
            noticed_controls: HashSet::new(),
            task_rows: HashMap::new(),
            subagents: HashMap::new(),
            agent_tools: HashMap::new(),
            task_labels: HashMap::new(),
            monitor_tools: HashSet::new(),
            task_list: TaskTracker::default(),
            background_tasks: Vec::new(),
            departed_background: VecDeque::new(),
            native_queue: None,
            send_now_capable: false,
            awaiting_read: VecDeque::new(),
            turn_starting: false,
            queued_sends: VecDeque::new(),
            flushing: Vec::new(),
            interrupt_requested: false,
            interrupt_grace: None,
            title_requested: false,
            last_msg_uuid: None,
            thinking_emitted: 0,
            turn_output_tokens: 0,
            call_thinking_base: 0,
            block_thinking_estimate: 0,
            turn_tokens_emitted: 0,
            activity_line: None,
            compaction_active: false,
            compaction_completed: false,
            compaction_awaiting_boundary: false,
            auto_compact_setting: None,
            auto_compact_pct: None,
            auto_compact_applies: 0,
            auto_compact_read: 0,
            auto_compact_env: None,
            compact_offered,
            mcp_errors_shown: None,
            plugin_errors_shown: None,
            auto_compact: None,
            remote_control_available,
            remote_control_auto_enable,
            remote_control: None,
            minted_uuids: VecDeque::new(),
            schedule: Default::default(),
            goal: Default::default(),
            cli_turn: None,
            wakeup_source_capable: false,
            lifecycle_idle_capable: false,
            requeue_capable: false,
            requeue_armed: HashSet::new(),
            held_cancels: HashSet::new(),
            taken: None,
            turn_messages: Vec::new(),
            unread_opener: None,
            next_ctl: 0,
            grants: Default::default(),
        }
    }

    fn init_event(&self) -> AgentEvent {
        AgentEvent::Init {
            native_session_id: self.native_session_id.clone().unwrap_or_default(),
            model: self.model.clone(),
            modes: claude_modes(),
            current_mode: self.current_mode.clone(),
            slash_commands: self.slash_commands.clone(),
            models: self.models.clone(),
            agent_version: self.agent_version.clone(),
            remote_control_available: self.remote_control_available,
            remote_control_auto_enable: self.remote_control_auto_enable,
            remote_control: self
                .remote_control
                .as_ref()
                .map(|live| RemoteControlSnapshot {
                    state: live.state,
                    session_url: live.session_url.clone(),
                    name: live.name.clone(),
                }),
        }
    }

    /// Flush buffered prose before an out-of-band row (a notice, an injected
    /// user message) so the journal keeps wire order — prose before the row.
    fn flush_prose(&mut self, step: &mut DriverStep) {
        if let Some(flushed) = self.coalescer.flush() {
            step.events.push(flushed);
        }
    }

    /// The current RemoteControl level-set event (latest-wins on the wire).
    fn remote_control_event(&self, detail: Option<String>) -> AgentEvent {
        match &self.remote_control {
            Some(live) => AgentEvent::RemoteControl {
                state: live.state,
                session_url: live.session_url.clone(),
                name: live.name.clone(),
                detail,
            },
            None => AgentEvent::RemoteControl {
                state: RemoteControlState::Off,
                session_url: None,
                name: None,
                detail,
            },
        }
    }

    /// `system/bridge_state {state, detail?, bridge_epoch}` — the CLI's own
    /// Remote Control lifecycle (live 2.1.259: `ready` lands right before the
    /// enable ack, `connected` right after). The state word is an open set;
    /// the known words map to the normalized states, anything else surfaces
    /// verbatim as a Notice so a new bridge state is diagnosable, never lost.
    fn on_bridge_state(&mut self, frame: &Value, step: &mut DriverStep) {
        let state = frame["state"].as_str().unwrap_or_default();
        let detail = frame["detail"]
            .as_str()
            .filter(|d| !d.is_empty())
            .map(|d| truncate_label(d, 200));
        let next = match state {
            "connected" => Some(RemoteControlState::Connected),
            "ready" | "connecting" | "reconnecting" | "starting" => {
                Some(RemoteControlState::Connecting)
            }
            "disconnected" | "stopped" | "closed" | "ended" | "disabled" => {
                Some(RemoteControlState::Off)
            }
            "error" | "errored" | "failed" => Some(RemoteControlState::Error),
            _ => None,
        };
        let Some(next) = next else {
            let state = truncate_label(state, 40);
            self.flush_prose(step);
            step.events.push(AgentEvent::Notice {
                text: match &detail {
                    Some(d) => format!("Remote Control: {state} — {d}"),
                    None => format!("Remote Control: {state}"),
                },
            });
            return;
        };
        // The record OUTLIVES a bridge blip: the CLI reconnects on its own
        // (`disconnected` → `connected`), and the claude.ai session — its
        // link and name — is the same one. Only an explicit disable ack or
        // teardown drops it. A word arriving with nothing live (no enable
        // was ever acked) is a stray, not a state.
        if self.remote_control.is_none() {
            if matches!(next, RemoteControlState::Off | RemoteControlState::Error) {
                return;
            }
            self.remote_control = Some(RemoteControlLive {
                state: RemoteControlState::Off,
                session_url: None,
                name: None,
            });
        }
        let live = self.remote_control.as_mut().expect("just ensured");
        if live.state == next && detail.is_none() {
            return; // same state re-announced — one journal line per change
        }
        live.state = next;
        let url = live.session_url.clone();
        let name = live.name.clone();
        step.events.push(AgentEvent::RemoteControl {
            state: next,
            // An Off carries no link (the chip has nothing to open); a
            // reconnect re-emits it from the retained record.
            session_url: if next == RemoteControlState::Off {
                None
            } else {
                url.clone()
            },
            name,
            detail,
        });
        if next == RemoteControlState::Connected {
            // The one transcript line a user searches for later — journaled
            // here (not synthesized by a client from a transition) so every
            // replay and every late attach shows it at the same place.
            self.flush_prose(step);
            step.events.push(AgentEvent::Notice {
                text: match url {
                    Some(u) => format!(
                        "Remote Control connected — pick this session up in the Claude app or at {u}"
                    ),
                    None => "Remote Control connected".into(),
                },
            });
        }
    }

    /// One get_settings round-trip → EffortState. Issued at spawn and after
    /// every apply_flag_settings, so the chips always show the CLI's truth.
    fn request_settings(&mut self, step: &mut DriverStep) {
        self.request_settings_after(false, None, step);
    }

    /// `chosen`: the read follows the user's own effort-or-ultracode apply;
    /// `picked`: their auto-compact one (never both).
    fn request_settings_after(
        &mut self,
        chosen: bool,
        picked: Option<bool>,
        step: &mut DriverStep,
    ) {
        let id = self.ctl_id();
        self.pending_controls.insert(
            id.clone(),
            PendingControl::Settings {
                chosen,
                picked,
                applies: self.auto_compact_applies,
            },
        );
        step.outbound.push(control_request_frame(
            &id,
            json!({ "subtype": "get_settings" }),
        ));
    }

    fn turn_id(&self) -> String {
        format!("t{}", self.turn_n)
    }

    /// Compaction dedupe is turn-scoped. A fresh turn must not inherit a
    /// completed/aborted predecessor's guards, or its first native lifecycle
    /// frame can be mistaken for a duplicate.
    fn reset_compaction_for_new_turn(&mut self) {
        self.compaction_active = false;
        self.compaction_completed = false;
        self.compaction_awaiting_boundary = false;
    }

    /// A success status whose boundary never came completes unannotated once
    /// something else proves the compaction over: the model's output resumes,
    /// another compaction starts, or the turn ends. Hooks and a repeated
    /// `system/init` sit between a manual success and its boundary (live
    /// 2.1.302), so only those signals settle it.
    fn settle_awaited_compaction(&mut self, step: &mut DriverStep) {
        if std::mem::take(&mut self.compaction_awaiting_boundary) {
            self.compaction_completed = true;
            step.events.push(AgentEvent::ContextCompaction {
                phase: CompactionPhase::Completed,
                pre_tokens: None,
                trigger: None,
            });
        }
    }

    /// A result/watchdog abort can be the only terminal signal when the CLI
    /// never emits compact_result. Keep completed=true until the next turn so
    /// a late compact_boundary still dedupes, while active never leaks. A
    /// success still waiting for its boundary completes here, unannotated.
    fn settle_compaction_at_turn_end(&mut self, step: &mut DriverStep) {
        self.settle_awaited_compaction(step);
        if self.compaction_active {
            self.compaction_active = false;
            self.compaction_completed = true;
        }
    }

    /// Defensive turn boundary: content/tool frames must never stream into a
    /// turn that was never opened. A wrong queue assumption (the CLI's native
    /// queue after an abort is unverified) or a parked-prompt replay can leave
    /// `turn_active` false when a stream/assistant/tool frame arrives; opening
    /// a boundary here degrades that to a correct TurnStarted instead of a
    /// phantom turn with no start event.
    fn ensure_turn(&mut self, step: &mut DriverStep) {
        if !self.turn_active {
            // `turn_messages` is kept when the CLI opens a turn by itself (a
            // wakeup, a job, a monitor event): the CLI counts every turn
            // started since a client message's turn as that turn, so a Stop
            // naming those messages stops this one, and one landing after
            // it ended still spares a next turn a message of ours opened
            // (live 2.1.310: `turn: "stopped"` for a wakeup turn after A;
            // `turn: "spared"` for B, dequeued as the Stop naming A landed).
            self.turn_starting = false;
            self.unread_opener = None;
            self.reset_compaction_for_new_turn();
            self.turn_n += 1;
            self.turn_active = true;
            // A turn opening is a clean slate for the interrupt watchdog: an
            // interrupt armed against a previous (or idle) state must not abort
            // this fresh turn.
            self.interrupt_grace = None;
            step.events.push(AgentEvent::TurnStarted {
                turn_id: self.turn_id(),
            });
            if let Some(source) = self.cli_turn.take() {
                if let Some((fired, schedule)) = self.schedule.on_cli_turn(crate::now_ms(), source)
                {
                    step.events.push(AgentEvent::TurnCause {
                        turn_id: self.turn_id(),
                        kind: fired.kind.into(),
                        detail: Some(fired.detail).filter(|d| !d.is_empty()),
                        schedule: fired.schedule,
                    });
                    step.events.push(schedule);
                }
            }
        }
    }

    /// One cheap `get_context_usage` round-trip after a turn end — the
    /// extension's cadence, kept honest for aborts too (an interrupted turn
    /// still consumed context). Only issued for a turn that was actually open.
    fn refresh_context_usage(&mut self, step: &mut DriverStep) {
        self.request_context_usage(true, None, step);
    }

    fn request_context_usage(&mut self, meter: bool, picked: Option<bool>, step: &mut DriverStep) {
        let id = self.ctl_id();
        self.pending_controls.insert(
            id.clone(),
            PendingControl::ContextUsage {
                meter,
                // Unknown while an apply is unread: the CLI answers with it.
                setting: if self.auto_compact_read == self.auto_compact_applies {
                    self.auto_compact_setting
                } else {
                    None
                },
                applies: self.auto_compact_applies,
                picked,
            },
        );
        step.outbound.push(control_request_frame(
            &id,
            json!({ "subtype": "get_context_usage" }),
        ));
    }

    /// Journal where auto-compact stands: the flag-layer setting, held off
    /// by the environment when a variable says so. A setting that reads on
    /// while the environment is still unknown asks the CLI first
    /// (`get_context_usage`), so the switch never shows On and then flips
    /// to held off. `picked` settles the user's own switch and is always
    /// journaled; anything else only when the state moved.
    fn emit_auto_compact(&mut self, picked: Option<bool>, step: &mut DriverStep) {
        let Some(setting) = self.auto_compact_setting else {
            return;
        };
        if setting && self.auto_compact_env.is_none() {
            self.request_context_usage(false, picked, step);
            return;
        }
        let blocker = self.auto_compact_env.flatten();
        let state = (setting && blocker.is_none(), blocker);
        if picked.is_some() || self.auto_compact != Some(state) {
            self.auto_compact = Some(state);
            step.events.push(AgentEvent::AutoCompact {
                enabled: state.0,
                disabled_by: blocker.map(String::from),
                picked,
            });
        }
    }

    /// Fold one `get_context_usage` answer's `isAutoCompactEnabled` (the
    /// CLI's own resolution: the setting, unless `DISABLE_AUTO_COMPACT` or
    /// `DISABLE_COMPACT` is set). Off while the setting reads on, both when
    /// asked (no apply unread) and now, can only be the environment, and
    /// only an unknown one is learned. A CLI that does not say leaves the
    /// setting in charge.
    fn learn_auto_compact_env(&mut self, reported: Option<bool>, asked_with: Option<bool>) {
        match reported {
            Some(true) => self.auto_compact_env = Some(None),
            Some(false)
                if self.auto_compact_env.is_none()
                    && asked_with == Some(true)
                    && self.auto_compact_setting == Some(true) =>
            {
                self.auto_compact_env = Some(Some(if self.compact_offered {
                    "DISABLE_AUTO_COMPACT"
                } else {
                    "DISABLE_COMPACT"
                }));
            }
            Some(false) => {}
            None => {
                self.auto_compact_env.get_or_insert(None);
            }
        }
    }

    fn flush(&mut self) -> Option<AgentEvent> {
        self.coalescer.flush()
    }

    fn on_frame(&mut self, frame: &Value) -> DriverStep {
        let mut step = DriverStep::default();
        // Reaching here means `deliver` returned Ok for the previous step, so
        // any batch flushed on the last result has shipped to the CLI — it no
        // longer needs the teardown drop-guard.
        self.flushing.clear();
        // Subagent-attributed transcript frames are hidden (the official
        // client does the same — the visible surface is the Task tool row);
        // only task-status frames pass, whoever they're attributed to.
        if frame["parent_tool_use_id"].is_string()
            && !frame["subtype"]
                .as_str()
                .is_some_and(|s| s.starts_with("task_"))
        {
            // Hidden, but each of the subagent's own assistant frames names
            // the model serving it (live 2.1.289) — the one thing read here.
            if let (Some(row), Some(model)) = (
                frame["parent_tool_use_id"].as_str(),
                frame["message"]["model"].as_str(),
            ) {
                self.note_subagent(
                    row,
                    None,
                    Some(model),
                    frame["subagent_type"].as_str(),
                    &mut step,
                );
            }
            return step;
        }
        // The model's reply began (or the turn ended without a Stop pending):
        // a taken message can no longer be put back, so it reads as read
        // before anything the reply says.
        match frame["type"].as_str() {
            Some("stream_event" | "assistant") => self.release_taken(&mut step),
            Some("result") if !self.stop_in_flight() => self.release_taken(&mut step),
            _ => {}
        }
        match frame["type"].as_str() {
            Some("system") => self.on_system(frame, &mut step),
            Some("stream_event") => {
                self.settle_awaited_compaction(&mut step);
                self.on_stream_event(&frame["event"], &mut step)
            }
            Some("assistant") => {
                self.settle_awaited_compaction(&mut step);
                self.on_assistant(frame, &mut step)
            }
            Some("user") => self.on_user_frame(frame, &mut step),
            Some("control_request") => self.on_control_request(frame, &mut step),
            Some("control_cancel_request") => {
                let id = frame["request_id"].as_str().unwrap_or_default().to_string();
                if self.pending_elicitations.remove(&id).is_some() {
                    step.events.push(AgentEvent::ElicitationResolved {
                        request_id: id,
                        action: "cancel".into(),
                    });
                } else if self.pending_questions.remove(&id).is_some() {
                    step.events.push(AgentEvent::QuestionResolved {
                        request_id: id,
                        answers: Default::default(),
                    });
                } else if self.pending_permissions.remove(&id).is_some()
                    || self.pending_dialogs.remove(&id).is_some()
                {
                    step.events.push(AgentEvent::PermissionResolved {
                        request_id: id,
                        option_id: "cancelled".into(),
                    });
                }
            }
            Some("control_response") => self.on_control_response(frame, &mut step),
            Some("result") => self.on_result(frame, &mut step),
            Some("command_lifecycle") => self.on_command_lifecycle(frame, &mut step),
            Some("rate_limit_event") => self.on_rate_limit(frame, &mut step),
            Some("prompt_suggestion") => {
                if let Some(text) = frame["suggestion"].as_str() {
                    if !text.is_empty() {
                        step.events.push(AgentEvent::PromptSuggestion {
                            text: text.to_string(),
                        });
                    }
                }
            }
            // The past-tense label of one tool batch (the launcher opts in via
            // CLAUDE_CODE_EMIT_TOOL_USE_SUMMARIES). It lands a model round
            // after its batch and names it by id, so it never reorders prose.
            Some("tool_use_summary") => {
                let summary = frame["summary"].as_str().unwrap_or_default().trim();
                let tool_ids: Vec<String> = frame["preceding_tool_use_ids"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .filter(|id| !id.is_empty() && id.len() <= COMMAND_ID_MAX)
                    .take(TOOL_SUMMARY_IDS_CAP)
                    .map(String::from)
                    .collect();
                if !summary.is_empty() && !tool_ids.is_empty() {
                    step.events.push(AgentEvent::ToolSummary {
                        summary: truncate_label(summary, TOOL_SUMMARY_MAX),
                        tool_ids,
                    });
                }
            }
            // keep_alive and other unrecognized top-level frame types are
            // protocol chatter the chat surface skips.
            _ => {}
        }
        step
    }

    fn on_system(&mut self, frame: &Value, step: &mut DriverStep) {
        if self.native_ui.notification(frame, step) {
            return;
        }
        if frame["subtype"] == "ui_log" {
            self.flush_prose(step);
            step.events.push(AgentEvent::Notice {
                text: format!(
                    "{}: {}",
                    truncate_label(frame["plugin"].as_str().unwrap_or("Mod"), 120),
                    truncate_label(frame["text"].as_str().unwrap_or_default(), 4096)
                ),
            });
            return;
        }
        match frame["subtype"].as_str() {
            Some("init") => {
                if let Some(id) = frame["session_id"].as_str() {
                    self.native_session_id = Some(id.to_string());
                }
                let advertises = |capability: &str| {
                    frame["capabilities"]
                        .as_array()
                        .is_some_and(|caps| caps.iter().any(|c| c == capability))
                };
                let native = advertises(MSG_LIFECYCLE_CAPABILITY);
                self.native_queue = Some(native);
                self.send_now_capable = advertises(SEND_NOW_CAPABILITY);
                self.wakeup_source_capable = advertises(WAKEUP_SOURCE_CAPABILITY);
                self.lifecycle_idle_capable = advertises(LIFECYCLE_IDLE_CAPABILITY);
                self.requeue_capable = advertises(REQUEUE_CAPABILITY);
                if native {
                    // Sent before this first init could say which kind of CLI
                    // this is: the CLI's own queue takes them from here.
                    self.hand_held_to_cli(step);
                }
                self.model = frame["model"].as_str().map(String::from);
                if let Some(mode) = frame["permissionMode"].as_str() {
                    self.current_mode = Some(mode.to_string());
                }
                step.events.push(self.init_event());
                // 2.1.219+: `--mcp-config` entries the CLI skipped as invalid
                // (absent from mcp_servers[] without a word otherwise). The
                // /mcp panel would just not list them — say so once.
                if let Some(errors) = frame["mcp_server_errors"]
                    .as_array()
                    .filter(|a| !a.is_empty())
                {
                    let names: Vec<String> = errors
                        .iter()
                        .take(8)
                        .filter_map(|e| {
                            let name = e["name"].as_str()?;
                            let name = truncate_label(name, 60);
                            Some(match e["message"].as_str().filter(|m| !m.is_empty()) {
                                Some(m) => format!("{name} ({})", truncate_label(m, 80)),
                                None => name,
                            })
                        })
                        .collect();
                    if !names.is_empty() {
                        let text = format!("MCP server config skipped: {}", names.join(", "));
                        if self.mcp_errors_shown.as_deref() != Some(text.as_str()) {
                            self.flush_prose(step);
                            step.events.push(AgentEvent::Notice { text: text.clone() });
                            self.mcp_errors_shown = Some(text);
                        }
                    }
                } else {
                    // Gone: the same trouble coming back is said again.
                    self.mcp_errors_shown = None;
                }
                // Plugins that did not load (2.1.323 adds the ones managed
                // settings enable; a `--plugin-dir` miss was listed before).
                // The CLI starts without them and says nothing else.
                match plugin_errors_notice(&frame["plugin_errors"]) {
                    Some(text) if self.plugin_errors_shown.as_deref() != Some(text.as_str()) => {
                        self.flush_prose(step);
                        step.events.push(AgentEvent::Notice { text: text.clone() });
                        self.plugin_errors_shown = Some(text);
                    }
                    Some(_) => {}
                    None => self.plugin_errors_shown = None,
                }
            }
            // The whole command list again, after a mid-session change: MCP
            // servers that connected after `initialize` (their prompts, and
            // from 2.1.332 their skills as `server:skill`), skills found as
            // the agent works in a subfolder. The schema says to replace the
            // cached list. Journaled only when it differs: `Catalog` carries
            // the full set. A frame without the list changes nothing.
            Some("commands_changed") if frame["commands"].is_array() => {
                let commands = claude_slash_commands(&frame["commands"]);
                if commands != self.slash_commands {
                    self.slash_commands = commands;
                    step.events.push(AgentEvent::Catalog {
                        models: self.models.clone(),
                        modes: claude_modes(),
                        slash_commands: self.slash_commands.clone(),
                    });
                }
            }
            // Remote Control bridge lifecycle (2.1.259).
            Some("bridge_state") => self.on_bridge_state(frame, step),
            // 2.1.317: sent once, as the CLI exits, when a full disk or quota
            // lost its writes. A lost transcript means a reopen misses turns.
            Some("session_writes_lost") => {
                if let Some(text) = writes_lost_notice(frame) {
                    self.flush_prose(step);
                    step.events.push(AgentEvent::Notice { text });
                }
            }
            // The CLI's own host-facing notices (`level`: info shows only in
            // transcript mode there; notice/suggestion/warning are visible).
            // Hook "says:" lines, model-switch notices, … ride this frame.
            Some("informational") => {
                let level = frame["level"].as_str().unwrap_or("notice");
                if level == "info" {
                    return;
                }
                if let Some(text) = frame["content"].as_str().filter(|t| !t.trim().is_empty()) {
                    self.flush_prose(step);
                    step.events.push(AgentEvent::Notice {
                        text: cap_output(text.trim()).0,
                    });
                }
            }
            // Output of a local slash command (`/context`, `/usage`, …) —
            // the CLI wraps it in <local-command-stdout>/<…-stderr> tags and
            // renders it as assistant-style text; here it is a notice.
            // The CLI's own notices. `stop-hook-block-cap` (2.1.300): a Stop
            // hook — `/goal`'s check — blocked the agent's stop too many times
            // in a row, so the turn ended anyway; the goal stays set.
            Some("notification") => {
                if frame["key"] == "stop-hook-block-cap" {
                    if let Some(text) = frame["text"].as_str().filter(|t| !t.trim().is_empty()) {
                        self.flush_prose(step);
                        step.events.push(AgentEvent::Notice {
                            text: truncate_label(text.trim(), STATUS_DETAIL_MAX),
                        });
                    }
                }
            }
            Some("local_command_output") => {
                if let Some(text) = frame["content"].as_str() {
                    let text = local_command_text(text);
                    if !text.is_empty() {
                        self.flush_prose(step);
                        step.events.push(AgentEvent::Notice {
                            text: cap_output(&text).0,
                        });
                    }
                }
            }
            // Subagent status frames — the official surface is the Task tool
            // row ("Agent: …"), never a nested transcript. When the task id
            // matches a Task tool_use id the updates land on that card;
            // otherwise a standalone agent row is synthesized.
            Some("task_started") => {
                // Only the subagent lane renders Agent rows. Newer CLIs also
                // route bash/workflows through task_* with other task_type
                // values (local_bash, local_workflow, …) — those belong to
                // the background surface, which adopts strictly from
                // `background_tasks_changed` (this frame only enriches; see
                // on_background_started for why it cannot adopt). An ABSENT
                // task_type stays a subagent (older wire shape).
                if frame["task_type"]
                    .as_str()
                    .is_some_and(|t| t != "local_agent")
                {
                    self.on_background_started(frame, step);
                    return;
                }
                let task_id = frame["task_id"].as_str().unwrap_or_default().to_string();
                if task_id.is_empty() {
                    return;
                }
                let description = frame["description"].as_str().unwrap_or("subagent");
                if self.task_labels.len() < TASK_LABELS_CAP {
                    self.task_labels
                        .insert(task_id.clone(), truncate_label(description, BG_LABEL_MAX));
                }
                // Prefer landing progress on the Task/Agent tool card that
                // spawned this agent. Newer CLIs name it exactly
                // (`tool_use_id`) — trust it OUTRIGHT, even before the
                // assistant frame carrying the tool_use lands (task_started
                // can outrun it; an update for a not-yet-rendered id is
                // dropped by the client, which beats a duplicate row).
                // Older CLIs fall back to the description heuristic (same
                // string, not yet claimed) — which misbinds
                // visually-identical parallel agents, so the exact key wins.
                let claimed: std::collections::HashSet<&String> = self.task_rows.values().collect();
                let existing = frame["tool_use_id"].as_str().map(String::from).or_else(|| {
                    self.agent_tools
                        .iter()
                        .find(|(id, desc)| desc.as_str() == description && !claimed.contains(*id))
                        .map(|(id, _)| id.clone())
                });
                let row = match existing {
                    Some(id) => {
                        self.task_rows.insert(task_id.clone(), id.clone());
                        id
                    }
                    None => {
                        let row = format!("task:{task_id}");
                        self.task_rows.insert(task_id.clone(), row.clone());
                        step.events.push(AgentEvent::ToolCall {
                            id: row.clone(),
                            kind: ToolKind::Agent,
                            title: format!("Agent: {description}"),
                            locations: Vec::new(),
                            status: ToolStatus::InProgress,
                            cross_turn: false,
                            command: None,
                        });
                        row
                    }
                };
                if self.subagents.len() < TASK_LABELS_CAP {
                    self.subagents.entry(row.clone()).or_default();
                }
                self.note_subagent(
                    &row,
                    Some(&task_id),
                    None,
                    frame["subagent_type"].as_str(),
                    step,
                );
            }
            Some("task_progress") => {
                // A workflow lane's progress carries the per-agent
                // `workflow_progress` array — fold it into the background
                // set (the tray's dot row). Workflow lanes are never in
                // task_rows, so the row path below no-ops for them.
                if frame["workflow_progress"].is_array() {
                    self.on_workflow_progress(frame, step);
                }
                let task_id = frame["task_id"].as_str().unwrap_or_default();
                let Some(row) = self.task_rows.get(task_id).cloned() else {
                    return;
                };
                // What it is doing now: the CLI's own summary, else its
                // activity line (2.1.281 `description`, "Running wc -c"),
                // else the bare tool name; then the footprint. Driver-built
                // (not a client timer) so replay reproduces it.
                let mut line = String::new();
                if let Some(s) = frame["summary"]
                    .as_str()
                    .or(frame["description"].as_str())
                    .or(frame["last_tool_name"].as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    line.push_str(&truncate_label(s, BG_LABEL_MAX));
                }
                if let Some(stats) = subagent_stats(&frame["usage"]) {
                    if !line.is_empty() {
                        line.push_str(" · ");
                    }
                    line.push_str(&stats);
                }
                step.events.push(AgentEvent::ToolCallUpdate {
                    id: row,
                    status: ToolStatus::InProgress,
                    content: if line.is_empty() {
                        None
                    } else {
                        Some(ToolContent::Output {
                            text: line,
                            truncated: false,
                        })
                    },
                });
            }
            // Safety flagged the reply: the CLI switches model, withdraws
            // the flagged output (direction "retry"/"revert"), and retries.
            // `content` is the CLI's own user-facing banner.
            Some("model_refusal_fallback") => {
                let to = frame["fallback_model"].as_str().unwrap_or_default();
                if to.is_empty() {
                    return;
                }
                let direction = frame["direction"].as_str().unwrap_or_default();
                let retracted = frame["retracted_message_uuids"]
                    .as_array()
                    .is_some_and(|a| !a.is_empty());
                self.model = Some(to.to_string());
                step.events.push(AgentEvent::ModelSwitched {
                    from: frame["original_model"].as_str().map(String::from),
                    to: to.to_string(),
                    reason: frame["api_refusal_category"]
                        .as_str()
                        .map(String::from)
                        .or(Some("safety flag".into())),
                    retract_current_turn: retracted
                        || direction == "retry"
                        || direction == "revert",
                });
                if let Some(banner) = frame["content"].as_str() {
                    if !banner.is_empty() {
                        step.events.push(AgentEvent::Notice {
                            text: banner.to_string(),
                        });
                    }
                }
            }
            // Fable needed usage credits; the CLI switched to the default
            // model (choice: consent/switch_default/cancelled).
            Some("model_consent_fallback") => {
                let to = frame["fallback_model"].as_str().unwrap_or_default();
                if to.is_empty() {
                    return;
                }
                self.model = Some(to.to_string());
                step.events.push(AgentEvent::ModelSwitched {
                    from: None,
                    to: to.to_string(),
                    reason: Some("Fable 5 requires usage credits".into()),
                    retract_current_turn: false,
                });
            }
            // Mode changes the CLI makes on its own (plan exits, applied
            // setMode suggestions) ride system/status. The same frame owns
            // compaction's real lifecycle: start is emitted before any
            // assistant frame, so it must also open the turn boundary (manual
            // /compact otherwise looked idle until it finished).
            Some("status") => {
                // The window runs from the request that carries the taken
                // prompt (its uuid is listed, live 2.1.310).
                if frame["status"] == "requesting" {
                    if let Some(t) = self.taken.as_mut() {
                        let carried = frame["user_message_uuids"]
                            .as_array()
                            .is_some_and(|ids| ids.iter().any(|u| u == t.id.as_str()));
                        if carried {
                            t.deadline = std::time::Instant::now()
                                + Duration::from_millis(REQUEUE_WINDOW_MS);
                        }
                    }
                }
                if frame["status"] == "compacting" {
                    if !self.compaction_active {
                        self.settle_awaited_compaction(step);
                        self.ensure_turn(step);
                        self.compaction_active = true;
                        self.compaction_completed = false;
                        step.events.push(AgentEvent::ContextCompaction {
                            phase: CompactionPhase::Started,
                            pre_tokens: None,
                            trigger: None,
                        });
                    }
                } else if let Some(result) = frame["compact_result"].as_str() {
                    if result == "failed" && self.compaction_active {
                        // An auto attempt can fail and the turn carry on
                        // (live 2.1.302: `compact_error: "too_few_groups"`).
                        self.compaction_active = false;
                        self.compaction_completed = true;
                        step.events.push(AgentEvent::ContextCompaction {
                            phase: CompactionPhase::Failed,
                            pre_tokens: None,
                            trigger: None,
                        });
                    } else if result == "success" && self.compaction_active {
                        // The boundary follows with the trigger and the token
                        // count (live 2.1.302: status success, then the
                        // boundary); `settle_awaited_compaction` completes it
                        // if it never comes.
                        self.compaction_active = false;
                        self.compaction_awaiting_boundary = true;
                    }
                }
                if let Some(mode) = frame["permissionMode"].as_str() {
                    if self.current_mode.as_deref() != Some(mode) {
                        self.current_mode = Some(mode.to_string());
                        step.events.push(AgentEvent::ModeChanged {
                            mode_id: mode.to_string(),
                            chosen: false,
                        });
                    }
                }
            }
            Some("compact_boundary") => {
                let metadata = &frame["compact_metadata"];
                let pre = metadata["pre_tokens"].as_u64();
                let trigger = match metadata["trigger"].as_str() {
                    Some("auto") => Some(CompactionTrigger::Auto),
                    Some("manual") => Some(CompactionTrigger::Manual),
                    _ => None,
                };
                self.compaction_active = false;
                self.compaction_awaiting_boundary = false;
                if !self.compaction_completed {
                    self.compaction_completed = true;
                    step.events.push(AgentEvent::ContextCompaction {
                        phase: CompactionPhase::Completed,
                        pre_tokens: pre,
                        trigger,
                    });
                }
            }
            // Thinking progress rides its own system frames — present even
            // when the display is summarized and no thought text streams,
            // so the status row never claims "starting" through a think.
            Some("thinking_tokens") => {
                let tokens = frame["estimated_tokens"].as_u64().unwrap_or(0);
                // The estimate is per thinking block: a drop means a new
                // block in the same call — bank the closed one's total.
                if tokens < self.block_thinking_estimate {
                    self.call_thinking_base += self.block_thinking_estimate;
                    self.thinking_emitted = 0;
                }
                self.block_thinking_estimate = tokens;
                if tokens >= self.thinking_emitted + 256 || self.thinking_emitted == 0 {
                    self.thinking_emitted = tokens.max(1);
                    step.events.push(AgentEvent::ThinkingTokens { tokens });
                }
                let live = self.turn_output_tokens + self.call_thinking_base + tokens;
                if live >= self.turn_tokens_emitted + 256 || self.turn_tokens_emitted == 0 {
                    self.turn_tokens_emitted = live.max(1);
                    step.events.push(AgentEvent::TurnTokens { output: live });
                }
            }
            // Post-turn status line `{status_category, status_detail,
            // needs_action, summarizes_uuid}` (2.1.207+) — the session's own
            // "where things stand" one-liner. Live it follows the result of
            // workflow-lifecycle turns ONLY (plain echo/tool turns emit
            // none). Mapped latest-wins; `summarizes_uuid` is dropped
            // (nothing here keys transcript blocks by uuid). A detail-less
            // frame carries nothing a rail could show, so it maps to nothing.
            // The CLI's own spinner line for what it is doing now ("Counting
            // files"); `detail: null` clears it (live 2.1.281, emitted after
            // the result too). Session-level even when a subagent drives it.
            Some("task_summary") => {
                let detail = frame["detail"]
                    .as_str()
                    .map(str::trim)
                    .filter(|d| !d.is_empty())
                    .map(|d| truncate_label(d, STATUS_DETAIL_MAX));
                if detail != self.activity_line {
                    self.activity_line = detail.clone();
                    step.events.push(AgentEvent::ActivityLine { detail });
                }
            }
            Some("post_turn_summary") => {
                let detail = frame["status_detail"].as_str().unwrap_or_default().trim();
                if detail.is_empty() {
                    return;
                }
                // `needs_action` rides as a STRING on the live wire (empty =
                // nothing needed); tolerate a bool spelling too.
                let needs_action = match &frame["needs_action"] {
                    Value::Bool(b) => *b,
                    Value::String(s) => !s.trim().is_empty(),
                    _ => false,
                };
                step.events.push(AgentEvent::SessionStatus {
                    category: frame["status_category"]
                        .as_str()
                        .filter(|c| !c.is_empty())
                        .map(|c| truncate_label(c, STATUS_DETAIL_MAX)),
                    detail: truncate_label(detail, STATUS_DETAIL_MAX),
                    needs_action,
                });
            }
            // Background-lane status patch: `{task_id, patch:{status,
            // end_time}}`. A terminal status removes the task from the live
            // set — but the VERDICT notice waits for the task_notification
            // that follows (live order at settle: background_tasks_changed
            // [] → task_updated {terminal} → task_notification {summary}),
            // so the identity parks in `departed_background` meanwhile. A
            // non-terminal status is a live patch. Unknown ids (subagent
            // lane, already departed) are ignored.
            Some("task_updated") => {
                let task_id = frame["task_id"].as_str().unwrap_or_default();
                let Some(status) = frame["patch"]["status"].as_str() else {
                    return;
                };
                let Some(idx) = self.background_tasks.iter().position(|t| t.id == task_id) else {
                    return;
                };
                if matches!(status, "completed" | "failed" | "stopped" | "killed") {
                    let task = self.background_tasks.remove(idx);
                    self.park_departed(task);
                    self.emit_background_tasks(Vec::new(), step);
                } else {
                    // Compare truncated-to-truncated: the stored status went
                    // through the cap, so a raw over-cap status would never
                    // equal it and every identical re-send would re-journal
                    // the whole set.
                    let status = truncate_label(status, BG_LABEL_MAX);
                    if self.background_tasks[idx].status != status {
                        self.background_tasks[idx].status = status;
                        self.emit_background_tasks(Vec::new(), step);
                    }
                }
            }
            // The authoritative level-set: REPLACE our set with the wire's
            // (empty/absent tasks = none left). Known entries keep their
            // stamp and status; unknown ones are adopted (a task_started we
            // never saw — at spawn this frame even PRECEDES task_started);
            // removed ones park in `departed_background` so the verdict
            // arriving moments later (task_notification) can still fold.
            Some("background_tasks_changed") => {
                let now = crate::now_ms();
                let empty = Vec::new();
                let wire = frame["tasks"].as_array().unwrap_or(&empty);
                // Walk the untrusted wire list from the TAIL and stop once
                // full — bounded work and allocations however long the frame
                // is, keeping the newest entries (the same policy as the
                // started-path cap); reversed back to wire order below.
                let mut next: Vec<BackgroundTask> = Vec::new();
                for t in wire.iter().rev() {
                    if next.len() >= BG_TASKS_CAP {
                        break;
                    }
                    let Some(id) = t["task_id"].as_str().filter(|id| !id.is_empty()) else {
                        continue;
                    };
                    // Dedupe within the frame too: a repeated id would
                    // journal a set the client's keyed render chokes on.
                    if next.iter().any(|b| b.id == id) {
                        continue;
                    }
                    let mut task =
                        if let Some(existing) = self.background_tasks.iter().find(|b| b.id == id) {
                            existing.clone()
                        } else if let Some(mut revived) = self.unpark_departed(id) {
                            // Re-listed after departing (a straggler snapshot or
                            // a restart): same identity, original stamp — never
                            // a duplicate residency.
                            revived.status = "running".into();
                            revived
                        } else {
                            match background_task_from_wire(t, now) {
                                Some(task) => task,
                                None => continue,
                            }
                        };
                    // The flag can flip on a live entry (the set re-emits).
                    task.ambient = t["ambient"] == json!(true);
                    // A foreground subagent moved to the background arrives
                    // here with its model already known.
                    if task.model.is_none() {
                        task.model = self
                            .subagents
                            .values()
                            .find(|facts| facts.agent_id.as_deref() == Some(id))
                            .and_then(|facts| facts.model.clone());
                    }
                    next.push(task);
                }
                next.reverse();
                if next != self.background_tasks {
                    let old = std::mem::replace(&mut self.background_tasks, next);
                    for gone in old {
                        if !self.background_tasks.iter().any(|t| t.id == gone.id) {
                            self.park_departed(gone);
                        }
                    }
                    self.emit_background_tasks(Vec::new(), step);
                }
            }
            Some("task_notification") => {
                let task_id = frame["task_id"].as_str().unwrap_or_default();
                let status = frame["status"].as_str().unwrap_or("completed");
                // Every subagent — foreground or backgrounded — closes on this
                // frame, whose `summary` is its final report (live 2.1.281).
                // This turn's agents are in task_rows; a backgrounded one that
                // outlived its turn is a `local_agent` lane in the set.
                let row = self.task_rows.remove(task_id);
                let row_label = self.task_labels.remove(task_id);
                self.subagents
                    .retain(|_, facts| facts.agent_id.as_deref() != Some(task_id));
                // take_background consumes the ONE residency the id has —
                // live set (notification first) or departed (set-removal
                // first, the live-verified settle order) — so the verdict
                // folds exactly once. Deliberately NOT an early return: a
                // BACKGROUNDED SUBAGENT is tracked in both lanes (the set
                // reports it AND task_rows still maps its Agent row), and
                // the row close below must also run so a failed/stopped
                // agent never renders green.
                let background = self.take_background(task_id);
                let is_agent = row.is_some()
                    || background
                        .as_ref()
                        .is_some_and(|t| t.task_type == "local_agent");
                let mut label = row_label;
                if let Some(task) = background {
                    // A workflow's launching card gets the run's final line —
                    // the launch text it held was scaffolding; the verdict +
                    // agent count + elapsed is what the transcript should
                    // keep. Terminal status always applies client-side, so a
                    // failed run flips the (launch-completed) card red.
                    let elapsed_ms = frame["usage"]["duration_ms"]
                        .as_u64()
                        .unwrap_or_else(|| crate::now_ms().saturating_sub(task.started_at_ms));
                    if let Some(ev) = workflow_card_close(&task, status, Some(elapsed_ms)) {
                        step.events.push(ev);
                    }
                    // A subagent's close is its SubagentFinished line below;
                    // the set just shrinks.
                    let quiet = task.ambient
                        || frame["ambient"] == json!(true)
                        || frame["skip_transcript"] == json!(true);
                    let closed = if is_agent {
                        label.get_or_insert(task.description);
                        Vec::new()
                    } else if quiet {
                        // Housekeeping: the set shrinks, the transcript
                        // stays quiet (the wire asks hosts to hide it).
                        Vec::new()
                    } else {
                        let summary = frame["summary"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(|s| truncate_label(s, BG_LABEL_MAX))
                            // A stop's summary is the description verbatim
                            // (live-verified) — an echo, not information.
                            .filter(|s| *s != task.description);
                        vec![BackgroundTaskClose {
                            id: task.id,
                            description: task.description,
                            status: truncate_label(status, BG_LABEL_MAX),
                            summary,
                            // A PATH, not prose: ellipsizing would corrupt it
                            // into a nonexistent file — an oversized one is
                            // dropped whole.
                            output_file: frame["output_file"]
                                .as_str()
                                .filter(|s| s.len() <= BG_PATH_MAX)
                                .map(String::from),
                            monitor: task.monitor,
                        }]
                    };
                    self.emit_background_tasks(closed, step);
                }
                if let Some(row) = &row {
                    // Synthesized rows always close here. A real Agent tool
                    // card gets its authoritative completion from the
                    // tool_result — EXCEPT a failed/stopped verdict, which
                    // must land now so a killed agent never renders green
                    // (the later tool_result, if any, simply re-confirms).
                    let ok = status != "failed";
                    if row.starts_with("task:") || !ok || status == "stopped" {
                        let mut line = String::new();
                        if let Some(s) = frame["summary"].as_str() {
                            line.push_str(s);
                        } else if status == "stopped" {
                            line.push_str("stopped");
                        }
                        if let Some(stats) = subagent_stats(&frame["usage"]) {
                            if !line.is_empty() {
                                line.push_str(" · ");
                            }
                            line.push_str(&stats);
                        }
                        let (line, truncated) = cap_output(&line);
                        step.events.push(AgentEvent::ToolCallUpdate {
                            id: row.clone(),
                            status: if ok {
                                ToolStatus::Completed
                            } else {
                                ToolStatus::Failed
                            },
                            content: if line.is_empty() {
                                None
                            } else {
                                Some(ToolContent::Output {
                                    text: line,
                                    truncated,
                                })
                            },
                        });
                    }
                }
                if is_agent {
                    let label = label.unwrap_or_else(|| "subagent".into());
                    let result = frame["summary"]
                        .as_str()
                        .map(str::trim)
                        // A stop's summary echoes the description.
                        .filter(|s| !s.is_empty() && *s != label)
                        .map(|s| truncate_label(s, SUBAGENT_RESULT_MAX));
                    step.events.push(AgentEvent::SubagentFinished {
                        id: row.or_else(|| wire_tool_use_id(frame)),
                        label: truncate_label(&label, BG_LABEL_MAX),
                        status: truncate_label(status, BG_LABEL_MAX),
                        result,
                        stats: subagent_stats(&frame["usage"]),
                    });
                }
            }
            _ => {}
        }
    }

    /// A background lane's `task_started` (non-`local_agent` task_type:
    /// local_bash, local_workflow, …) — **enrichment only, never adoption.**
    ///
    /// `background_tasks_changed` is the SOLE authority for set membership.
    /// This frame cannot decide it, because a FOREGROUND long-running Bash
    /// emits a `task_started` with the same field set and the same
    /// `task_type: "local_bash"` as a backgrounded one — the values differ
    /// (ids, description), but no field's PRESENCE or value distinguishes the
    /// two lanes (live-probed 2.1.212). What actually separates them
    /// is that only a genuinely backgrounded task is announced in a
    /// `background_tasks_changed` set; a foreground command never appears in
    /// one. Adopting from this frame therefore parked every slow foreground
    /// command in the background tray for as long as it ran ("background
    /// task running" over a command the user was watching run in the
    /// foreground).
    ///
    /// Both real background lanes are announced BEFORE their `task_started`
    /// (live order, 2.1.212: `background_tasks_changed` with the task →
    /// `task_started`; verified for local_bash and local_workflow), so the
    /// entry is already adopted by the time this runs and nothing is lost.
    /// Only `task_started` carries `workflow_name`/`tool_use_id`, so fold
    /// those onto it here. An id we don't know is IGNORED — if a future CLI
    /// ever flipped that order the set change still adopts the task, just
    /// without those two fields (a degraded row, not a phantom one).
    fn on_background_started(&mut self, frame: &Value, step: &mut DriverStep) {
        let Some(task_id) = frame["task_id"].as_str().filter(|id| !id.is_empty()) else {
            return;
        };
        let Some(existing) = self.background_tasks.iter_mut().find(|t| t.id == task_id) else {
            return;
        };
        if let Some(id) = wire_tool_use_id(frame) {
            existing.tool_use_id = Some(id);
        }
        let monitor = existing
            .tool_use_id
            .as_ref()
            .is_some_and(|id| self.monitor_tools.contains(id));
        let name = wire_workflow_name(frame);
        if (name.is_some() && existing.workflow_name != name) || monitor != existing.monitor {
            if name.is_some() {
                existing.workflow_name = name;
            }
            existing.monitor = monitor;
            self.emit_background_tasks(Vec::new(), step);
        }
    }

    /// A workflow lane's per-agent progress (`task_progress` with a
    /// `workflow_progress` array — live-probed 2.1.207, PROTOCOL.md Pass
    /// 15). Folds the wire's agent list into the task's `agents` (newest
    /// [`WF_AGENTS_CAP`] kept; totals counted over the whole list so the
    /// count stays honest beyond the cap) and re-emits the level-set ONLY
    /// on a transition — the stored fields exclude the wire's per-tick
    /// churn (tokens-while-running, lastProgressAt), so equality between
    /// ticks is the common case and the journal stays quiet. Also ticks a
    /// "N/M agents done" content line onto the launching Workflow card:
    /// the client's status guard keeps the (long-completed) card's status,
    /// content still applies.
    fn on_workflow_progress(&mut self, frame: &Value, step: &mut DriverStep) {
        let task_id = frame["task_id"].as_str().unwrap_or_default();
        let empty = Vec::new();
        let wire = frame["workflow_progress"].as_array().unwrap_or(&empty);
        let mut total = 0u64;
        let mut done = 0u64;
        // Walk the untrusted list from the TAIL so the kept entries are the
        // newest however long the frame is; reversed back to wire order.
        // The seen-set dedupes the WHOLE frame (newest occurrence wins), so
        // the totals stay honest even for dupes beyond the storage cap and
        // the client's keyed dot render never sees a repeated index.
        let mut seen: HashSet<u64> = HashSet::new();
        let mut agents: Vec<WorkflowAgent> = Vec::new();
        for a in wire.iter().rev() {
            if a["type"].as_str() != Some("workflow_agent") {
                continue;
            }
            let index = a["index"].as_u64().unwrap_or(0);
            if !seen.insert(index) {
                continue;
            }
            total += 1;
            let state = a["state"].as_str().unwrap_or("start");
            if state == "done" {
                done += 1;
            }
            if agents.len() < WF_AGENTS_CAP {
                agents.push(WorkflowAgent {
                    index,
                    label: truncate_label(
                        a["label"]
                            .as_str()
                            .or(a["promptPreview"].as_str())
                            .unwrap_or("agent"),
                        WF_AGENT_LABEL_MAX,
                    ),
                    state: truncate_label(state, WF_AGENT_LABEL_MAX),
                    result_preview: a["resultPreview"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(|s| truncate_label(s, WF_AGENT_LABEL_MAX)),
                });
            }
        }
        // A frame that parsed to NOTHING never overwrites folded state: the
        // wire omits the array on aggregate ticks today, but an explicit []
        // (unversioned wire) must not wipe a live dot row back to 0/0.
        if total == 0 {
            return;
        }
        agents.reverse();
        // The settle order removes the task from the live set ms before the
        // verdict; a trailing progress frame in that window still patches
        // the PARKED task in place — silently (no level-set emit, no card
        // tick: it is not in the emitted set, and the imminent close prints
        // the corrected counts) — so the final line can't undercount.
        let Some(idx) = self.background_tasks.iter().position(|t| t.id == task_id) else {
            if let Some(parked) = self
                .departed_background
                .iter_mut()
                .find(|t| t.id == task_id)
            {
                parked.agents = agents;
                parked.agents_total = total;
                parked.agents_done = done;
            }
            return;
        };
        let task = &mut self.background_tasks[idx];
        if task.agents == agents && task.agents_total == total && task.agents_done == done {
            return;
        }
        task.agents = agents;
        task.agents_total = total;
        task.agents_done = done;
        let card = task.tool_use_id.clone();
        // Set-wide dot-row budget: the level-set event carries EVERY task,
        // and the journal replaces an oversized entry with an Error that
        // would wipe the tray — shed the OLDEST other tasks' dot rows
        // (aggregates stay) before this event is built.
        let mut stored: usize = self.background_tasks.iter().map(|t| t.agents.len()).sum();
        if stored > WF_AGENTS_SET_BUDGET {
            for (i, task) in self.background_tasks.iter_mut().enumerate() {
                if i == idx || task.agents.is_empty() {
                    continue;
                }
                stored -= task.agents.len();
                task.agents = Vec::new();
                if stored <= WF_AGENTS_SET_BUDGET {
                    break;
                }
            }
        }
        self.emit_background_tasks(Vec::new(), step);
        if let Some(card) = card {
            step.events.push(card_update(
                card,
                ToolStatus::InProgress,
                format!("{done}/{total} agents done"),
            ));
        }
    }

    /// Fold what a frame says about the subagent on `row` and tell clients
    /// when it is news: one `SubagentInfo` carrying everything known, and the
    /// model onto the agent's background lane, if it has one. Only for a
    /// subagent whose row this driver opened or is about to (`agent_tools`) —
    /// a nested subagent's frames name a tool call inside a hidden
    /// transcript, which has no row here.
    fn note_subagent(
        &mut self,
        row: &str,
        agent_id: Option<&str>,
        model: Option<&str>,
        agent_type: Option<&str>,
        step: &mut DriverStep,
    ) {
        if !self.subagents.contains_key(row) {
            if !self.agent_tools.contains_key(row) || self.subagents.len() >= TASK_LABELS_CAP {
                return;
            }
            self.subagents
                .insert(row.to_string(), SubagentFacts::default());
        }
        let Some(facts) = self.subagents.get_mut(row) else {
            return;
        };
        use crate::subagent::{learn_label, SUBAGENT_ID_MAX, SUBAGENT_MODEL_MAX};
        // `<synthetic>` is the CLI's own placeholder on error frames.
        fn real(value: Option<&str>) -> Option<&str> {
            value.filter(|v| *v != "<synthetic>")
        }
        let mut changed = learn_label(&mut facts.agent_id, real(agent_id), SUBAGENT_ID_MAX);
        changed |= learn_label(&mut facts.model, real(model), SUBAGENT_MODEL_MAX);
        changed |= learn_label(&mut facts.agent_type, real(agent_type), SUBAGENT_ID_MAX);
        if !changed {
            return;
        }
        step.events.push(AgentEvent::SubagentInfo {
            id: row.to_string(),
            agent_id: facts.agent_id.clone(),
            model: facts.model.clone(),
            agent_type: facts.agent_type.clone(),
        });
        let (Some(agent_id), Some(model)) = (facts.agent_id.clone(), facts.model.clone()) else {
            return;
        };
        if let Some(task) = self.background_tasks.iter_mut().find(|t| t.id == agent_id) {
            if task.model.as_deref() != Some(model.as_str()) {
                task.model = Some(model);
                self.emit_background_tasks(Vec::new(), step);
            }
        }
    }

    /// One `BackgroundTasks` event carrying the WHOLE current set (level-set
    /// semantics — the reducer replaces, so replay converges on the last
    /// event) plus any tasks that just left it with a verdict.
    fn emit_background_tasks(&self, closed: Vec<BackgroundTaskClose>, step: &mut DriverStep) {
        step.events.push(AgentEvent::BackgroundTasks {
            tasks: self.background_tasks.clone(),
            closed,
        });
    }

    /// Park a task that left the live set before its verdict landed, so the
    /// task_notification arriving moments later can still fold it. Bounded
    /// FIFO — an entry whose notification never comes just ages out.
    fn park_departed(&mut self, task: BackgroundTask) {
        if self.departed_background.iter().any(|t| t.id == task.id) {
            return;
        }
        self.departed_background.push_back(task);
        if self.departed_background.len() > BG_TASKS_CAP {
            self.departed_background.pop_front();
        }
    }

    /// Pull a task back OUT of the departed buffer (a re-listed/restarted
    /// id): together with the park/adopt paths this keeps an id in AT MOST
    /// ONE of {live set, departed}, and its original start stamp survives
    /// the round-trip instead of resetting to "now".
    fn unpark_departed(&mut self, task_id: &str) -> Option<BackgroundTask> {
        self.departed_background
            .iter()
            .position(|t| t.id == task_id)
            .and_then(|idx| self.departed_background.remove(idx))
    }

    /// Consume a background task's identity wherever it lives — the live
    /// set or the departed buffer. Single residency means a verdict that
    /// takes it here folds exactly once.
    fn take_background(&mut self, task_id: &str) -> Option<BackgroundTask> {
        if let Some(idx) = self.background_tasks.iter().position(|t| t.id == task_id) {
            return Some(self.background_tasks.remove(idx));
        }
        self.unpark_departed(task_id)
    }

    /// Is this id one of ours (live or departed)? The StopTask router's
    /// lane test — departed counts because a stop clicked in the
    /// removed-but-unverdicted window is a race with the finish, not a
    /// subagent row.
    fn background_knows(&self, task_id: &str) -> bool {
        self.background_tasks.iter().any(|t| t.id == task_id)
            || self.departed_background.iter().any(|t| t.id == task_id)
    }

    /// `{type:"rate_limit_event", rate_limit_info:{status, rateLimitType,
    /// utilization (0-1), resetsAt (epoch s), overageInUse}}`. status
    /// "allowed" means the window is fine (the header chip still updates);
    /// "rejected" means requests are being refused.
    fn on_rate_limit(&mut self, frame: &Value, step: &mut DriverStep) {
        let info = &frame["rate_limit_info"];
        if !info.is_object() {
            return;
        }
        let status = info["status"].as_str().unwrap_or_default();
        let label = match info["rateLimitType"].as_str() {
            Some("five_hour") => Some("session limit"),
            Some("seven_day") => Some("weekly limit"),
            Some("seven_day_opus") => Some("weekly Opus limit"),
            Some("seven_day_sonnet") => Some("weekly Sonnet limit"),
            Some("seven_day_overage_included") => Some("Fable 5 limit"),
            Some("overage") => Some("usage credit limit"),
            other => other,
        };
        // Every request's frame carries both plan windows (live 2.1.300:
        // `unifiedWindows {five_hour, seven_day: {utilization 0-1, resetsAt}}`),
        // whichever one `rateLimitType` names.
        let windows = [
            ("five_hour", "session limit"),
            ("seven_day", "weekly limit"),
        ]
        .into_iter()
        .filter_map(|(key, label)| {
            let window = &info["unifiedWindows"][key];
            Some(UsageWindow {
                label: label.to_string(),
                utilization: (window["utilization"].as_f64()? * 100.0).clamp(0.0, 100.0),
                resets_at: window["resetsAt"].as_u64().map(|secs| secs.to_string()),
            })
        })
        .collect();
        step.events.push(AgentEvent::RateLimit {
            utilization: (info["utilization"].as_f64().unwrap_or(0.0) * 100.0).clamp(0.0, 100.0),
            resets_at: info["resetsAt"].as_u64().map(|secs| secs.to_string()),
            label: label.map(String::from),
            limit_reached: status == "rejected",
            windows,
        });
    }

    /// `user` frames: tool results, plus the message uuid that moves the
    /// fork anchor (the transcript position rewinds resume AT).
    fn on_user_frame(&mut self, frame: &Value, step: &mut DriverStep) {
        if let Some(uuid) = frame["uuid"].as_str() {
            self.last_msg_uuid = Some(uuid.to_string());
        }
        self.on_tool_results(&frame["message"], frame.get("tool_use_result"), step);
        // An agent launched in the background answers at once with the model
        // it resolved to (live 2.1.289: `tool_use_result {status:
        // "async_launched", agentId, resolvedModel}`) — before the subagent's
        // first frame.
        if let Some(model) = frame["tool_use_result"]["resolvedModel"].as_str() {
            let row = frame["message"]["content"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|b| b["type"] == "tool_result")
                .and_then(|b| b["tool_use_id"].as_str());
            if let Some(row) = row {
                self.note_subagent(
                    row,
                    frame["tool_use_result"]["agentId"].as_str(),
                    Some(model),
                    None,
                    step,
                );
            }
        }
        if frame["isSynthetic"] == json!(true) {
            // The CLI's own words to the model — a Stop hook's "not yet"
            // (live 2.1.300: `/goal`'s failed check) or the compaction
            // summary (2.1.302) — never a message.
            if let Some(text) = frame["message"]["content"]
                .as_array()
                .and_then(|blocks| blocks.iter().find_map(|b| b["text"].as_str()))
            {
                if let Some(goal) = self.goal.on_stop_feedback(text) {
                    self.flush_prose(step);
                    step.events.push(goal);
                }
            }
            return;
        }
        self.on_remote_user_text(frame, step);
    }

    /// A text `user` frame we did not write. With the Remote Control bridge
    /// CONNECTED, a message typed on a phone / claude.ai enters the CLI's
    /// queue through the bridge and runs as a turn — nothing crossed our
    /// stdin, so the only trace on this wire is the CLI's own `user` frame.
    /// Gated hard: bridge connected, not a `--replay-user-messages` echo
    /// (`isReplay`), not a tool_result carrier, not a subagent frame
    /// (`parent_tool_use_id`), and a uuid this driver never minted. Outside a
    /// live bridge nothing changes. The turn itself opens lazily on the first
    /// response frame (`ensure_turn`), exactly like a queued flush.
    fn on_remote_user_text(&mut self, frame: &Value, step: &mut DriverStep) {
        if !self
            .remote_control
            .as_ref()
            .is_some_and(|rc| rc.state == RemoteControlState::Connected)
        {
            return;
        }
        // Cheap structural gates first: replay echoes, subagent frames, the
        // CLI's own meta/synthetic turns (`isMeta`, compaction summaries),
        // tool_result carriers — then the uuid scan.
        if frame["isReplay"] == json!(true)
            || frame["isMeta"] == json!(true)
            || frame["isCompactSummary"] == json!(true)
            || !frame["parent_tool_use_id"].is_null()
        {
            return;
        }
        let content = &frame["message"]["content"];
        if content
            .as_array()
            .is_some_and(|blocks| blocks.iter().any(|b| b["type"] == "tool_result"))
        {
            return;
        }
        if let Some(uuid) = frame["uuid"].as_str() {
            if self.minted_uuids.iter().any(|u| u == uuid) {
                return;
            }
        }
        // The transcript importer's own "real prompt" filter: rejects command
        // invocations, system markup and the injected `Caveat:` preamble —
        // the CLI-authored user turns that must never wear a phone tag.
        let attachments = content
            .as_array()
            .map(|blocks| blocks.iter().filter(|b| b["type"] == "image").count() as u32)
            .unwrap_or(0);
        let text = match crate::transcript::user_prompt_text(content) {
            Some(t) => t,
            None if attachments > 0 && !content_has_text(content) => String::new(),
            None => return,
        };
        if text.starts_with('[') {
            return; // `[Request interrupted by user]`-style markers
        }
        let (text, _) = cap_output(&text);
        self.flush_prose(step);
        step.events.push(AgentEvent::UserMessage {
            text,
            attachments,
            attachment_paths: Vec::new(),
            id: None,
            queued: false,
            after_turn: false,
            origin: Some("remote".into()),
        });
    }

    fn on_stream_event(&mut self, event: &Value, step: &mut DriverStep) {
        match event["type"].as_str() {
            Some("message_start") => {
                self.current_stream_msg = event["message"]["id"].as_str().map(String::from);
            }
            // An API call's end carries its own output count (thinking
            // included) — the authoritative step of the turn's counter.
            Some("message_delta") => {
                if let Some(n) = event["usage"]["output_tokens"].as_u64().filter(|n| *n > 0) {
                    self.ensure_turn(step);
                    self.turn_output_tokens = self.turn_output_tokens.saturating_add(n);
                    // The call's real count supersedes its thinking estimate;
                    // the next call's blocks estimate from zero.
                    self.thinking_emitted = 0;
                    self.call_thinking_base = 0;
                    self.block_thinking_estimate = 0;
                    self.turn_tokens_emitted = self.turn_output_tokens;
                    step.events.push(AgentEvent::TurnTokens {
                        output: self.turn_output_tokens,
                    });
                }
            }
            Some("content_block_start") => {
                // Blocks never interleave: a block still undecided here lost
                // its signature — it was reasoning as far as anyone can tell.
                self.end_thinking_block(false, step);
                self.released_thought = None;
                // A later text/thinking block in a turn owes the paragraph
                // break its boundary represents. break_paragraph only MARKS —
                // the coalescer materializes the break with the block's first
                // real text, so an empty block, an interrupt, or a turn that
                // opened out-of-band (idle send, queued flush) never yields a
                // stray or wrongly-attributed separator. A thinking block's
                // break is marked when it is released, on the stream its
                // signature picks.
                match event["content_block"]["type"].as_str() {
                    Some("text") => {
                        let turn = self.turn_id();
                        self.coalescer.break_paragraph(&turn, ChunkKind::Message);
                    }
                    Some("thinking") => {
                        self.held_thinking = Some(HeldThinking::default());
                        self.block_hash = Some(std::collections::hash_map::DefaultHasher::new());
                    }
                    _ => {}
                }
            }
            Some("content_block_delta") => {
                self.ensure_turn(step);
                let turn = self.turn_id();
                let delta = &event["delta"];
                let (kind, text) = match delta["type"].as_str() {
                    Some("text_delta") => {
                        self.identify_message(self.current_stream_msg.clone().as_deref(), step);
                        (ChunkKind::Message, delta["text"].as_str())
                    }
                    Some("thinking_delta") => {
                        let Some(text) = delta["thinking"].as_str() else {
                            return;
                        };
                        self.identify_message(self.current_stream_msg.clone().as_deref(), step);
                        if let Some(id) = &self.current_stream_msg {
                            self.streamed.insert(id.clone());
                        }
                        if let Some(hash) = &mut self.block_hash {
                            hash.write(text.as_bytes());
                        }
                        if let Some(held) = &mut self.held_thinking {
                            held.text.push_str(text);
                            if held.text.len() >= THINKING_HOLD_MAX {
                                // Undecided past the cap: a later verdict may
                                // still retract it.
                                self.release_thinking(ChunkKind::Thought, true, step);
                            }
                            return;
                        }
                        if self.thinking_route == Some(ChunkKind::Thought) {
                            if let Some(released) = &mut self.released_thought {
                                released.push(text);
                            }
                        }
                        (
                            self.thinking_route.unwrap_or(ChunkKind::Thought),
                            Some(text),
                        )
                    }
                    // The block's last delta before its stop: the signature
                    // names what the block was.
                    Some("signature_delta") => {
                        let narration = delta["signature"]
                            .as_str()
                            .is_some_and(signature_is_narration);
                        if self.held_thinking.is_some() {
                            let route = if narration {
                                ChunkKind::Message
                            } else {
                                ChunkKind::Thought
                            };
                            self.release_thinking(route, false, step);
                        } else if narration {
                            // A long or slow narration block outlasted the
                            // hold and streamed as thought: it is prose.
                            self.reroute_released_thought(None, step);
                        }
                        return;
                    }
                    _ => return,
                };
                let Some(text) = text else { return };
                if let Some(id) = &self.current_stream_msg {
                    self.streamed.insert(id.clone());
                }
                if let Some(flushed) = self.coalescer.push(&turn, kind, text) {
                    step.events.push(flushed);
                }
            }
            // A block still undecided at its stop goes out as thought, but
            // keeps its copy: a per-block frame after the stop may still name
            // it narration.
            Some("content_block_stop") => {
                self.end_thinking_block(true, step);
            }
            _ => {}
        }
    }

    /// Close the open thinking block: an undecided one was reasoning as far
    /// as anyone can tell, and the next block starts unrouted. `retain`
    /// keeps an undecided block's copy for a late verdict (see
    /// [`Self::release_thinking`]). A block whose text went out as prose is
    /// remembered for the turn (`prose_blocks`).
    fn end_thinking_block(&mut self, retain: bool, step: &mut DriverStep) {
        self.release_thinking(ChunkKind::Thought, retain, step);
        if let Some(hash) = self.block_hash.take() {
            if self.thinking_route == Some(ChunkKind::Message) {
                self.note_prose_block(hash.finish());
            }
        }
        self.thinking_route = None;
    }

    fn note_prose_block(&mut self, hash: u64) {
        if self.prose_blocks.len() < PROSE_BLOCKS_MAX {
            self.prose_blocks.insert(hash);
        }
    }

    /// Release the undecided thinking block's held text down `route`, which
    /// its later deltas then follow too. The block's paragraph break is owed
    /// by whichever stream it joins — narration continues the prose. `retain`
    /// keeps a copy of thought-routed text for a later narration verdict:
    /// only when the route was NOT decided (the hold timeout, the hold cap, a
    /// stop with no signature) — a signature- or frame-decided thought is
    /// final, and a turn's end leaves nothing to correct.
    fn release_thinking(&mut self, route: ChunkKind, retain: bool, step: &mut DriverStep) {
        let Some(held) = self.held_thinking.take() else {
            return;
        };
        self.thinking_route = Some(route);
        if route == ChunkKind::Thought && retain {
            let mut released = ReleasedThought::default();
            released.push(&held.text);
            self.released_thought = Some(released);
        }
        let turn = self.turn_id();
        self.coalescer.break_paragraph(&turn, route);
        if !held.text.is_empty() {
            if let Some(flushed) = self.coalescer.push(&turn, route, &held.text) {
                step.events.push(flushed);
            }
        }
    }

    /// The thinking block that already streamed as thought turned out to be
    /// narration: retract that thought (the client trims exactly its text off
    /// the turn's trailing thought row) and emit the text as prose instead —
    /// one replayable correction, so a reconnect renders the same transcript.
    /// `frame_text` is the block's whole text from the assistant frame, the
    /// fallback when the kept copy overflowed (then the thought copy stays).
    fn reroute_released_thought(&mut self, frame_text: Option<&str>, step: &mut DriverStep) {
        let Some(released) = self.released_thought.take() else {
            return;
        };
        let (text, retract) = if released.overflow {
            let Some(text) = frame_text else {
                // Only the frame can still supply the whole text.
                self.released_thought = Some(released);
                return;
            };
            (text.to_string(), false)
        } else {
            (released.text, true)
        };
        let turn = self.turn_id();
        if let Some(flushed) = self.coalescer.flush() {
            step.events.push(flushed);
        }
        if retract && !text.is_empty() {
            step.events.push(AgentEvent::ThoughtRetracted {
                turn_id: turn.clone(),
                utf16_len: text.encode_utf16().count(),
            });
        }
        self.emit_narration(&text, step);
    }

    /// Emit a narration block's text as prose (its own paragraph); later
    /// deltas of a still-open block follow it. A closed block is remembered
    /// as having reached the prose stream.
    fn emit_narration(&mut self, text: &str, step: &mut DriverStep) {
        let turn = self.turn_id();
        if self.thinking_route.is_some() {
            self.thinking_route = Some(ChunkKind::Message);
        } else {
            self.note_prose_block(thinking_text_hash(text));
        }
        self.coalescer.break_paragraph(&turn, ChunkKind::Message);
        if !text.is_empty() {
            if let Some(flushed) = self.coalescer.push(&turn, ChunkKind::Message, text) {
                step.events.push(flushed);
            }
        }
    }

    fn on_assistant(&mut self, frame: &Value, step: &mut DriverStep) {
        self.ensure_turn(step);
        if let Some(uuid) = frame["uuid"].as_str() {
            self.last_msg_uuid = Some(uuid.to_string());
        }
        // `supersedes` uuids: this message REPLACES earlier output (refusal
        // retries resend on the fallback model) — the client drops the
        // turn's trailing prose before this content lands.
        if frame["supersedes"]
            .as_array()
            .is_some_and(|a| !a.is_empty())
        {
            if let Some(flushed) = self.coalescer.flush() {
                step.events.push(flushed);
            }
            step.events.push(AgentEvent::MessagesSuperseded);
            // The replacement content starts a fresh transcript block — it
            // owes no boundary break to prose the client just dropped.
            self.coalescer.reset_scope();
        }
        let message = &frame["message"];
        // Real assistant messages name the model that served them; local
        // errors use <synthetic>. Observations are not user preferences.
        // The model chip follows any auto-switch (safety reroute, capacity
        // fallback) the moment it happens, not at the next turn's init.
        if let Some(served) = message["model"].as_str() {
            if crate::model::is_real_model(served) && self.model.as_deref() != Some(served) {
                let from = self.model.replace(served.to_string());
                step.events.push(AgentEvent::ModelSwitched {
                    from,
                    to: served.to_string(),
                    reason: Some("reported".into()),
                    retract_current_turn: false,
                });
            }
        }
        // `/goal`'s reply: a synthetic frame naming the local command it
        // answers (live 2.1.300). Set and cleared become the goal's own
        // transcript lines, so their prose is not repeated.
        if frame["local_command_run"]["command"] == "goal" {
            let args = frame["local_command_run"]["args"]
                .as_str()
                .unwrap_or_default();
            let text: String = message["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|b| b["text"].as_str())
                .collect();
            let (event, said) = self.goal.on_command_reply(args, &text, crate::now_ms());
            if let Some(event) = event {
                self.flush_prose(step);
                step.events.push(event);
            }
            if said {
                return;
            }
        }
        let msg_id = message["id"].as_str().unwrap_or_default();
        let streamed = self.streamed.contains(msg_id);
        let Some(blocks) = message["content"].as_array() else {
            return;
        };
        // 2.1.280+ names the narration blocks on the wrapper so hosts need
        // not decode signatures; older CLIs only have the signature.
        let narration_at: Vec<usize> = frame["narration_block_indexes"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|i| i.as_u64().and_then(|i| usize::try_from(i).ok()))
                    .collect()
            })
            .unwrap_or_default();
        let is_narration = |i: usize, block: &Value| {
            let text = block["thinking"].as_str().unwrap_or_default();
            !text.trim().is_empty() && (narration_at.contains(&i) || block_is_narration(block))
        };
        if streamed {
            // The complete frame (it usually precedes content_block_stop, but
            // may follow it) decides a block the stream left undecided — and
            // turns narration that a hold timeout already let out as thought
            // into prose (the thought is retracted, the text re-emitted).
            if let Some((i, block)) = blocks
                .iter()
                .enumerate()
                .rev()
                .find(|(_, b)| b["type"] == "thinking")
            {
                let narration = is_narration(i, block);
                if self.held_thinking.is_some() {
                    let route = if narration {
                        ChunkKind::Message
                    } else {
                        ChunkKind::Thought
                    };
                    self.release_thinking(route, false, step);
                } else if narration {
                    let text = block["thinking"].as_str().unwrap_or_default();
                    // The kept copy is this frame's block only if the texts
                    // agree (an overflowed copy only while its block is open):
                    // a frame that lands after the next thinking block started
                    // must not retract that block.
                    let own = self.released_thought.as_ref().is_some_and(|r| {
                        if r.overflow {
                            self.thinking_route.is_some()
                        } else {
                            r.text == text
                        }
                    });
                    if own {
                        self.reroute_released_thought(Some(text), step);
                    } else if self.thinking_route != Some(ChunkKind::Message)
                        && !self.prose_blocks.contains(&thinking_text_hash(text))
                    {
                        // Nothing left to retract, and its text never reached
                        // the prose stream: it still must, so a late frame
                        // never loses narration (any thought copy stays).
                        if let Some(flushed) = self.coalescer.flush() {
                            step.events.push(flushed);
                        }
                        self.emit_narration(text, step);
                    }
                }
            }
        }
        for (i, block) in blocks.iter().enumerate() {
            match block["type"].as_str() {
                Some("text") if !streamed => {
                    if let Some(text) = block["text"].as_str().filter(|t| !t.is_empty()) {
                        self.identify_message(Some(msg_id), step);
                        // Same boundary rule as the streamed path; the
                        // coalescer no-ops the break before the first block.
                        let turn = self.turn_id();
                        self.coalescer.break_paragraph(&turn, ChunkKind::Message);
                        if let Some(flushed) = self.coalescer.push(&turn, ChunkKind::Message, text)
                        {
                            step.events.push(flushed);
                        }
                    }
                }
                Some("thinking") if !streamed => {
                    if let Some(text) = block["thinking"].as_str().filter(|t| !t.is_empty()) {
                        self.identify_message(Some(msg_id), step);
                        let kind = if is_narration(i, block) {
                            ChunkKind::Message
                        } else {
                            ChunkKind::Thought
                        };
                        let turn = self.turn_id();
                        self.coalescer.break_paragraph(&turn, kind);
                        if let Some(flushed) = self.coalescer.push(&turn, kind, text) {
                            step.events.push(flushed);
                        }
                    }
                }
                Some("tool_use") => {
                    // Order matters in the transcript: prose before the tool.
                    if let Some(flushed) = self.coalescer.flush() {
                        step.events.push(flushed);
                    }
                    self.on_tool_use(block, step);
                }
                _ => {}
            }
        }
    }

    fn on_tool_use(&mut self, block: &Value, step: &mut DriverStep) {
        let id = block["id"].as_str().unwrap_or_default().to_string();
        let name = block["name"].as_str().unwrap_or_default();
        let input = &block["input"];

        // The todo list is a first-class plan panel, not a tool card. Two
        // spellings reach us: `TodoWrite` on older CLIs (a level-set — the
        // whole list every call, so it translates in place), and the `Task*`
        // family from 2.1.207 on (incremental, so `TaskTracker` holds the
        // list and its snapshot lands once the call's RESULT confirms it).
        if name == "TodoWrite" {
            if let Some(todos) = input["todos"].as_array() {
                let entries = todos
                    .iter()
                    .filter_map(|t| {
                        Some(PlanEntry {
                            content: truncate_label(t["content"].as_str()?, PLAN_LABEL_MAX),
                            status: plan_status(t["status"].as_str().unwrap_or_default()),
                            active_form: opt_label(&t["activeForm"], PLAN_LABEL_MAX),
                            ..Default::default()
                        })
                    })
                    .take(PLAN_TASKS_CAP)
                    .collect();
                step.events.push(AgentEvent::Plan { entries });
            }
            self.tool_kinds.insert(id, ToolKind::Think);
            return;
        }
        if TaskTracker::is_task_tool(name) {
            self.task_list.on_tool_use(&id, name, input);
            self.tool_kinds.insert(id, ToolKind::Think);
            return;
        }
        // Chimaera's own plan tool (the MCP server's `update_plan`, what a
        // headless claude has instead of TaskCreate): the daemon journals the
        // plan level-set itself, and the card is the whole surface — a
        // "mcp__chimaera__update_plan" row under it would say nothing. The
        // same for its `open_items` (the Open card).
        if name == CHIMAERA_PLAN_TOOL || name == CHIMAERA_OPEN_ITEMS_TOOL {
            self.tool_kinds.insert(id, ToolKind::Think);
            return;
        }

        // Questions are a first-class card (QuestionRequest via the
        // can_use_tool path), not a tool row: a bare "AskUserQuestion" card
        // with a stuck spinner next to the real question card is noise. Its
        // tool_result still resolves via tool_kinds like TodoWrite's does
        // (the client ignores updates for rows it never rendered).
        if name == "AskUserQuestion" {
            self.tool_kinds.insert(id, ToolKind::Other);
            return;
        }

        if crate::autonomy::ScheduleTracker::is_schedule_tool(name) {
            self.schedule.on_tool_use(&id, name, input);
        }
        let kind = tool_kind(name);
        self.tool_kinds.insert(id.clone(), kind);
        if name == "Monitor" && self.monitor_tools.len() < TASK_LABELS_CAP {
            self.monitor_tools.insert(id.clone());
        }
        // Subagent spawns (Task/Agent) register for task_started correlation.
        if kind == ToolKind::Agent {
            if let Some(desc) = input["description"].as_str() {
                self.agent_tools.insert(id.clone(), desc.to_string());
            }
        }
        step.events.push(AgentEvent::ToolCall {
            id: id.clone(),
            kind,
            title: tool_title(name, input),
            locations: tool_locations(input),
            status: ToolStatus::InProgress,
            cross_turn: false,
            command: execute_command(name, input),
        });
        if let Some(diff) = edit_diff_content(name, input) {
            step.events.push(AgentEvent::ToolCallUpdate {
                id: id.clone(),
                status: ToolStatus::InProgress,
                content: Some(diff),
            });
        }
        if input.is_object() && serde_json::to_vec(input).is_ok_and(|v| v.len() <= 32 * 1024) {
            step.events.push(AgentEvent::ToolRenderData {
                id,
                name: Some(truncate_label(name, 256)),
                input: Some(input.clone()),
                output: None,
            });
        }
    }

    fn on_tool_results(
        &mut self,
        message: &Value,
        native_output: Option<&Value>,
        step: &mut DriverStep,
    ) {
        let Some(blocks) = message["content"].as_array() else {
            return;
        };
        for block in blocks {
            if block["type"] != "tool_result" {
                continue;
            }
            let id = block["tool_use_id"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let failed = block["is_error"] == json!(true);
            let kind = self.tool_kinds.get(&id).copied();
            // A task-list call's id/state only exists in its RESULT text, so
            // the plan snapshot lands here rather than at the tool_use. The
            // ToolCallUpdate below still fires and is harmless — the client
            // ignores updates for a row it never rendered (as for TodoWrite).
            // Gated on `tracks` so this doesn't build the result text for
            // every OTHER tool — notably the edit family, which deliberately
            // skips that work below.
            if self.task_list.tracks(&id) {
                if let Some(entries) =
                    self.task_list
                        .on_tool_result(&id, failed, &tool_result_text(block))
                {
                    step.events.push(AgentEvent::Plan { entries });
                }
            }
            if self.schedule.tracks(&id) {
                // The structured result rides the frame only when it carried
                // this one result.
                let single = blocks.iter().filter(|v| v["type"] == "tool_result").count() == 1;
                let result = native_output.filter(|_| single);
                if let Some(schedule) =
                    self.schedule
                        .on_tool_result(&id, failed, result, crate::now_ms())
                {
                    step.events.push(schedule);
                }
            }
            // Edit-family cards already carry their diff; the "File updated"
            // acknowledgement adds nothing.
            let content = if matches!(kind, Some(ToolKind::Edit)) && !failed {
                None
            } else {
                let mut text = tool_result_text(block);
                if matches!(kind, Some(ToolKind::Agent)) {
                    text = agent_report_text(&text);
                }
                let (text, truncated) = cap_output(&text);
                Some(ToolContent::Output { text, truncated })
            };
            step.events.push(AgentEvent::ToolCallUpdate {
                id: id.clone(),
                status: if failed {
                    ToolStatus::Failed
                } else {
                    ToolStatus::Completed
                },
                content,
            });
            let native = if failed {
                Some(json!(cap_output(&tool_result_text(block)).0))
            } else if blocks.iter().filter(|v| v["type"] == "tool_result").count() == 1 {
                native_output
                    .filter(|value| serde_json::to_vec(value).is_ok_and(|v| v.len() <= 64 * 1024))
                    .cloned()
            } else {
                None
            };
            if let Some(output) = native {
                step.events.push(AgentEvent::ToolRenderData {
                    id,
                    name: None,
                    input: None,
                    output: Some(output),
                });
            }
        }
    }

    fn on_control_request(&mut self, frame: &Value, step: &mut DriverStep) {
        if self.native_ui.host_request(frame, step) {
            return;
        }
        let request = &frame["request"];
        let request_id = frame["request_id"].as_str().unwrap_or_default().to_string();
        if request["subtype"] == "elicitation" {
            if request_id.len() > COMMAND_ID_MAX
                || self.pending_elicitations.len() >= ELICITATION_PENDING
            {
                step.outbound.push(json!({"type":"control_response","response":{"subtype":"success","request_id":request_id,"response":{"action":"cancel"}}}));
                step.events.push(AgentEvent::Notice {
                    text: "MCP input request cancelled: too many unanswered requests.".into(),
                });
                return;
            }
            let elicitation = Elicitation::parse(
                request["mode"].as_str().unwrap_or("form"),
                &request["requested_schema"],
                request["url"].as_str(),
            );
            self.pending_elicitations
                .insert(request_id.clone(), elicitation.clone());
            step.events.push(AgentEvent::ElicitationRequest {
                request_id,
                server: truncate_label(request["mcp_server_name"].as_str().unwrap_or("mcp"), 256),
                message: truncate_label(request["message"].as_str().unwrap_or_default(), 8192),
                elicitation,
            });
            return;
        }
        if request["subtype"] == "request_user_dialog" {
            self.on_user_dialog(&request_id, request, step);
            return;
        }
        if request["subtype"] != "can_use_tool" {
            // Deliberately NOT answered: the CLI parks an unanswered control
            // request until its own deadline (or another attached client)
            // settles it, and an error reply here could break flows that work
            // via that fallback (mined subtypes: hook_callback, mcp_message,
            // oauth refreshes). But never park SILENTLY — the
            // agent's later "I was blocked" prose must not be the only trace
            // the ask existed. One notice per subtype, not per frame.
            // `subtype` is agent-influenced; bound the once-per-subtype dedupe
            // set (real streams carry a handful of distinct control subtypes)
            // and the name itself so a buggy/hostile stream can't grow either
            // without end. The codex driver shares both caps, but answers its
            // unhandled server requests with an error: a JSON-RPC request has
            // no other settler, so an unanswered one stalls the agent until
            // the app-server's own timeout, where it has one.
            let subtype = truncate_label(
                request["subtype"].as_str().unwrap_or("unknown"),
                UNHANDLED_REQUEST_NAME_MAX,
            );
            let fresh = self.noticed_controls.len() < UNHANDLED_REQUESTS_CAP
                && self.noticed_controls.insert(subtype.clone());
            if fresh {
                tracing::warn!(subtype = ?subtype, "claude sent a control request chimaera does not handle");
                step.events.push(AgentEvent::Notice {
                    text: format!(
                        "claude sent a request chimaera doesn't handle yet ({subtype}) — \
                         the agent may wait on it until it times out"
                    ),
                });
            }
            return;
        }
        // AskUserQuestion rides the permission path but is a QUESTION, not a
        // permission: option buttons, answered via updatedInput.answers
        // keyed by the question TEXT with ", "-joined labels (mined).
        if request["tool_name"] == "AskUserQuestion" {
            let input = request["input"].clone();
            let questions = input["questions"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|q| {
                            Some(crate::model::Question {
                                id: q["question"].as_str()?.to_string(),
                                header: q["header"].as_str().unwrap_or_default().to_string(),
                                question: q["question"].as_str()?.to_string(),
                                options: crate::model::question_options(q),
                                multi_select: q["multiSelect"] == json!(true),
                            })
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            if !questions.is_empty() {
                self.pending_questions.insert(request_id.clone(), input);
                step.events.push(AgentEvent::QuestionRequest {
                    request_id,
                    questions,
                    expires_at_ms: None,
                });
                return;
            }
        }
        let tool_use_id = request["tool_use_id"].as_str().map(String::from);
        let tool = request["tool_name"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let input = request["input"].clone();
        // All suggestion types ride "always allow": addRules,
        // addDirectories, setMode (the extension sends the full set back).
        let suggestions = request["permission_suggestions"]
            .as_array()
            .cloned()
            .unwrap_or_default();

        // ExitPlanMode is a plan approval, not a tool permission: the card
        // shows the plan itself with the official extension's three answers.
        // "auto-accept edits" resolves as allow + a set_permission_mode
        // follow-up; "keep planning" is the deny path (comments ride the
        // feedback-denial message).
        let (options, plan) = if tool == "ExitPlanMode" {
            let plan = input["plan"].as_str().map(|p| cap_output(p).0);
            let options = vec![
                PermissionOption {
                    id: "allow_accept_edits".into(),
                    label: "Yes, and auto-accept edits".into(),
                    kind: PermissionOptionKind::AllowAlways,
                },
                PermissionOption {
                    id: "allow_once".into(),
                    label: "Yes, manually approve".into(),
                    kind: PermissionOptionKind::AllowOnce,
                },
                PermissionOption {
                    id: "reject_once".into(),
                    label: "No, keep planning".into(),
                    kind: PermissionOptionKind::RejectOnce,
                },
            ];
            (options, plan)
        } else {
            let mut options = vec![PermissionOption {
                id: "allow_once".into(),
                label: "Allow".into(),
                kind: PermissionOptionKind::AllowOnce,
            }];
            if !suggestions.is_empty() {
                options.push(PermissionOption {
                    id: "allow_always".into(),
                    label: "Always allow".into(),
                    kind: PermissionOptionKind::AllowAlways,
                });
            }
            options.push(PermissionOption {
                id: "reject_once".into(),
                label: "Deny".into(),
                kind: PermissionOptionKind::RejectOnce,
            });
            (options, None)
        };

        let title = request["display_name"]
            .as_str()
            .or(request["tool_name"].as_str())
            .unwrap_or("tool")
            .to_string();
        // The verbatim input stays in pending_permissions (the allow response
        // must echo updatedInput exactly); the PREVIEW is capped so a
        // multi-megabyte Write `content` can't bloat the journaled/replayed
        // event (caps-at-event-construction).
        let mut input_preview = cap_preview(&input);
        if plan.is_some() {
            // The plan already rides its own (capped) field — carrying it in
            // the preview too would double-store it in the journal.
            if let Some(obj) = input_preview.as_object_mut() {
                obj.remove("plan");
            }
        }
        self.pending_permissions.insert(
            request_id.clone(),
            PendingPermission {
                tool,
                input,
                suggestions,
            },
        );
        step.events.push(AgentEvent::PermissionRequest {
            request_id,
            tool_call_id: tool_use_id,
            title,
            options,
            input_preview,
            plan,
        });
    }

    /// request_user_dialog → a decision card (mined kinds + exact result
    /// strings; anything else answers cancelled so nothing parks).
    fn on_user_dialog(&mut self, request_id: &str, request: &Value, step: &mut DriverStep) {
        let payload = &request["payload"];
        let opt = |id: &str, label: String, kind: PermissionOptionKind| PermissionOption {
            id: id.into(),
            label,
            kind,
        };
        let (title, options) = match request["dialog_kind"].as_str() {
            Some("fable_overage_consent_prompt") => (
                "Fable 5 requires usage credits".to_string(),
                vec![
                    opt(
                        "consent",
                        "Continue on Fable 5 with usage credits".into(),
                        PermissionOptionKind::AllowOnce,
                    ),
                    opt(
                        "switch_default",
                        "Switch to the default model".into(),
                        PermissionOptionKind::AllowAlways,
                    ),
                    opt(
                        "dismiss",
                        "Dismiss".into(),
                        PermissionOptionKind::RejectOnce,
                    ),
                ],
            ),
            Some("refusal_fallback_prompt") => {
                let fallback = payload["fallbackModel"]
                    .as_str()
                    .unwrap_or("a fallback model");
                let original = payload["originalModel"]
                    .as_str()
                    .unwrap_or("the original model");
                (
                    "Safety systems flagged this exchange".to_string(),
                    vec![
                        opt(
                            "retry_fallback",
                            format!("Switch to {fallback}"),
                            PermissionOptionKind::AllowOnce,
                        ),
                        opt(
                            "edit_prompt",
                            format!("Edit prompt and retry with {original}"),
                            PermissionOptionKind::AllowAlways,
                        ),
                        opt(
                            "dismiss",
                            "Dismiss".into(),
                            PermissionOptionKind::RejectOnce,
                        ),
                    ],
                )
            }
            other => {
                // Unknown kind: answer cancelled immediately — declared kinds
                // must never park — but say so visibly. A silent cancel left
                // the agent narrating "I'm blocked" with no trace of WHAT
                // asked (the "harness is blocking" mystery).
                let kind = other.unwrap_or("unknown");
                tracing::debug!(kind, "unsupported user dialog kind cancelled");
                step.outbound.push(permission_response_frame(
                    &json!(request_id),
                    json!({ "behavior": "cancelled" }),
                ));
                step.events.push(AgentEvent::Notice {
                    text: format!(
                        "claude asked something chimaera doesn't support yet ({kind}) — \
                         dismissed automatically"
                    ),
                });
                return;
            }
        };
        self.pending_dialogs.insert(request_id.to_string(), ());
        step.events.push(AgentEvent::PermissionRequest {
            request_id: request_id.to_string(),
            tool_call_id: request["tool_use_id"].as_str().map(String::from),
            title,
            options,
            input_preview: payload.clone(),
            plan: None,
        });
    }

    fn identify_message(&mut self, id: Option<&str>, step: &mut DriverStep) {
        let Some(id) = id.filter(|id| !id.is_empty() && id.len() <= 256) else {
            return;
        };
        if self.render_message_id.as_deref() == Some(id) {
            return;
        }
        self.flush_prose(step);
        self.render_message_id = Some(id.into());
        step.events.push(AgentEvent::MessageIdentity {
            turn_id: self.turn_id(),
            message_id: id.into(),
        });
    }

    fn on_control_response(&mut self, frame: &Value, step: &mut DriverStep) {
        if self.native_ui.response(frame, step) {
            return;
        }
        let id = frame["response"]["request_id"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let Some(pending) = self.pending_controls.remove(&id) else {
            return;
        };
        if frame["response"]["subtype"] != "success" {
            // The auto-compact check is the driver's own question: a refusal
            // leaves the setting in charge, silently.
            if let PendingControl::ContextUsage {
                meter: false,
                setting,
                applies,
                picked,
            } = pending
            {
                self.auto_compact_env.get_or_insert(None);
                if applies == self.auto_compact_applies && setting == self.auto_compact_setting {
                    self.emit_auto_compact(picked, step);
                }
                return;
            }
            // A failed rewind must resolve the client's confirm flow, not
            // just leave an error notice.
            if let PendingControl::Rewind {
                user_message_id, ..
            } = pending
            {
                step.events.push(AgentEvent::RewindResult {
                    user_message_id,
                    can_rewind: false,
                    files_changed: Vec::new(),
                    applied: false,
                    error: Some(format!("{}", frame["response"]["error"])),
                });
                return;
            }
            // A refused enable is a state, not a stack trace: the CLI's own
            // sentence ("Remote Control is only available with claude.ai
            // subscriptions…", org policy, nested remote session) is the
            // detail the chip shows. A refused disable is just a notice.
            if let PendingControl::RemoteControl { enabled, .. } = pending {
                let detail = frame["response"]["error"]
                    .as_str()
                    .map(|e| truncate_label(e, 300))
                    .unwrap_or_else(|| "Remote Control request failed".to_string());
                if enabled {
                    self.remote_control = None;
                    self.flush_prose(step);
                    step.events.push(AgentEvent::Notice {
                        text: format!("Remote Control: {detail}"),
                    });
                    step.events.push(AgentEvent::RemoteControl {
                        state: RemoteControlState::Error,
                        session_url: None,
                        name: None,
                        detail: Some(detail),
                    });
                } else {
                    step.events.push(AgentEvent::Notice {
                        text: format!("could not turn Remote Control off: {detail}"),
                    });
                }
                return;
            }
            // A refused switch applied nothing, and its read-back never comes:
            // re-read, or every later check waits on it as unread.
            if matches!(
                pending,
                PendingControl::ApplyFlags {
                    auto_compact: Some(_),
                    ..
                }
            ) {
                self.request_settings(step);
            }
            // A refused send-now stopped nothing: a later genuine error must
            // not read as the user's stop (unless a Stop is also in flight).
            if matches!(pending, PendingControl::SendNow) && self.interrupt_grace.is_none() {
                self.interrupt_requested = false;
            }
            step.events.push(AgentEvent::Error {
                message: if matches!(pending, PendingControl::SetModel(_)) {
                    let detail = frame["response"]["error"]
                        .as_str()
                        .unwrap_or("The agent rejected this model");
                    format!("model change failed: {}", truncate_label(detail, 300))
                } else {
                    format!("control request failed: {}", frame["response"])
                },
                fatal: false,
                sign_in: false,
            });
            return;
        }
        let payload = &frame["response"]["response"];
        match pending {
            PendingControl::RemoteControl { enabled, name } => {
                if enabled {
                    // The ack registers the session (session_url is its page on
                    // claude.ai/code). A `bridge_state connected` may already
                    // have landed (live: `ready` precedes the ack, `connected`
                    // follows it) — keep a Connected we have, else Connecting.
                    let state = match &self.remote_control {
                        Some(live) if live.state == RemoteControlState::Connected => {
                            RemoteControlState::Connected
                        }
                        _ => RemoteControlState::Connecting,
                    };
                    let session_url = payload["session_url"]
                        .as_str()
                        .filter(|u| u.starts_with("https://"))
                        .map(|u| truncate_label(u, 300));
                    self.remote_control = Some(RemoteControlLive {
                        state,
                        session_url,
                        name,
                    });
                    step.events.push(self.remote_control_event(None));
                } else {
                    self.remote_control = None;
                    step.events.push(self.remote_control_event(None));
                }
            }
            PendingControl::SetMode { mode, chosen } => {
                let entered_bypass = mode == "bypassPermissions"
                    && self.current_mode.as_deref() != Some("bypassPermissions");
                self.current_mode = Some(mode.clone());
                step.events.push(AgentEvent::ModeChanged {
                    mode_id: mode,
                    chosen,
                });
                if entered_bypass && chosen {
                    step.events.push(AgentEvent::Notice {
                        text: "Full access on — Claude Code will run edits, commands and tools without asking for permission."
                            .into(),
                    });
                }
            }
            PendingControl::SetModel(model) => {
                let from = self.model.replace(model.clone());
                step.events.push(AgentEvent::ModelSwitched {
                    from,
                    to: model,
                    reason: None,
                    retract_current_turn: false,
                });
                // Model changes can reset effective effort (e.g. Haiku).
                // Read the native result instead of retaining the old chip.
                self.request_settings(step);
            }
            PendingControl::Interrupt => self.on_stop_receipt(payload, step),
            PendingControl::SetThinking => {}
            // Live 2.1.289: the receipt lands before the stopped turn's
            // result. `stopped` promises that result, so the watchdog covers
            // a CLI that never sends it. `delivering` keeps the turn (what it
            // waited on moved to the background, or the message was already
            // on its way in) and may still end it for the message later —
            // the user's doing either way, so the flag stays. Only
            // `nothing_waiting` did nothing at all.
            PendingControl::SendNow => {
                self.on_stop_receipt(payload, step);
                match payload["send_now"].as_str() {
                    // The flag is consumed at every result: once it is gone
                    // the stopped turn has ended, and the open one is the next.
                    Some("stopped")
                        if self.interrupt_requested && (self.turn_active || self.turn_starting) =>
                    {
                        self.interrupt_grace = Some(INTERRUPT_GRACE_TICKS);
                    }
                    // A Stop pressed while this request was in flight armed
                    // the watchdog and owns the flag: its abort is still the
                    // user's.
                    Some("nothing_waiting") if self.interrupt_grace.is_none() => {
                        self.interrupt_requested = false;
                    }
                    _ => {}
                }
            }
            PendingControl::ContextUsage {
                meter,
                setting,
                applies,
                picked,
            } => {
                let usage = if payload.get("usage").is_some() {
                    &payload["usage"]
                } else {
                    payload
                };
                // A switch sent after the question may already be in the
                // answer, before its read-back moves the cached setting.
                let setting = setting.filter(|_| applies == self.auto_compact_applies);
                let known = self.auto_compact_env;
                self.learn_auto_compact_env(usage["isAutoCompactEnabled"].as_bool(), setting);
                // A check a later switch overtook settles nothing: that
                // switch's own read journals it (and its pick).
                let current = setting == self.auto_compact_setting;
                if (!meter && current) || self.auto_compact_env != known {
                    let picked = if meter || !current { None } else { picked };
                    self.emit_auto_compact(picked, step);
                }
                if !meter {
                    return;
                }
                if let (Some(total), Some(max)) = (
                    usage["totalTokens"].as_u64(),
                    usage["rawMaxTokens"].as_u64(),
                ) {
                    step.events.push(AgentEvent::ContextUsage {
                        total_tokens: total,
                        max_tokens: max,
                        percentage: usage["percentage"]
                            .as_f64()
                            .unwrap_or_else(|| total as f64 / max.max(1) as f64 * 100.0),
                        auto_compact_at: self
                            .auto_compact_pct
                            .and_then(|pct| autocompact_at(usage, pct)),
                    });
                }
            }
            PendingControl::GetUsage => {
                step.events.push(AgentEvent::UsageReport {
                    windows: usage_windows(payload),
                });
            }
            PendingControl::Rewind {
                user_message_id,
                dry_run,
            } => {
                let can_rewind = payload["canRewind"].as_bool().unwrap_or(false);
                let files_changed = payload["filesChanged"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|f| f.as_str().or(f["path"].as_str()).map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                step.events.push(AgentEvent::RewindResult {
                    user_message_id,
                    can_rewind,
                    files_changed,
                    applied: !dry_run && can_rewind,
                    error: None,
                });
            }
            PendingControl::McpStatus => {
                let servers = payload["mcpServers"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|s| {
                                Some(crate::model::McpServerInfo {
                                    name: s["name"].as_str()?.to_string(),
                                    status: s["status"].as_str().unwrap_or("unknown").to_string(),
                                    tools: s["tools"]
                                        .as_array()
                                        .map(|t| t.len() as u32)
                                        .or(s["toolCount"].as_u64().map(|n| n as u32))
                                        .unwrap_or(0),
                                    error: s["error"].as_str().map(String::from),
                                })
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                step.events.push(AgentEvent::McpServers { servers });
            }
            PendingControl::McpMutate => {
                // The panel re-reads after every mutation so the user sees
                // the server's real post-toggle state, not an optimistic one.
                let id = self.ctl_id();
                self.pending_controls
                    .insert(id.clone(), PendingControl::McpStatus);
                step.outbound.push(control_request_frame(
                    &id,
                    json!({ "subtype": "mcp_status" }),
                ));
            }
            PendingControl::Title => {
                if let Some(title) = payload["title"].as_str() {
                    if !title.is_empty() {
                        step.events.push(AgentEvent::SessionTitle {
                            title: title.to_string(),
                        });
                    }
                }
            }
            PendingControl::Settings {
                chosen,
                picked,
                applies,
            } => {
                let applied = &payload["applied"];
                step.events.push(AgentEvent::EffortState {
                    effort: applied["effort"].as_str().map(String::from),
                    ultracode: applied["ultracode"] == json!(true),
                    chosen,
                });
                // The merged settings say whether the CLI compacts on its
                // own (absent = its default, on). A CLI without the merged
                // view reports nothing, so no switch is offered for it.
                if let Some(effective) = payload["effective"].as_object() {
                    self.auto_compact_pct = effective
                        .get("env")
                        .and_then(|env| env.get(AUTOCOMPACT_PCT_VAR))
                        .and_then(autocompact_pct);
                    self.auto_compact_read = self.auto_compact_read.max(applies);
                    self.auto_compact_setting = Some(
                        effective
                            .get("autoCompactEnabled")
                            .and_then(Value::as_bool)
                            .unwrap_or(true),
                    );
                    self.emit_auto_compact(picked, step);
                }
            }
            PendingControl::Background { for_message: true } => {
                // The daemon moved a foreground subagent aside so a message
                // from another agent is read now (PROTOCOL.md Pass 44). The
                // call can finish first; that race needs no notice.
                if payload["backgrounded"] != json!(false) {
                    step.events.push(AgentEvent::Notice {
                        text: "subagent moved to the background to read a message from another \
                               agent; it keeps working"
                            .into(),
                    });
                }
            }
            PendingControl::Background { for_message: false } => {
                // Missing flag ⇒ backgrounded (the extension's read).
                if payload["backgrounded"] == json!(false) {
                    step.events.push(AgentEvent::Notice {
                        text: "the tool could not be moved to the background".into(),
                    });
                } else {
                    step.events.push(AgentEvent::Notice {
                        text: "tool moved to the background".into(),
                    });
                }
            }
            PendingControl::StopTask => {}
            // `{cancelled:true}`: withdrawn from the CLI's queue (its
            // `cancelled` lifecycle frame usually lands first — whichever
            // comes first resolves it). `false`: the agent already took it,
            // and its `started` frame resolves it `sent`.
            PendingControl::CancelQueued(id) => {
                let taken = self.taken.as_ref().is_some_and(|t| t.id == id);
                if payload["cancelled"] == json!(true) {
                    if let Some(pos) = self.awaiting_read.iter().position(|q| *q == id) {
                        self.awaiting_read.remove(pos);
                        self.requeue_armed.remove(&id);
                        step.events.push(AgentEvent::UserMessageUpdate {
                            id,
                            state: UserMessageState::Cancelled,
                        });
                    } else if taken {
                        self.taken = None;
                        step.events.push(AgentEvent::UserMessageUpdate {
                            id,
                            state: UserMessageState::Cancelled,
                        });
                    }
                } else if taken {
                    // The turn has it; the CLI will not put it back now.
                    self.release_taken(step);
                } else if self.awaiting_read.contains(&id) {
                    // Read but not yet queued: the CLI will queue it, and
                    // run it, once what holds it is done. Ask again then.
                    let waiting = &self.awaiting_read;
                    self.held_cancels.retain(|h| waiting.contains(h));
                    self.held_cancels.insert(id);
                }
            }
            PendingControl::ApplyFlags {
                chosen,
                auto_compact,
            } => {
                // The apply is fire-and-ack; the truth comes from re-reading —
                // and that read is the pick (it feeds the prefs) when the
                // apply was.
                self.request_settings_after(chosen, auto_compact, step);
            }
        }
    }

    /// Close every still-open subagent row when its turn dies. A genuine turn
    /// error is a failure; a user interrupt is a neutral completion whose
    /// output says it was stopped. ToolStatus has no `stopped` variant, and
    /// rendering a deliberate Stop as a red "failed" group is the worse lie.
    /// Clears the map it drains.
    fn settle_dangling_tasks(&mut self, interrupted: bool, step: &mut DriverStep) {
        self.task_labels.clear();
        for (task_id, row) in std::mem::take(&mut self.task_rows) {
            // A backgrounded agent the CLI still lists outlives the turn: a
            // send-now abort ends only the turn (a Stop empties the set and
            // closes each agent before its result).
            if self.background_tasks.iter().any(|t| t.id == task_id) {
                continue;
            }
            step.events.push(AgentEvent::ToolCallUpdate {
                id: row,
                status: if interrupted {
                    ToolStatus::Completed
                } else {
                    ToolStatus::Failed
                },
                content: Some(ToolContent::Output {
                    text: if interrupted {
                        "subagent stopped with the turn"
                    } else {
                        "subagent stopped when the turn failed"
                    }
                    .into(),
                    truncated: false,
                }),
            });
        }
    }

    fn on_result(&mut self, frame: &Value, step: &mut DriverStep) {
        self.end_thinking_block(false, step);
        self.released_thought = None;
        self.prose_blocks.clear();
        // The turn is over: a CLI command that never opened one is not the
        // next turn's cause, and a schedule call cut off never answers.
        self.cli_turn = None;
        self.schedule.end_turn();
        if let Some(flushed) = self.coalescer.flush() {
            step.events.push(flushed);
        }
        // Backstop for a `started` frame that never came: the result lists
        // every message the turn consumed (`user_message_uuids`), so one still
        // marked waiting was read after all — inside this turn, so it resolves
        // before the turn's end event.
        if let Some(consumed) = frame["user_message_uuids"].as_array() {
            for id in consumed.iter().filter_map(Value::as_str) {
                if let Some(pos) = self.awaiting_read.iter().position(|q| q == id) {
                    let id = self.awaiting_read.remove(pos).expect("position exists");
                    self.requeue_armed.remove(&id);
                    self.held_cancels.remove(&id);
                    step.events.push(AgentEvent::UserMessageUpdate {
                        id,
                        state: UserMessageState::Sent,
                    });
                }
            }
        }
        let turn_id = self.turn_id();
        // Capture BEFORE clearing. A result can arrive with NO turn open: the
        // real CLI coalesces rapid queued sends (live-verified: 3 sends → 2
        // results), so a queued message can resolve `sent` off a turn whose
        // content never streamed — a bare result. `was_active` gates the
        // turn-END events so that bare result never emits a phantom
        // TurnCompleted/TurnAborted. A genuine turn always streamed content,
        // so `ensure_turn` fired and this is true — the normal case is
        // unchanged.
        // A result that lands while the message this turn was opened for
        // still waits in the CLI's queue ends a turn the CLI ran ahead of
        // it. The open turn goes on to that message's answer: no turn end,
        // and no context refresh for a turn that is still running.
        let ahead_of_opener = self.result_is_ahead_of_opener(frame);
        let was_active = self.turn_active && !ahead_of_opener;
        self.turn_active = ahead_of_opener;
        // Consume before settling tools: it decides whether their terminal
        // presentation is a neutral user stop or a genuine failure.
        // Consumed at EVERY result so a late interrupt can never relabel the
        // next turn's error.
        let interrupted = std::mem::take(&mut self.interrupt_requested);
        self.settle_compaction_at_turn_end(step);
        self.tool_kinds.clear();
        self.streamed.clear();
        // Task maps live per turn (the extension wipes its map on result) —
        // but an errored turn first closes its still-open subagent rows. User
        // stops settle neutrally; genuine errors fail, so neither relies on
        // the client's generic turn-end reconciliation.
        if frame["is_error"] == json!(true) && was_active {
            self.settle_dangling_tasks(interrupted, step);
        } else {
            self.task_rows.clear();
            self.task_labels.clear();
        }
        self.agent_tools.clear();
        self.monitor_tools.clear();
        self.thinking_emitted = 0;
        self.turn_output_tokens = 0;
        self.call_thinking_base = 0;
        self.block_thinking_estimate = 0;
        self.turn_tokens_emitted = 0;
        self.activity_line = None;
        // A real result is the turn end — disarm the interrupt watchdog (the
        // interrupt's own is_error result lands here too, so a genuine turn is
        // never double-aborted by the watchdog).
        self.interrupt_grace = None;

        if frame["is_error"] == json!(true) {
            // Only an OPEN turn can be aborted — a bare is_error result with
            // no turn open must not synthesize a phantom abort (nor a context
            // refresh for a turn that never ran here).
            if was_active {
                step.events.push(AgentEvent::TurnAborted {
                    turn_id,
                    reason: frame["result"]
                        .as_str()
                        .unwrap_or(if interrupted {
                            "interrupted"
                        } else {
                            "turn failed"
                        })
                        .to_string(),
                    interrupted,
                });
                // A full context with auto-compact off ends the turn before
                // any request ("Prompt is too long", live 2.1.302). Say how
                // to go on, as the TUI's "Context limit reached" line does.
                if frame["terminal_reason"] == "blocking_limit" {
                    step.events.push(AgentEvent::Notice {
                        text: "context limit reached · /compact to continue".into(),
                    });
                }
                self.refresh_context_usage(step);
            }
        } else if was_active {
            // Only an OPEN turn completes — see `was_active`.
            let usage = &frame["usage"];
            step.events.push(AgentEvent::TurnCompleted {
                turn_id,
                usage: Usage {
                    cost_usd: frame["total_cost_usd"].as_f64(),
                    input_tokens: usage["input_tokens"].as_u64().unwrap_or(0)
                        + usage["cache_read_input_tokens"].as_u64().unwrap_or(0)
                        + usage["cache_creation_input_tokens"].as_u64().unwrap_or(0),
                    output_tokens: usage["output_tokens"].as_u64().unwrap_or(0),
                    total_tokens: 0,
                    duration_ms: frame["duration_ms"].as_u64().unwrap_or(0),
                    context_window: None,
                },
            });
            self.refresh_context_usage(step);
        }
        self.turn_starting = false;
        // The running turn has ended — however it ended — so NOW flush
        // everything held behind it (the fallback path; see `queued_sends`).
        // Messages already in the CLI's own queue need nothing here: the CLI
        // runs them itself and their lifecycle frames resolve them.
        self.flush_held_at_turn_end(step);
    }

    /// Whether this `result` ends a turn the CLI ran before reading the
    /// message the open turn was sent for. Live 2.1.337 (Pass 71): a resumed
    /// process that finds a background shell with no record of its end
    /// closes it at startup and writes a `result` for that, with no API call
    /// and `origin: {kind: "task-notification"}`. A message sent before that
    /// result is read after it. A result names every message its turn
    /// consumed (`user_message_uuids`), so one that names the message is its
    /// own turn even if `started` never came. One that does not is the
    /// CLI's own when it says so (`origin`), or when the CLI has said the
    /// message still waits (`queued` without `started`). Anything else ends
    /// the open turn, as before.
    fn result_is_ahead_of_opener(&mut self, frame: &Value) -> bool {
        let Some(opener) = self.unread_opener.as_mut() else {
            return false;
        };
        let id = Some(opener.id.as_str());
        let named = frame["user_message_uuid"].as_str() == id
            || frame["user_message_uuids"]
                .as_array()
                .is_some_and(|read| read.iter().any(|u| u.as_str() == id));
        let own = frame["origin"]["kind"] == "task-notification";
        let waits = self.native_queue == Some(true) && opener.queued;
        if self.turn_active && !named && (own || waits) {
            opener.result_set_aside = true;
            return true;
        }
        self.unread_opener = None;
        false
    }

    /// The lifecycle of the message an idle send opened the running turn
    /// with: `queued` says it waits in the CLI's queue, `started` that the
    /// CLI read it (the next result is its own). A message the CLI drops
    /// instead never gets a result; if one was set aside for it, the turn
    /// ends here.
    fn note_opener_lifecycle(&mut self, id: &str, state: Option<&str>, step: &mut DriverStep) {
        let Some(opener) = self.unread_opener.as_mut().filter(|o| o.id == id) else {
            return;
        };
        match state {
            Some("queued") => opener.queued = true,
            Some("started") => self.unread_opener = None,
            Some(ended @ ("completed" | "cancelled" | "discarded" | "refused")) => {
                let stranded = opener.result_set_aside && self.turn_active;
                self.unread_opener = None;
                if stranded {
                    self.on_result(
                        &json!({ "type": "result", "is_error": ended != "completed",
                            "result": "the message was dropped before the agent read it" }),
                        step,
                    );
                }
            }
            _ => {}
        }
    }

    /// The fallback's turn-end flush. A stop/failure ends only the CURRENT
    /// turn (maintainer decision 2026-07-11): the held messages were never
    /// part of it (never written), so they still deliver, in full, right after
    /// the abort — Stop is not "discard my queue" (the ✕ on each bubble is).
    /// Each held message is written to the CLI here (the first moment it is
    /// idle for them) and resolves `sent` in the same step, as the next
    /// turn's opener — so it also becomes a rewind boundary here, anchored
    /// after the finished turn. Marking `sent` is tied to OUR write, not to
    /// counting the CLI's results (it may merge the batch into one turn). The
    /// response turn's boundary still opens LAZILY — a synthetic TurnStarted
    /// here (with no matching result if the CLI merges the flushed batch) was
    /// the old "stuck running" bug; `ensure_turn` fires instead when the first
    /// real response frame streams. The `sent` events land after this turn's
    /// end event, so each bubble enters the transcript AFTER the finished
    /// turn, never spliced into its output.
    fn flush_held_at_turn_end(&mut self, step: &mut DriverStep) {
        if !self.queued_sends.is_empty() {
            self.turn_starting = true;
        }
        for (id, content, _after_turn) in std::mem::take(&mut self.queued_sends) {
            step.outbound.push(user_message_frame(&id, content));
            // Stage for the teardown drop-guard until the write is confirmed
            // shipped (cleared on the next frame). If `deliver`'s write fails,
            // the `sent` event below never leaves and `drain_pending` drops it.
            self.flushing.push(id.clone());
            let preceding = self.last_msg_uuid.replace(id.clone());
            step.events.push(AgentEvent::Checkpoint {
                user_message_id: id.clone(),
                preceding_uuid: preceding,
            });
            step.events.push(AgentEvent::UserMessageUpdate {
                id,
                state: UserMessageState::Sent,
            });
        }
    }

    /// Hand every held message to a CLI that keeps its own queue: written
    /// with its priority, it now waits in `awaiting_read` like any mid-turn
    /// send and resolves on its lifecycle frames.
    fn hand_held_to_cli(&mut self, step: &mut DriverStep) {
        for (id, content, after_turn) in std::mem::take(&mut self.queued_sends) {
            let priority = if after_turn { "later" } else { "next" };
            step.outbound.push(queued_message_frame(
                &id,
                content,
                priority,
                self.requeue_capable,
            ));
            if self.requeue_capable {
                self.requeue_armed.insert(id.clone());
            }
            self.awaiting_read.push_back(id);
        }
    }

    /// What a self-opened turn's `started` frame says fired it. Live 2.1.310:
    /// `loop_wakeup` + `scheduled_for` (= the ScheduleWakeup result's
    /// `scheduledFor`) for a wakeup, `schedule_wakeup` for a CronCreate job.
    fn fire_source(&self, frame: &Value) -> crate::autonomy::FireSource {
        use crate::autonomy::FireSource;
        if !self.wakeup_source_capable {
            return FireSource::Unsaid;
        }
        match frame["wakeup_source"].as_str() {
            Some("loop_wakeup") => FireSource::Wakeup {
                scheduled_for: crate::autonomy::as_ms(&frame["scheduled_for"]),
            },
            Some("schedule_wakeup") => FireSource::Job,
            // A word this build does not know is still a scheduler fire of
            // some kind: guess, as for an older CLI.
            Some(_) => FireSource::Unsaid,
            None => FireSource::NotScheduled,
        }
    }

    /// `command_lifecycle`: the fate of a message in the CLI's own queue
    /// (live 2.1.283). `started` is the moment the agent reads it — folded
    /// into the running turn right after a tool round, or opening the next
    /// turn (several waiting messages start together, as one turn). Frames
    /// for messages that never waited here (fresh sends, the CLI's own
    /// commands) are ignored, as is a `cancelled` after `started`: that
    /// message was read before its turn was cut. A message written with
    /// `requeue_if_interrupted_within_ms` is held as [`Taken`] at `started`
    /// until a Stop can no longer put it back (2.1.310). A `cancelled` frame
    /// that says the CLI is idle then settles a turn still open here
    /// ([`Self::settle_idle_cancel`]).
    fn on_command_lifecycle(&mut self, frame: &Value, step: &mut DriverStep) {
        self.track_command_lifecycle(frame, step);
        if frame["state"] == "cancelled" && frame["idle"] == json!(true) {
            self.settle_idle_cancel(frame, step);
        }
    }

    /// The backstop `lifecycle_idle_v1` allows (2.1.341, Pass 85): a
    /// `cancelled` frame with `idle: true` is written when no turn is under
    /// way and no result is owed, so a turn still open here would wait for a
    /// result that never comes. It ends now, as the interrupt watchdog ends
    /// one. Every result is written before the frame, so a turn its result
    /// already ended is closed and nothing happens twice. A message of ours
    /// the CLI has not reported reading (`unread_opener`, an idle send) may
    /// have been written after the frame was: its turn is kept.
    fn settle_idle_cancel(&mut self, frame: &Value, step: &mut DriverStep) {
        if !self.lifecycle_idle_capable || !self.turn_active || self.unread_opener.is_some() {
            return;
        }
        tracing::debug!(
            command = frame["command_uuid"].as_str().unwrap_or_default(),
            "idle cancel settled an open turn with no result"
        );
        // A Stop of ours is the likely cause, and then a quiet one; else the
        // CLI dropped the turn by itself.
        let (interrupted, reason) = if self.interrupt_requested {
            (true, "interrupted")
        } else {
            (false, "the agent cancelled the turn")
        };
        self.abort_open_turn(interrupted, reason, step);
    }

    fn track_command_lifecycle(&mut self, frame: &Value, step: &mut DriverStep) {
        let Some(id) = frame["command_uuid"].as_str() else {
            return;
        };
        self.note_opener_lifecycle(id, frame["state"].as_str(), step);
        if self.taken.as_ref().is_some_and(|t| t.id == id) {
            match frame["state"].as_str() {
                // Live 2.1.310: a Stop that crossed its intake reports it
                // `queued` a second time, just before the receipt's put_back.
                Some("queued") => self.put_back(id),
                Some("completed" | "cancelled") => self.release_taken(step),
                Some("discarded" | "refused") => {
                    if let Some(t) = self.taken.take() {
                        step.events.push(AgentEvent::UserMessageUpdate {
                            id: t.id,
                            state: UserMessageState::Dropped,
                        });
                    }
                }
                _ => {}
            }
            return;
        }
        let Some(pos) = self.awaiting_read.iter().position(|q| q == id) else {
            // A command nobody here sent, starting while idle: the CLI is
            // opening a turn by itself (live 2.1.300: a fired wakeup or job
            // starts this way, with no `user` frame). The turn opens on its
            // first frame; `ensure_turn` names what fired.
            if frame["state"] == "started"
                && !self.turn_active
                && !self.minted_uuids.iter().any(|u| u == id)
            {
                self.cli_turn = Some(self.fire_source(frame));
            }
            return;
        };
        if frame["state"] == "queued" {
            if self.held_cancels.remove(id) {
                self.cancel_queued(id.to_string(), step);
            }
            return;
        }
        let state = match frame["state"].as_str() {
            Some("started" | "completed") => UserMessageState::Sent,
            // Withdrawn by our ✕ (its `cancel_async_message` is still in
            // flight: this frame lands before the answer). A cancel we did
            // not ask for — the CLI sweeping its queue — is not the user
            // taking it back: the message was never delivered, so say so.
            Some("cancelled") => {
                let ours = self.held_cancels.contains(id)
                    || self
                        .pending_controls
                        .values()
                        .any(|p| matches!(p, PendingControl::CancelQueued(q) if q == id));
                if ours {
                    UserMessageState::Cancelled
                } else {
                    UserMessageState::Dropped
                }
            }
            Some("discarded" | "refused") => UserMessageState::Dropped,
            _ => return,
        };
        let id = self.awaiting_read.remove(pos).expect("position exists");
        self.held_cancels.remove(&id);
        if state != UserMessageState::Sent {
            self.requeue_armed.remove(&id);
            step.events
                .push(AgentEvent::UserMessageUpdate { id, state });
            return;
        }
        let opener = !self.turn_active;
        if opener {
            // Our message opens this turn, whatever the CLI started too.
            self.cli_turn = None;
            self.turn_starting = true;
            self.turn_messages.clear();
        }
        self.note_turn_message(&id);
        if self.requeue_armed.remove(&id) {
            // Only the last prompt taken since the model spoke can be put
            // back: an earlier one stays with the turn, so it is read now.
            self.release_taken(step);
            self.taken = Some(Taken {
                id,
                opener,
                deadline: std::time::Instant::now() + Duration::from_millis(REQUEUE_WINDOW_MS),
            });
            return;
        }
        self.mark_read(id, opener, step);
    }

    /// A waiting message the agent has read: it leaves the pending stack and
    /// enters the transcript here. One that opens the next turn is a rewind
    /// boundary, anchored after everything the finished turn wrote; one
    /// folded into a running turn is not (the same rule as a steered codex
    /// message).
    fn mark_read(&mut self, id: String, opener: bool, step: &mut DriverStep) {
        // What the agent wrote before this step lands above the bubble.
        self.flush_prose(step);
        if opener {
            let preceding = self.last_msg_uuid.replace(id.clone());
            step.events.push(AgentEvent::Checkpoint {
                user_message_id: id.clone(),
                preceding_uuid: preceding,
            });
        }
        step.events.push(AgentEvent::UserMessageUpdate {
            id,
            state: UserMessageState::Sent,
        });
    }

    /// The taken message can no longer be put back: show it read.
    fn release_taken(&mut self, step: &mut DriverStep) {
        if let Some(t) = self.taken.take() {
            self.mark_read(t.id, t.opener, step);
        }
    }

    /// A Stop put a taken message back in the CLI's queue: it waits again
    /// (it never showed as read) and runs as a turn of its own. The CLI puts
    /// a message back at most once, so its next `started` reads it at once.
    fn put_back(&mut self, id: &str) {
        if self.taken.as_ref().is_some_and(|t| t.id == id) {
            self.taken = None;
        } else if self.awaiting_read.iter().any(|q| q == id)
            || !self.minted_uuids.iter().any(|u| u == id)
        {
            return;
        }
        // (A message already shown read — the window outran the driver's
        // clock — still waits in the CLI; tracking its next `started` keeps
        // its turn ours instead of a self-opened one.)
        self.requeue_armed.remove(id);
        self.turn_messages.retain(|m| m != id);
        self.awaiting_read.push_front(id.to_string());
    }

    /// Remember a client message the current turn took in, for a Stop that
    /// names its turn: the opener always, then the latest folds.
    fn note_turn_message(&mut self, id: &str) {
        if self.turn_messages.iter().any(|m| m == id) {
            return;
        }
        if self.turn_messages.len() >= STOP_FOR_MESSAGES_MAX {
            self.turn_messages.remove(1);
        }
        self.turn_messages.push(id.to_string());
    }

    /// A Stop's receipt (`interrupt`, or a send-now that stopped the turn):
    /// what it put back waits again; a taken message it left with the
    /// stopped turn was read. `turn: "spared"` (2.1.310, for a Stop that
    /// named a turn that had already ended) stopped nothing.
    fn on_stop_receipt(&mut self, payload: &Value, step: &mut DriverStep) {
        for id in payload["put_back"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .take(STOP_FOR_MESSAGES_MAX)
        {
            self.put_back(id);
        }
        if payload["turn"] == "spared" {
            // Its own turn ended before it landed; the running one is the
            // next message's, which the user did not stop.
            self.interrupt_grace = None;
            self.interrupt_requested = false;
            return;
        }
        let stopped = payload.get("send_now").is_none() || payload["send_now"] == "stopped";
        if stopped && payload["turn"] != "idle" {
            self.release_taken(step);
        }
    }

    /// A Stop is on its way: its receipt says whether the taken message
    /// stays with the stopped turn or goes back to the queue.
    fn stop_in_flight(&self) -> bool {
        self.pending_controls
            .values()
            .any(|p| matches!(p, PendingControl::Interrupt | PendingControl::SendNow))
    }

    fn send_blocks(&mut self, blocks: Vec<ContentBlock>, after_turn: bool, step: &mut DriverStep) {
        let text = crate::model::blocks_text(&blocks);
        let attachments = blocks
            .iter()
            .filter(|b| matches!(b, ContentBlock::Image { .. }))
            .count() as u32;
        let content: Vec<Value> = blocks
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } if !text.trim().is_empty() => {
                    Some(json!({ "type": "text", "text": text }))
                }
                // A blank block reads to the agent as a message that came
                // through empty (ingress strips them; this is the backstop).
                ContentBlock::Text { .. } => None,
                ContentBlock::Image {
                    media_type, data, ..
                } => Some(json!({
                    "type": "image",
                    "source": { "type": "base64", "media_type": media_type, "data": data },
                })),
                // Claude's initialize catalog has no skill paths and the UI
                // never sends this companion block to it. A programmatic
                // caller still keeps the visible text block authoritative.
                ContentBlock::Skill { .. } => None,
            })
            .collect();
        let uuid = crate::model::fresh_uuid();
        self.minted_uuids.push_back(uuid.clone());
        if self.minted_uuids.len() > MINTED_UUIDS_CAP {
            self.minted_uuids.pop_front();
        }
        // Mid-turn — or in the gap before the CLI starts a turn with messages
        // it has not read yet, or is starting one — this one waits too.
        let queued = self.turn_active || self.turn_starting || !self.awaiting_read.is_empty();
        step.events.push(AgentEvent::UserMessage {
            text: text.clone(),
            attachments,
            attachment_paths: crate::model::image_paths(&blocks),
            id: Some(uuid.clone()),
            queued,
            after_turn: queued && after_turn,
            origin: None,
        });
        if queued {
            // Its rewind boundary (if it opens a turn rather than joining
            // one) is emitted when the agent reads it, not here.
            if self.native_queue == Some(true) {
                // The official clients' behavior: the CLI reads it at the
                // agent's next step (`"next"`), or after the turn when asked
                // (`"later"`), and reports when on `command_lifecycle`.
                // A waiting message is the one a Stop can cross: armed, the
                // CLI puts it back instead of losing it (REQUEUE_CAPABILITY).
                // A send that opens a turn is not: its bubble reads as sent,
                // so a Stop right after it means "stop this".
                let priority = if after_turn { "later" } else { "next" };
                step.outbound.push(queued_message_frame(
                    &uuid,
                    json!(content),
                    priority,
                    self.requeue_capable,
                ));
                if self.requeue_capable {
                    self.requeue_armed.insert(uuid.clone());
                }
                self.awaiting_read.push_back(uuid.clone());
            } else {
                // No per-message signal from this CLI (yet): HOLD it until the
                // running turn's result (see `queued_sends`).
                self.queued_sends
                    .push_back((uuid.clone(), json!(content), after_turn));
            }
        } else {
            let preceding = self.last_msg_uuid.replace(uuid.clone());
            step.events.push(AgentEvent::Checkpoint {
                user_message_id: uuid.clone(),
                preceding_uuid: preceding,
            });
            // Idle: this send opens a fresh turn and goes to the CLI
            // immediately. An interrupt sent while idle (benign no-op on the
            // CLI) must not relabel this fresh turn's genuine failure as a
            // quiet stop, nor let its armed watchdog abort it.
            self.interrupt_requested = false;
            self.interrupt_grace = None;
            self.cli_turn = None;
            self.turn_messages = vec![uuid.clone()];
            self.unread_opener = Some(UnreadOpener {
                id: uuid.clone(),
                queued: false,
                result_set_aside: false,
            });
            self.reset_compaction_for_new_turn();
            self.turn_n += 1;
            self.turn_active = true;
            step.events.push(AgentEvent::TurnStarted {
                turn_id: self.turn_id(),
            });
            step.outbound
                .push(user_message_frame(&uuid, json!(content)));
        }
        // Name an ordinary new conversation off its first real user message.
        // Portable fork context rides the system prompt, not this input path.
        if !self.title_requested && !text.trim().is_empty() {
            self.title_requested = true;
            let id = self.ctl_id();
            self.pending_controls
                .insert(id.clone(), PendingControl::Title);
            step.outbound.push(control_request_frame(
                &id,
                json!({
                    "subtype": "generate_session_title",
                    "description": text,
                    "persist": false,
                }),
            ));
        }
    }

    fn on_command(&mut self, cmd: AgentCommand) -> DriverStep {
        let mut step = DriverStep::default();
        match cmd {
            AgentCommand::Send { blocks } => self.send_blocks(blocks, false, &mut step),
            AgentCommand::SendAfterTurn { blocks } => self.send_blocks(blocks, true, &mut step),
            // The CLI runs a queued message that misses its turn as the next
            // turn, and a `cancel_async_message` can lose that race — so no
            // "join the running turn or nothing" is possible here. Settle it
            // unsent at once; the daemon reaches Claude through its hooks.
            AgentCommand::SendIfRunning { id, .. } => {
                step.events.push(AgentEvent::UserMessageUpdate {
                    id,
                    state: UserMessageState::Dropped,
                });
            }
            AgentCommand::Elicitation {
                request_id,
                action,
                content,
            } => {
                let Some(request) = self.pending_elicitations.get(&request_id) else {
                    step.events.push(AgentEvent::ElicitationResolved {
                        request_id,
                        action: "expired".into(),
                    });
                    return step;
                };
                if let Err(error) = request.validate(action, &content) {
                    step.events.push(AgentEvent::Notice {
                        text: format!("MCP form not sent: {error}"),
                    });
                    return step;
                }
                let mut result = json!({"action":action});
                if action == ElicitationAction::Accept && request.mode != "url" {
                    result["content"] = content;
                }
                self.pending_elicitations.remove(&request_id);
                step.outbound.push(json!({"type":"control_response","response":{"subtype":"success","request_id":request_id,"response":result}}));
                step.events.push(AgentEvent::ElicitationResolved {
                    request_id,
                    action: action.as_str().into(),
                });
            }
            AgentCommand::Permission {
                request_id,
                option_id,
                destination,
                feedback,
            } => {
                // Decision dialogs (refusal fallback, Fable overage): the
                // option id IS the completed result string.
                if self.pending_dialogs.remove(&request_id).is_some() {
                    let response = if option_id == "dismiss" {
                        json!({ "behavior": "cancelled" })
                    } else {
                        json!({ "behavior": "completed", "result": option_id })
                    };
                    step.outbound
                        .push(permission_response_frame(&json!(request_id), response));
                    step.events.push(AgentEvent::PermissionResolved {
                        request_id,
                        option_id,
                    });
                    return step;
                }
                let Some(PendingPermission {
                    tool,
                    mut input,
                    mut suggestions,
                }) = self.pending_permissions.remove(&request_id)
                else {
                    // The ask predates this driver process (respawn, toggle,
                    // resume): its reply route died with that process. The
                    // definitive, JOURNALED resolution below is what un-wedges
                    // every attached client and every future replay —
                    // silently dropping the click was the "UI stuck on a
                    // permission card" bug.
                    step.events.push(AgentEvent::PermissionResolved {
                        request_id,
                        option_id: "expired".into(),
                    });
                    step.events.push(AgentEvent::Notice {
                        text: "that permission prompt is no longer active \
                               (the agent restarted since it asked)"
                            .into(),
                    });
                    return step;
                };
                let feedback = feedback
                    .map(|f| f.trim().to_string())
                    .filter(|f| !f.is_empty());
                // The destination cycler: the user's chosen save target
                // replaces the CLI's suggested one — except on setMode
                // suggestions, which keep their own (the extension's exact
                // stamping rule).
                if let Some(dest) = &destination {
                    for s in &mut suggestions {
                        if s["type"] != "setMode" && s.get("destination").is_some() {
                            s["destination"] = json!(dest);
                        }
                    }
                }
                let allowed = option_id.starts_with("allow");
                if option_id == "allow_always" {
                    self.record_session_grants(&suggestions);
                }
                // Plan-approval comments ride updatedInput.{userFeedback,
                // userComments} (the extension's fields). ONLY ExitPlanMode
                // input takes injected keys — for real tools updatedInput is
                // the input the CLI executes, and must echo verbatim.
                let delivered_feedback = if tool == "ExitPlanMode" && allowed {
                    if let Some(fb) = &feedback {
                        input["userFeedback"] = json!(fb);
                        input["userComments"] = json!(fb);
                    }
                    feedback.clone()
                } else if !allowed {
                    feedback.clone()
                } else {
                    None
                };
                let response = match option_id.as_str() {
                    "allow_always" if !suggestions.is_empty() => json!({
                        "behavior": "allow",
                        "updatedInput": input,
                        "updatedPermissions": suggestions,
                    }),
                    id if id.starts_with("allow") => json!({
                        "behavior": "allow",
                        "updatedInput": input,
                    }),
                    // Feedback-denial: the reason rides the deny message and
                    // interrupt:false keeps the turn alive so the model
                    // reacts to it in place (the extension's semantics).
                    _ => match &feedback {
                        Some(fb) => json!({
                            "behavior": "deny",
                            "message": format!("{DENY_DIRECTIVE}\n\nThe user's feedback: {fb}"),
                            "interrupt": false,
                        }),
                        // Bare deny: the directive constant, aborting the turn.
                        None => json!({
                            "behavior": "deny",
                            "message": DENY_DIRECTIVE,
                            "interrupt": true,
                        }),
                    },
                };
                step.outbound
                    .push(permission_response_frame(&json!(request_id), response));
                // "Yes, and auto-accept edits": the mode change is a separate
                // verified control; its ack lands as ModeChanged.
                if tool == "ExitPlanMode" && option_id == "allow_accept_edits" {
                    let id = self.ctl_id();
                    self.pending_controls.insert(
                        id.clone(),
                        PendingControl::SetMode {
                            mode: "acceptEdits".into(),
                            chosen: false,
                        },
                    );
                    step.outbound.push(control_request_frame(
                        &id,
                        json!({ "subtype": "set_permission_mode", "mode": "acceptEdits" }),
                    ));
                }
                step.events.push(AgentEvent::PermissionResolved {
                    request_id,
                    option_id,
                });
                // Feedback the model actually received is transcript truth —
                // echo it as the user message it is (replay rebuilds it too).
                if let Some(fb) = delivered_feedback {
                    step.events.push(AgentEvent::UserMessage {
                        text: fb,
                        attachments: 0,
                        attachment_paths: Vec::new(),
                        id: None,
                        queued: false,
                        after_turn: false,
                        origin: None,
                    });
                }
            }
            AgentCommand::Interrupt => self.interrupt(&mut step),
            AgentCommand::SetMode { mode_id } => {
                let id = self.ctl_id();
                self.pending_controls.insert(
                    id.clone(),
                    PendingControl::SetMode {
                        mode: mode_id.clone(),
                        chosen: !self.bootstrapping,
                    },
                );
                step.outbound.push(control_request_frame(
                    &id,
                    json!({ "subtype": "set_permission_mode", "mode": mode_id }),
                ));
            }
            AgentCommand::SetModel { model_id } => {
                let id = self.ctl_id();
                self.pending_controls
                    .insert(id.clone(), PendingControl::SetModel(model_id.clone()));
                step.outbound.push(control_request_frame(
                    &id,
                    json!({ "subtype": "set_model", "model": model_id }),
                ));
            }
            // Session-scoped effort: the extension's exact control
            // (apply_flag_settings never persists to settings files here).
            AgentCommand::SetEffort { effort_id } => {
                let id = self.ctl_id();
                self.pending_controls.insert(
                    id.clone(),
                    PendingControl::ApplyFlags {
                        chosen: !self.bootstrapping,
                        auto_compact: None,
                    },
                );
                step.outbound.push(control_request_frame(
                    &id,
                    json!({
                        "subtype": "apply_flag_settings",
                        "settings": { "effortLevel": effort_id },
                    }),
                ));
            }
            // Ultracode: xhigh effort + standing workflow orchestration,
            // session-scoped by design (mined: "interactive toggles never
            // persist it").
            AgentCommand::SetUltracode { enabled } => {
                let id = self.ctl_id();
                self.pending_controls.insert(
                    id.clone(),
                    PendingControl::ApplyFlags {
                        chosen: !self.bootstrapping,
                        auto_compact: None,
                    },
                );
                step.outbound.push(control_request_frame(
                    &id,
                    json!({
                        "subtype": "apply_flag_settings",
                        "settings": { "ultracode": enabled },
                    }),
                ));
            }
            // Auto-compact rides the same session-scoped flag layer (live
            // 2.1.302: get_settings reads it back from flagSettings, and no
            // settings file is written; PROTOCOL.md Pass 50).
            AgentCommand::SetAutoCompact { enabled } => {
                self.auto_compact_applies += 1;
                let id = self.ctl_id();
                self.pending_controls.insert(
                    id.clone(),
                    PendingControl::ApplyFlags {
                        chosen: false,
                        auto_compact: Some(enabled),
                    },
                );
                step.outbound.push(control_request_frame(
                    &id,
                    json!({
                        "subtype": "apply_flag_settings",
                        "settings": { "autoCompactEnabled": enabled },
                    }),
                ));
            }
            AgentCommand::SetThinking { enabled } => {
                let id = self.ctl_id();
                self.pending_controls
                    .insert(id.clone(), PendingControl::SetThinking);
                // 31999 is the extension's extended-thinking budget constant;
                // "summarized" streams thought summaries as visible deltas
                // (null hides the text entirely — the status row would be
                // the only sign of a think).
                step.outbound.push(control_request_frame(
                    &id,
                    json!({
                        "subtype": "set_max_thinking_tokens",
                        "max_thinking_tokens": if enabled { 31999 } else { 0 },
                        "thinking_display": if enabled { json!("summarized") } else { serde_json::Value::Null },
                    }),
                ));
            }
            AgentCommand::Answer {
                request_id,
                answers,
            } => {
                let Some(input) = self.pending_questions.remove(&request_id) else {
                    // Same stale-ask contract as Permission above: resolve +
                    // notice instead of silently eating the user's answer.
                    step.events.push(AgentEvent::QuestionResolved {
                        request_id,
                        answers: Default::default(),
                    });
                    step.events.push(AgentEvent::Notice {
                        text: "that question is no longer active (the agent \
                               restarted since it asked) — ask again if needed"
                            .into(),
                    });
                    return step;
                };
                // Mined contract: allow with updatedInput {questions (echoed),
                // answers: {questionText: labels ", "-joined}}.
                let mut answer_map = serde_json::Map::new();
                for (question, labels) in &answers {
                    answer_map.insert(question.clone(), json!(labels.join(", ")));
                }
                step.outbound.push(permission_response_frame(
                    &json!(request_id),
                    json!({
                        "behavior": "allow",
                        "updatedInput": {
                            "questions": input["questions"],
                            "answers": answer_map,
                        },
                    }),
                ));
                // The chosen labels ride the resolution so the transcript
                // (and every replay) shows question + answer, not a vanish.
                step.events.push(AgentEvent::QuestionResolved {
                    request_id,
                    answers,
                });
            }
            AgentCommand::GetUsage => {
                let id = self.ctl_id();
                self.pending_controls
                    .insert(id.clone(), PendingControl::GetUsage);
                step.outbound.push(control_request_frame(
                    &id,
                    json!({ "subtype": "get_usage" }),
                ));
            }
            AgentCommand::BackgroundTool {
                tool_call_id,
                for_message,
            } => {
                let id = self.ctl_id();
                self.pending_controls
                    .insert(id.clone(), PendingControl::Background { for_message });
                step.outbound.push(control_request_frame(
                    &id,
                    json!({ "subtype": "background_tasks", "tool_use_id": tool_call_id }),
                ));
            }
            AgentCommand::StopTask { task_id } => {
                // A background-tray row sends the NATIVE task key (the
                // BackgroundTasks event carries it verbatim) — pass it
                // straight through; the CLI's stop_task is generic over its
                // task registry (subagents AND background bash/workflows),
                // and acks not_found/not_running as success, so a stop that
                // races the task's own finish is harmless (departed counts:
                // that window is the same race, not a subagent row).
                if self.background_knows(&task_id) {
                    let id = self.ctl_id();
                    self.pending_controls
                        .insert(id.clone(), PendingControl::StopTask);
                    step.outbound.push(control_request_frame(
                        &id,
                        json!({ "subtype": "stop_task", "task_id": task_id }),
                    ));
                    return step;
                }
                // Otherwise the client sent a transcript ROW id (all it ever
                // sees for subagents). Resolve it to the native task key:
                // task_rows maps task_id → row for both synthesized
                // ("task:{id}") and Task-tool-card rows; the prefix strip
                // covers a synthesized row whose map entry is gone. A
                // bound-card row with NO map entry cannot be resolved (the
                // tool_use id is unrelated to the task key) — say so instead
                // of firing a stop at a made-up key.
                let native = self
                    .task_rows
                    .iter()
                    .find(|(_, row)| **row == task_id)
                    .map(|(key, _)| key.clone())
                    .or_else(|| task_id.strip_prefix("task:").map(String::from));
                let Some(native) = native else {
                    step.events.push(AgentEvent::Notice {
                        text: "that subagent already finished — nothing to stop".into(),
                    });
                    return step;
                };
                let id = self.ctl_id();
                self.pending_controls
                    .insert(id.clone(), PendingControl::StopTask);
                step.outbound.push(control_request_frame(
                    &id,
                    json!({ "subtype": "stop_task", "task_id": native }),
                ));
            }
            // Compact rides claude's own slash catalog: the composer sends
            // "/compact" as prompt text, so the control channel has nothing
            // to do (this command is the codex path).
            AgentCommand::Compact => {}
            AgentCommand::Rewind {
                user_message_id,
                dry_run,
            } => {
                let id = self.ctl_id();
                self.pending_controls.insert(
                    id.clone(),
                    PendingControl::Rewind {
                        user_message_id: user_message_id.clone(),
                        dry_run,
                    },
                );
                step.outbound.push(control_request_frame(
                    &id,
                    json!({
                        "subtype": "rewind_files",
                        "user_message_id": user_message_id,
                        "dry_run": dry_run,
                    }),
                ));
            }
            AgentCommand::GetMcp => {
                let id = self.ctl_id();
                self.pending_controls
                    .insert(id.clone(), PendingControl::McpStatus);
                step.outbound.push(control_request_frame(
                    &id,
                    json!({ "subtype": "mcp_status" }),
                ));
            }
            AgentCommand::SetMcpEnabled { server, enabled } => {
                let id = self.ctl_id();
                self.pending_controls
                    .insert(id.clone(), PendingControl::McpMutate);
                step.outbound.push(control_request_frame(
                    &id,
                    json!({ "subtype": "mcp_toggle", "serverName": server, "enabled": enabled }),
                ));
            }
            AgentCommand::ReconnectMcp { server } => {
                let id = self.ctl_id();
                self.pending_controls
                    .insert(id.clone(), PendingControl::McpMutate);
                step.outbound.push(control_request_frame(
                    &id,
                    json!({ "subtype": "mcp_reconnect", "serverName": server }),
                ));
            }
            // Pull back a still-queued message. One in the CLI's own queue is
            // withdrawn there (`cancel_async_message`) and resolves on the
            // answer or its `cancelled` lifecycle frame — or `sent`, if the
            // agent took it first. Anything else resolves `Cancelled` right
            // away, tombstone-style: a HELD message (fallback path, never
            // written) is simply removed; a DROPPED one (process died — its ✕
            // is the "dismiss" affordance) clears the "not delivered" bubble on
            // live and replay alike; for one already `sent` the reducer no-ops —
            // the message is visibly in the transcript, its own answer.
            AgentCommand::CancelQueued { id } => {
                // A taken message still reads "queued": only the CLI knows
                // whether a racing Stop put it back, so it is asked too.
                if self.awaiting_read.contains(&id)
                    || self.taken.as_ref().is_some_and(|t| t.id == id)
                {
                    self.cancel_queued(id, &mut step);
                } else {
                    self.queued_sends.retain(|(q, _, _)| q != &id);
                    step.events.push(AgentEvent::UserMessageUpdate {
                        id,
                        state: UserMessageState::Cancelled,
                    });
                }
            }
            // Deliver a waiting message now: end the running turn. The CLI
            // keeps every message still in its queue through an interrupt and
            // runs them all right after, as one turn (live 2.1.283: interrupt
            // → `still_queued` → both `started` together); the fallback's
            // held batch flushes on the aborted result. Re-sending one with
            // `priority:"now"` is not an option — the CLI drops a re-sent uuid
            // as a duplicate, and a fresh one would orphan the bubble's
            // rewind key. Already read (or nothing running): nothing to do.
            AgentCommand::SendNow { id } => {
                // The pressed message may be the one the CLI is taking in
                // right now (`Taken`: its bubble still waits for up to the
                // requeue window). Send now acts on everything waiting
                // whichever message it names (2.1.318 schema), so it names
                // the next one still in the CLI's queue instead.
                let id = match self.awaiting_read.front() {
                    Some(next) if self.taken.as_ref().is_some_and(|t| t.id == id) => next.clone(),
                    _ => id,
                };
                let at_cli = self.awaiting_read.contains(&id);
                let waiting = at_cli || self.queued_sends.iter().any(|(q, _, _)| *q == id);
                // A turn that is starting (a waiting batch was just read) is
                // interrupted the same way: the CLI aborts it and runs what
                // is still queued.
                if waiting && (self.turn_active || self.turn_starting) {
                    // A plain interrupt is a Stop: it also kills the
                    // background agents, for good. The CLI's own send-now
                    // ends only the turn — but it finds only a message that
                    // is already in its queue, so a held one stays a Stop.
                    if at_cli && self.send_now_capable {
                        self.send_now(&id, &mut step);
                    } else {
                        self.interrupt(&mut step);
                    }
                }
            }
            // Codex alone exposes queue-vs-steer as two user actions. Claude's
            // held FIFO has no native way to inject one entry into the open
            // turn, and the chat UI never offers this command for Claude.
            AgentCommand::SteerQueued { .. } => {}
            // Claude's goal is its own `/goal` command, sent as a message
            // (the UI does); it has no pause, and no goal control request.
            AgentCommand::SetGoal { .. }
            | AgentCommand::PauseGoal
            | AgentCommand::ResumeGoal
            | AgentCommand::ClearGoal => {}
            // Remote Control: the `remote_control` control request (the
            // official SDK hosts' exact shape — live 2.1.259). Enable answers
            // `{session_url, connect_url, environment_id, bridge_epoch,
            // bridge_session_id}`; disable answers null. `keep_session_on_exit`
            // stays false: the bridge is process-owned, and a claude.ai row
            // that outlives this driver would offer a dead session.
            AgentCommand::SetRemoteControl { enabled, name } => {
                // One naming convention, owned here: callers pass the bare
                // session name (the UI its display name, the daemon the
                // workspace at start) and the driver spells the claude.ai row
                // `chimaera · <name>`, bounded.
                let name = name
                    .map(|n| n.trim().to_string())
                    .filter(|n| !n.is_empty())
                    .map(|n| format!("chimaera · {}", truncate_label(&n, 100)));
                let id = self.ctl_id();
                self.pending_controls.insert(
                    id.clone(),
                    PendingControl::RemoteControl {
                        enabled,
                        name: name.clone(),
                    },
                );
                let mut request = json!({ "subtype": "remote_control", "enabled": enabled });
                if enabled {
                    if let Some(n) = &name {
                        request["name"] = json!(n);
                    }
                    request["keep_session_on_exit"] = json!(false);
                    if self.remote_control.is_none() {
                        self.remote_control = Some(RemoteControlLive {
                            state: RemoteControlState::Connecting,
                            session_url: None,
                            name,
                        });
                        step.events.push(self.remote_control_event(None));
                    }
                }
                step.outbound.push(control_request_frame(&id, request));
            }
        }
        step
    }

    /// Withdraw a message from the CLI's queue (`cancel_async_message`); it
    /// resolves on the answer or its `cancelled` lifecycle frame.
    fn cancel_queued(&mut self, id: String, step: &mut DriverStep) {
        let ctl = self.ctl_id();
        let request = json!({ "subtype": "cancel_async_message", "message_uuid": id });
        self.pending_controls
            .insert(ctl.clone(), PendingControl::CancelQueued(id));
        step.outbound.push(control_request_frame(&ctl, request));
    }

    fn interrupt(&mut self, step: &mut DriverStep) {
        // Recorded so on_result can stamp the abort as user-initiated
        // (TurnAborted.interrupted) — the ack itself says nothing and
        // the result string is free text.
        self.interrupt_requested = true;
        // Arm the watchdog: if the CLI never answers with an is_error
        // result (an interrupt it treats as a no-op, or a wedged
        // turn), `tick` synthesizes the abort so the user can escape a
        // stuck-running state. A real result disarms it first.
        self.interrupt_grace = Some(INTERRUPT_GRACE_TICKS);
        let id = self.ctl_id();
        self.pending_controls
            .insert(id.clone(), PendingControl::Interrupt);
        let mut request = json!({ "subtype": "interrupt" });
        // A Stop names its own turn (2.1.310), so one that lands after that
        // turn ended spares the next instead of cutting it. With nothing to
        // name (a turn the CLI opened before any message of ours), a plain
        // Stop stops whatever runs.
        if self.requeue_capable && !self.turn_messages.is_empty() {
            request["for_user_message_uuids"] = json!(self.turn_messages);
        }
        step.outbound.push(control_request_frame(&id, request));
    }

    /// The CLI's send-now: `interrupt {send_now, message_uuid}`. The abort it
    /// may answer with is the user's, so the flag is set here; the watchdog
    /// waits for the receipt, because the CLI may keep the turn running.
    fn send_now(&mut self, message_id: &str, step: &mut DriverStep) {
        self.interrupt_requested = true;
        let id = self.ctl_id();
        self.pending_controls
            .insert(id.clone(), PendingControl::SendNow);
        step.outbound.push(control_request_frame(
            &id,
            json!({ "subtype": "interrupt", "send_now": true, "message_uuid": message_id }),
        ));
    }

    /// Keep what an "always allow" answer saves to the session: the CLI
    /// holds a `destination: "session"` update in memory, where the other
    /// destinations are settings files it writes itself. A `setMode` is
    /// not kept here: the mode comes back with the conversation.
    fn record_session_grants(&mut self, updates: &[Value]) {
        for update in updates.iter().filter(|u| u["destination"] == "session") {
            match update["type"].as_str() {
                Some("addRules") => {
                    let Some(behavior) = update["behavior"].as_str() else {
                        continue;
                    };
                    for rule in update["rules"].as_array().into_iter().flatten() {
                        let Some(tool) = rule["toolName"].as_str() else {
                            continue;
                        };
                        let rule = match rule["ruleContent"].as_str() {
                            Some(content) => format!("{tool}({content})"),
                            None => tool.to_string(),
                        };
                        self.grants
                            .add(json!({ "behavior": behavior, "rule": rule }));
                    }
                }
                Some("addDirectories") => {
                    for dir in update["directories"].as_array().into_iter().flatten() {
                        if let Some(dir) = dir.as_str() {
                            self.grants.add(json!({ "directory": dir }));
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Hand a new process the session's grants as flag settings, which
    /// the CLI lays over the settings it started with (live 2.1.337: the
    /// `--settings` file's own rules stay, and so do these through later
    /// applies). `None` when there are none.
    fn restore_session_grants(&mut self) -> Option<DriverStep> {
        let grants = self.grants.all();
        if grants.is_empty() {
            return None;
        }
        let mut permissions = serde_json::Map::new();
        for grant in &grants {
            let (list, value) = match (grant["rule"].as_str(), grant["directory"].as_str()) {
                (Some(rule), _) => (grant["behavior"].as_str()?, rule),
                (None, Some(dir)) => ("additionalDirectories", dir),
                (None, None) => continue,
            };
            permissions
                .entry(list)
                .or_insert_with(|| json!([]))
                .as_array_mut()?
                .push(json!(value));
        }
        let id = self.ctl_id();
        self.pending_controls.insert(
            id.clone(),
            PendingControl::ApplyFlags {
                chosen: false,
                auto_compact: None,
            },
        );
        let mut step = DriverStep::default();
        step.outbound.push(control_request_frame(
            &id,
            json!({
                "subtype": "apply_flag_settings",
                "settings": { "permissions": permissions },
            }),
        ));
        Some(step)
    }

    fn ctl_id(&mut self) -> String {
        self.next_ctl += 1;
        format!("ctl_{}", self.next_ctl)
    }

    /// Teardown resolutions: every pending ask's reply route is this
    /// process's stdin, so the journal must not outlive it with the ask
    /// dangling (a replay would strand the card forever — see the harness's
    /// drain call in `run_driver`).
    fn drain_pending(&mut self) -> Vec<AgentEvent> {
        // Text a dying process left undecided is still what it said.
        let mut released = DriverStep::default();
        self.release_thinking(ChunkKind::Thought, false, &mut released);
        let mut events = released.events;
        if let Some(flushed) = self.coalescer.flush() {
            events.push(flushed);
        }
        for request_id in std::mem::take(&mut self.pending_questions).into_keys() {
            events.push(AgentEvent::QuestionResolved {
                request_id,
                answers: Default::default(),
            });
        }
        for request_id in std::mem::take(&mut self.pending_elicitations).into_keys() {
            events.push(AgentEvent::ElicitationResolved {
                request_id,
                action: "expired".into(),
            });
        }
        let permissions = std::mem::take(&mut self.pending_permissions).into_keys();
        let dialogs = std::mem::take(&mut self.pending_dialogs).into_keys();
        for request_id in permissions.chain(dialogs) {
            events.push(AgentEvent::PermissionResolved {
                request_id,
                option_id: "expired".into(),
            });
        }
        // The turn had taken it in: it was read (an opener with its rewind
        // boundary, as at any other release).
        let mut taken = DriverStep::default();
        self.release_taken(&mut taken);
        events.extend(taken.events);
        // A hard kill mid-queue must not strand a waiting message as "queued"
        // forever on replay — drop what the agent never read: the CLI's queue
        // died with it, and a held message was never even written.
        self.held_cancels.clear();
        for id in std::mem::take(&mut self.awaiting_read) {
            events.push(AgentEvent::UserMessageUpdate {
                id,
                state: UserMessageState::Dropped,
            });
        }
        for (id, _content, _after_turn) in std::mem::take(&mut self.queued_sends) {
            events.push(AgentEvent::UserMessageUpdate {
                id,
                state: UserMessageState::Dropped,
            });
        }
        // Also drop any batch flushed on the final result whose write never
        // confirmed shipped (no frame followed): the process is gone, so those
        // ids would otherwise strand "queued". A drop for one that DID ship (it
        // already resolved `sent`) is a harmless no-op in the reducer.
        for id in self.flushing.drain(..) {
            events.push(AgentEvent::UserMessageUpdate {
                id,
                state: UserMessageState::Dropped,
            });
        }
        // The Remote Control bridge is the CLI's too — journal the Off so a
        // replayed transcript never shows a live link to a dead session.
        if let Some(live) = self.remote_control.take() {
            events.push(AgentEvent::RemoteControl {
                state: RemoteControlState::Off,
                session_url: None,
                name: live.name,
                detail: Some("the agent process ended".into()),
            });
        }
        // Background tasks are the CLI's children — they die with it. Journal
        // the authoritative empty level-set so replay and EVERY journal
        // consumer (not just the chat reducer) see the tasks end, instead of
        // each re-deriving "cleared on exit".
        if !self.background_tasks.is_empty() || !self.departed_background.is_empty() {
            // A workflow's launching card would otherwise be stranded at its
            // last "N/M agents done" tick with no verdict — land an honest
            // interrupted line before the identities are dropped.
            for task in self
                .background_tasks
                .iter()
                .chain(self.departed_background.iter())
            {
                if let Some(ev) = workflow_card_close(task, "interrupted", None) {
                    events.push(ev);
                }
            }
            self.background_tasks.clear();
            self.departed_background.clear();
            events.push(AgentEvent::BackgroundTasks {
                tasks: Vec::new(),
                closed: Vec::new(),
            });
        }
        events
    }

    /// Harness timer tick: just the interrupt watchdog. Queued sends need no
    /// timer — they are held and flushed deterministically on the running turn's
    /// result, so there is no coalesced surplus for a timer to reconcile.
    fn tick(&mut self) -> DriverStep {
        let mut step = self.interrupt_watchdog();
        if self
            .taken
            .as_ref()
            .is_some_and(|t| std::time::Instant::now() >= t.deadline)
        {
            self.release_taken(&mut step);
        }
        self.native_ui.tick(&mut step);
        // A thinking block still streaming past the hold is reasoning —
        // narration arrives whole, signature included, in one burst.
        if let Some(held) = self.held_thinking.as_mut().filter(|h| !h.text.is_empty()) {
            held.ticks += 1;
            if held.ticks >= THINKING_HOLD_TICKS {
                // Undecided after the hold: a later verdict may retract it.
                self.release_thinking(ChunkKind::Thought, true, &mut step);
            }
        }
        step
    }

    /// The interrupt watchdog. Interrupting a claude turn is only observable
    /// through the CLI's own is_error `result` (there's no interrupt-specific
    /// ack), so an interrupt the CLI treats as a no-op — or a wedged turn —
    /// would leave the session "running" with no escape. When the grace armed
    /// on `Interrupt` expires with a turn still open, synthesize the abort the
    /// CLI never sent (`TurnAborted{interrupted}`) — and, like every turn end,
    /// flush the held queue: a stop ends only the current turn, never the
    /// user's queued messages. The write is best-effort against a possibly
    /// wedged child — a failed/timed-out write tears the driver down and the
    /// `flushing` stage drops the batch honestly. Idle-guarded, so an
    /// interrupt pressed with nothing running stays a no-op.
    fn interrupt_watchdog(&mut self) -> DriverStep {
        let mut step = DriverStep::default();
        let Some(remaining) = self.interrupt_grace else {
            return step;
        };
        if remaining > 1 {
            self.interrupt_grace = Some(remaining - 1);
            return step;
        }
        self.interrupt_grace = None;
        if !self.turn_active {
            // Interrupt while idle is a CLI no-op — nothing to abort.
            return step;
        }
        self.abort_open_turn(true, "interrupted", &mut step);
        step
    }

    /// End the open turn without the CLI's `result`: the interrupt watchdog
    /// and the idle-cancel backstop. The same per-turn cleanup a real result
    /// performs, then the held queue flushes, since a stop ends only the
    /// current turn. Callers check `turn_active`.
    fn abort_open_turn(&mut self, interrupted: bool, reason: &str, step: &mut DriverStep) {
        self.interrupt_grace = None;
        self.end_thinking_block(false, step);
        self.release_taken(step);
        if let Some(flushed) = self.coalescer.flush() {
            step.events.push(flushed);
        }
        let turn_id = self.turn_id();
        self.turn_active = false;
        self.unread_opener = None;
        self.turn_starting = false;
        self.settle_compaction_at_turn_end(step);
        self.interrupt_requested = false;
        // Same per-turn cleanup a real result performs — the interrupted
        // subagents settle neutrally instead of turning a deliberate Stop red.
        self.tool_kinds.clear();
        self.streamed.clear();
        self.settle_dangling_tasks(interrupted, step);
        self.agent_tools.clear();
        self.monitor_tools.clear();
        self.thinking_emitted = 0;
        self.turn_output_tokens = 0;
        self.call_thinking_base = 0;
        self.block_thinking_estimate = 0;
        self.turn_tokens_emitted = 0;
        self.activity_line = None;
        step.events.push(AgentEvent::TurnAborted {
            turn_id,
            reason: reason.into(),
            interrupted,
        });
        self.flush_held_at_turn_end(step);
    }
}

/// Harness adapter: the inherent methods above ARE the state machine; these
/// forward the harness's generic calls to them (inherent methods win in
/// `self.x()` resolution, so there is no recursion).
impl Mapper for ClaudeMapper {
    fn on_native_ui(&mut self, command: crate::native_ui::NativeUiCommand) -> DriverStep {
        self.native_ui.command(command)
    }
    fn init_event(&self) -> AgentEvent {
        self.init_event()
    }
    fn on_frame(&mut self, frame: &Value) -> DriverStep {
        self.on_frame(frame)
    }
    fn on_command(&mut self, cmd: AgentCommand) -> DriverStep {
        self.on_command(cmd)
    }
    fn flush(&mut self) -> Option<AgentEvent> {
        self.flush()
    }
    fn drain_pending(&mut self) -> Vec<AgentEvent> {
        self.drain_pending()
    }
    fn tick(&mut self) -> DriverStep {
        self.tick()
    }
}

fn claude_modes() -> Vec<ModeInfo> {
    vec![
        ModeInfo {
            id: "default".into(),
            label: "Ask each time".into(),
        },
        ModeInfo {
            id: "acceptEdits".into(),
            label: "Accept edits".into(),
        },
        ModeInfo {
            id: "plan".into(),
            label: "Plan mode".into(),
        },
        ModeInfo {
            id: "auto".into(),
            label: "Auto (Claude decides)".into(),
        },
        ModeInfo {
            id: "dontAsk".into(),
            label: "Don't ask".into(),
        },
        ModeInfo {
            id: "bypassPermissions".into(),
            label: NO_PROMPT_MODE_LABEL.into(),
        },
    ]
}

/// Bound on in-flight `Task*` calls awaiting their result. Results land in
/// the same turn, so this only stops an aborted turn from stranding entries.
const PENDING_TASK_CAP: usize = 64;

/// The agent's task list, reconstructed from claude's `Task*` tool family.
///
/// The chimaera MCP server's plan tool as claude names it (`mcp__<server>__<tool>`).
const CHIMAERA_PLAN_TOOL: &str = "mcp__chimaera__update_plan";
/// The chimaera MCP server's open-items tool, as claude names it. Like the
/// plan tool it draws no row: the daemon journals `OpenItems` itself.
const CHIMAERA_OPEN_ITEMS_TOOL: &str = "mcp__chimaera__open_items";

/// Usage windows from a `get_usage` control response (`{rate_limits:
/// {five_hour, seven_day, seven_day_sonnet, seven_day_opus, extra_usage:
/// {utilization 0-100, resets_at}, model_scoped: [{display_name,
/// utilization, resets_at}]}}`), labelled like the streamed chip's windows.
/// Labels are unique (the usage rows are keyed by them), so a model-scoped
/// window that repeats a named one is dropped. Public for the daemon's
/// Agent-settings read.
pub fn usage_windows(payload: &Value) -> Vec<UsageWindow> {
    const SCOPED_MAX: usize = 16;
    let limits = &payload["rate_limits"];
    let named = [
        ("five_hour", "session limit".to_string()),
        ("seven_day", "weekly limit".to_string()),
        ("seven_day_sonnet", "weekly Sonnet limit".to_string()),
        ("seven_day_opus", "weekly Opus limit".to_string()),
        ("extra_usage", "extra usage".to_string()),
    ]
    .into_iter()
    .map(|(key, label)| (&limits[key], label));
    let scoped = limits["model_scoped"]
        .as_array()
        .into_iter()
        .flatten()
        .take(SCOPED_MAX)
        .filter_map(|m| {
            let name = truncate_label(m["display_name"].as_str()?, 48);
            Some((m, format!("weekly {name} limit")))
        });
    let mut windows: Vec<UsageWindow> = Vec::new();
    for (window, label) in named.chain(scoped) {
        let Some(utilization) = window["utilization"].as_f64() else {
            continue;
        };
        // Extra (paid overage) usage reports 0% while switched off (live
        // 2.1.300: `is_enabled: false`); a window that can't be used isn't one.
        if window["is_enabled"] == false {
            continue;
        }
        if windows.iter().any(|w| w.label == label) {
            continue;
        }
        windows.push(UsageWindow {
            label,
            utilization: utilization.clamp(0.0, 100.0),
            resets_at: window["resets_at"]
                .as_str()
                .map(|at| truncate_label(at, 40))
                .or_else(|| window["resets_at"].as_u64().map(|secs| secs.to_string())),
        });
    }
    windows
}

/// `TodoWrite` was a LEVEL-SET — every call carried the whole list, so the
/// driver was a pure translator. `TaskCreate`/`TaskUpdate` are INCREMENTAL
/// (create one, patch one by id), so the list has to be held here and
/// re-emitted whole as `AgentEvent::Plan`. Keeping the wire event a full
/// snapshot is deliberate: the client reducer stays a replace, and journal
/// replay still converges on the last event alone.
///
/// Ids are assigned by the harness and appear ONLY in the tool RESULT text
/// (`Task #1 created successfully: …`), never in the input — so a create is
/// held pending until its result lands. Updates apply on their result too, so
/// a failed call never mutates our view of the list.
///
/// Lives ACROSS turns (a task list outlives the turn that wrote it) and dies
/// with the process. A resumed session therefore starts blind — no wire frame
/// carries task state at startup (live-verified) — which is why a `TaskList`
/// result is parsed as an authoritative resync: that is exactly the call the
/// agent is told to make before creating tasks.
#[derive(Default)]
pub(crate) struct TaskTracker {
    /// Tasks in harness id order.
    tasks: Vec<PlanEntry>,
    /// tool_use_id → what that in-flight call intends, applied on its result.
    pending: HashMap<String, PendingTask>,
    /// `pending` insertion order, so the bound evicts the OLDEST rather than
    /// dropping the whole map. One assistant frame can carry more Task* calls
    /// than the bound, and every tool_use lands before any tool_result — so a
    /// clear-all would strand every create in that burst instead of keeping
    /// the newest, exactly inverting `PLAN_TASKS_CAP`'s newest-wins rule.
    pending_order: VecDeque<String>,
}

enum PendingTask {
    Create(Box<PlanEntry>),
    Update {
        id: String,
        patch: TaskPatch,
    },
    /// A `TaskList` whose result text is a full-state resync.
    List,
}

#[derive(Default)]
struct TaskPatch {
    /// `deleted` included — it removes the task.
    status: Option<String>,
    subject: Option<String>,
    description: Option<String>,
    active_form: Option<String>,
    owner: Option<String>,
    add_blocked_by: Vec<String>,
}

/// One parsed `TaskList` row.
struct TaskRow {
    id: String,
    status: PlanStatus,
    subject: String,
    owner: Option<String>,
    blocked_by: Vec<String>,
}

impl TaskTracker {
    /// The task-list bookkeeping tools — the todo list, so the plan panel and
    /// not transcript rows. Deliberately NOT `TaskStop`/`TaskOutput`: those
    /// are BACKGROUND-lane tools keyed by `task_id` (not `taskId`), and
    /// suppressing them would blank rows the tray depends on.
    pub(crate) fn is_task_tool(name: &str) -> bool {
        matches!(name, "TaskCreate" | "TaskUpdate" | "TaskList" | "TaskGet")
    }

    /// Records what an in-flight task-list call intends; the caller suppresses
    /// its row. `TaskGet` records nothing — it only reads, and its row is
    /// bookkeeping noise either way.
    pub(crate) fn on_tool_use(&mut self, tool_use_id: &str, name: &str, input: &Value) {
        while self.pending.len() >= PENDING_TASK_CAP {
            match self.pending_order.pop_front() {
                Some(oldest) => {
                    self.pending.remove(&oldest);
                }
                None => break,
            }
        }
        let pending = match name {
            "TaskCreate" => {
                let Some(subject) = input["subject"].as_str().filter(|s| !s.is_empty()) else {
                    return;
                };
                PendingTask::Create(Box::new(PlanEntry {
                    content: truncate_label(subject, PLAN_LABEL_MAX),
                    active_form: opt_label(&input["activeForm"], PLAN_LABEL_MAX),
                    description: opt_label(&input["description"], PLAN_DESC_MAX),
                    ..Default::default()
                }))
            }
            "TaskUpdate" => {
                let Some(id) = input["taskId"].as_str().filter(|s| !s.is_empty()) else {
                    return;
                };
                PendingTask::Update {
                    id: id.to_string(),
                    patch: TaskPatch {
                        status: input["status"].as_str().map(str::to_string),
                        subject: opt_label(&input["subject"], PLAN_LABEL_MAX),
                        description: opt_label(&input["description"], PLAN_DESC_MAX),
                        active_form: opt_label(&input["activeForm"], PLAN_LABEL_MAX),
                        owner: opt_label(&input["owner"], PLAN_LABEL_MAX),
                        add_blocked_by: blocker_ids(&input["addBlockedBy"]),
                    },
                }
            }
            "TaskList" => PendingTask::List,
            _ => return,
        };
        if self
            .pending
            .insert(tool_use_id.to_string(), pending)
            .is_none()
        {
            self.pending_order.push_back(tool_use_id.to_string());
        }
    }

    /// Whether this tool_use_id is one of ours — lets the caller skip building
    /// the result text for the overwhelming majority of results that are not
    /// task-list calls.
    pub(crate) fn tracks(&self, tool_use_id: &str) -> bool {
        self.pending.contains_key(tool_use_id)
    }

    /// Applies a finished task-list call. `Some(snapshot)` ⇒ emit a `Plan`.
    pub(crate) fn on_tool_result(
        &mut self,
        tool_use_id: &str,
        failed: bool,
        text: &str,
    ) -> Option<Vec<PlanEntry>> {
        let pending = self.pending.remove(tool_use_id)?;
        self.pending_order.retain(|id| id != tool_use_id);
        // A rejected or errored call did not change the agent's list, so it
        // must not change ours.
        if failed {
            return None;
        }
        match pending {
            PendingTask::Create(mut entry) => {
                entry.id = Some(parse_created_id(text).unwrap_or_else(|| self.next_id()));
                self.tasks.push(*entry);
                // Agent-created and unbounded upstream: keep the newest.
                let overflow = self.tasks.len().saturating_sub(PLAN_TASKS_CAP);
                self.tasks.drain(..overflow);
            }
            PendingTask::Update { id, patch } => self.apply(&id, patch)?,
            // A refused resync changed nothing, so emitting would re-journal
            // the whole list for a no-op (the same churn the background set
            // guards against by comparing before re-emitting).
            PendingTask::List => self.resync(text).then_some(())?,
        }
        Some(self.snapshot())
    }

    /// `None` ⇒ an update for an id we don't know (nothing to emit).
    fn apply(&mut self, id: &str, patch: TaskPatch) -> Option<()> {
        let idx = self
            .tasks
            .iter()
            .position(|t| t.id.as_deref() == Some(id))?;
        if patch.status.as_deref() == Some("deleted") {
            self.tasks.remove(idx);
            return Some(());
        }
        let task = &mut self.tasks[idx];
        if let Some(status) = patch.status {
            task.status = plan_status(&status);
        }
        if let Some(subject) = patch.subject {
            task.content = subject;
        }
        if patch.description.is_some() {
            task.description = patch.description;
        }
        if patch.active_form.is_some() {
            task.active_form = patch.active_form;
        }
        if patch.owner.is_some() {
            task.owner = patch.owner;
        }
        for id in patch.add_blocked_by {
            if task.blocked_by.len() >= PLAN_BLOCKED_CAP {
                break;
            }
            if !task.blocked_by.contains(&id) {
                task.blocked_by.push(id);
            }
        }
        Some(())
    }

    /// A `TaskList` result is the whole list — the one authoritative level-set
    /// on the wire. Status and blockers come from it (they genuinely change,
    /// and both parse unambiguously). Subject/description/active-form/owner
    /// keep the values we tracked from tool INPUTS, which are exact, because
    /// the row's are recovered from free text whose subject may itself end in
    /// a parenthetical. Parsed text fills only gaps we cannot otherwise know —
    /// an id we never saw created, i.e. the resumed-session case.
    /// `false` ⇒ the listing was not trustworthy and the list is unchanged.
    fn resync(&mut self, text: &str) -> bool {
        let mut rebuilt: Vec<PlanEntry> = Vec::new();
        let mut unparsed = 0usize;
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let Some(row) = parse_task_row(line) else {
                unparsed += 1;
                continue;
            };
            let prior = self
                .tasks
                .iter()
                .find(|t| t.id.as_deref() == Some(row.id.as_str()));
            rebuilt.push(PlanEntry {
                content: prior.map_or(row.subject, |p| p.content.clone()),
                status: row.status,
                id: Some(row.id),
                active_form: prior.and_then(|p| p.active_form.clone()),
                description: prior.and_then(|p| p.description.clone()),
                owner: match prior {
                    Some(p) => p.owner.clone(),
                    None => row.owner,
                },
                blocked_by: row.blocked_by,
            });
            if rebuilt.len() >= PLAN_TASKS_CAP {
                break;
            }
        }
        // A resync REPLACES the list, so it may only run on output we fully
        // understood. Any unparsed non-blank line means the format moved (or
        // a subject wrapped): replacing then would silently delete the tasks
        // behind those lines, which is worse than staying stale — and worse
        // than the all-unparsed case ("No tasks found") that also lands here.
        // The next create/update corrects a stale list anyway.
        if unparsed > 0 && !self.tasks.is_empty() {
            return false;
        }
        self.tasks = rebuilt;
        true
    }

    /// The list as the client should see it. `blocked_by` is filtered to
    /// blockers that are still OPEN — the harness does the same in its own
    /// `TaskList` output ("open task IDs"), and a task whose blocker finished
    /// is not blocked. Accumulating `addBlockedBy` without this would pin a
    /// stale "blocked by #1" on a task that is ready to run.
    fn snapshot(&self) -> Vec<PlanEntry> {
        let open: HashSet<&str> = self
            .tasks
            .iter()
            .filter(|t| t.status != PlanStatus::Done)
            .filter_map(|t| t.id.as_deref())
            .collect();
        self.tasks
            .iter()
            .map(|t| {
                let mut entry = t.clone();
                entry.blocked_by.retain(|id| open.contains(id.as_str()));
                entry
            })
            .collect()
    }

    /// Creation order IS id order upstream, so the fallback for an unparseable
    /// create result agrees with what the harness assigned.
    fn next_id(&self) -> String {
        let max = self
            .tasks
            .iter()
            .filter_map(|t| t.id.as_deref()?.parse::<u64>().ok())
            .max()
            .unwrap_or(0);
        (max + 1).to_string()
    }
}

pub(crate) fn plan_status(status: &str) -> PlanStatus {
    match status {
        "in_progress" => PlanStatus::InProgress,
        "completed" => PlanStatus::Done,
        _ => PlanStatus::Todo,
    }
}

/// A wire string worth showing, capped. Whitespace-only counts as ABSENT —
/// the UI branches on presence, and a blank owner chip or detail line is worse
/// than none. (The label keeps its original spacing; only the test trims.)
pub(crate) fn opt_label(value: &Value, max: usize) -> Option<String> {
    value
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(|s| truncate_label(s, max))
}

fn blocker_ids(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|ids| {
            ids.iter()
                .filter_map(|id| id.as_str())
                .filter(|id| !id.is_empty())
                .take(PLAN_BLOCKED_CAP)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// `Task #1 created successfully: Alpha step` → `1` (live-captured wording).
fn parse_created_id(text: &str) -> Option<String> {
    let digits: String = text
        .strip_prefix("Task #")?
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    (!digits.is_empty()).then_some(digits)
}

/// `#3 [pending] Ccc (scout) [blocked by #1, #2]` — the shape claude's
/// `TaskList` prints (live-captured). The two suffixes are stripped from the
/// END and in either order: only their presence is documented, not their
/// order, so nothing here depends on one.
fn parse_task_row(line: &str) -> Option<TaskRow> {
    let (id, rest) = line.trim().strip_prefix('#')?.split_once(' ')?;
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let (status, mut rest) = rest.strip_prefix('[')?.split_once("] ")?;
    let mut owner = None;
    let mut blocked_by = Vec::new();
    // Exactly two suffixes are possible, so two passes settle either order and
    // the loop provably terminates.
    for _ in 0..2 {
        if blocked_by.is_empty() {
            if let Some((head, ids)) = strip_blocked_suffix(rest) {
                rest = head;
                blocked_by = ids;
                continue;
            }
        }
        if owner.is_none() {
            if let Some((head, name)) = strip_owner_suffix(rest) {
                rest = head;
                owner = Some(name);
                continue;
            }
        }
        break;
    }
    Some(TaskRow {
        id: id.to_string(),
        status: plan_status(status),
        subject: truncate_label(rest.trim(), PLAN_LABEL_MAX),
        owner,
        blocked_by,
    })
}

fn strip_blocked_suffix(line: &str) -> Option<(&str, Vec<String>)> {
    let line = line.trim_end();
    let inner = line.strip_suffix(']')?;
    let at = inner.rfind("[blocked by ")?;
    let ids: Vec<String> = inner[at + "[blocked by ".len()..]
        .split(',')
        .filter_map(|id| id.trim().strip_prefix('#'))
        .filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()))
        .take(PLAN_BLOCKED_CAP)
        .map(str::to_string)
        .collect();
    (!ids.is_empty()).then(|| (line[..at].trim_end(), ids))
}

/// ` (scout)` — an owner is a single bare token, so a subject that merely ends
/// in a parenthetical ("Fix parser (v2)") is only misread for a task we never
/// saw created; for tracked tasks the caller keeps its own exact owner.
fn strip_owner_suffix(line: &str) -> Option<(&str, String)> {
    let line = line.trim_end();
    let inner = line.strip_suffix(')')?;
    let at = inner.rfind(" (")?;
    let owner = &inner[at + 2..];
    let bare = !owner.is_empty() && !owner.contains(|c: char| c.is_whitespace() || c == '(');
    bare.then(|| (&line[..at], truncate_label(owner, PLAN_LABEL_MAX)))
}

// The tool-block translators below are `pub(crate)` because the offline
// transcript importer (`transcript.rs`) reuses them verbatim: history imported
// from claude's own transcript must render identically to a live session and
// stay correct as this mapping evolves.
pub(crate) fn tool_kind(name: &str) -> ToolKind {
    match name {
        "Bash" | "BashOutput" | "KillShell" | "PowerShell" => ToolKind::Execute,
        "Read" | "ReadMcpResourceTool" | "ReadMcpResourceDirTool" => ToolKind::Read,
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => ToolKind::Edit,
        "Grep" | "Glob" | "ToolSearch" | "MCPSearch" | "ListMcpResourcesTool" => ToolKind::Search,
        "WebFetch" | "WebSearch" => ToolKind::Fetch,
        // The subagent tool: "Task" through 2.1.206, renamed "Agent" at
        // 2.1.207 (live-verified — the old name stays for older CLIs).
        "Task" | "Agent" => ToolKind::Agent,
        _ => ToolKind::Other,
    }
}

/// Any non-empty text block in a `user` content array.
fn content_has_text(content: &Value) -> bool {
    content.as_array().is_some_and(|blocks| {
        blocks.iter().any(|b| {
            b["type"] == "text" && b["text"].as_str().is_some_and(|t| !t.trim().is_empty())
        })
    })
}

/// Signatures past this are not decoded (live ones are ~1–3 KiB; the cap
/// bounds the scratch allocation for an untrusted frame).
const SIGNATURE_DECODE_MAX: usize = 64 * 1024;

/// Whether a `thinking` block is really NARRATION: the server's summary of
/// the prose the model wrote between tool calls (Opus 5.5+), shipped as a
/// thinking block. It is the assistant talking to the user, not reasoning —
/// the official clients render it as prose. The kind is a tag inside the
/// signature envelope: base64 → protobuf field 2 → field 1 → string field 8
/// (`"narration"` vs `"thinking"`), decoded exactly as the CLI's own
/// classifier does (PROTOCOL.md Pass 31). Fail-closed: anything unparseable
/// is ordinary thinking.
pub(crate) fn signature_is_narration(signature: &str) -> bool {
    if signature.is_empty() || signature.len() > SIGNATURE_DECODE_MAX {
        return false;
    }
    let Some(bytes) = base64_decode(signature) else {
        return false;
    };
    proto_bytes_field(&bytes, 2)
        .and_then(|envelope| proto_bytes_field(envelope, 1))
        .and_then(|header| proto_bytes_field(header, 8))
        == Some(b"narration".as_slice())
}

/// [`signature_is_narration`] for a whole content block (empty narration is
/// ordinary thinking, like the CLI's own renderer treats it).
pub(crate) fn block_is_narration(block: &Value) -> bool {
    block["type"] == "thinking"
        && block["thinking"]
            .as_str()
            .is_some_and(|t| !t.trim().is_empty())
        && block["signature"]
            .as_str()
            .is_some_and(signature_is_narration)
}

/// Standard-alphabet base64 (padding optional). `None` on any foreign byte.
fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() / 4 * 3 + 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for &c in input.trim_end_matches('=').as_bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// A protobuf varint at `pos`: `(value, next position)`.
fn proto_varint(buf: &[u8], mut pos: usize) -> Option<(u64, usize)> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *buf.get(pos)?;
        pos += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some((value, pos));
        }
    }
    None
}

/// The LAST length-delimited occurrence of `field` in a protobuf message, or
/// `None` when the message is malformed anywhere (the CLI's walker rejects a
/// torn envelope outright, so a partial parse never classifies).
fn proto_bytes_field(buf: &[u8], field: u64) -> Option<&[u8]> {
    let mut pos = 0;
    let mut found = None;
    while pos < buf.len() {
        let (key, next) = proto_varint(buf, pos)?;
        pos = next;
        match key & 7 {
            0 => pos = proto_varint(buf, pos)?.1,
            1 => pos = pos.checked_add(8).filter(|&p| p <= buf.len())?,
            2 => {
                let (len, start) = proto_varint(buf, pos)?;
                let end = start
                    .checked_add(usize::try_from(len).ok()?)
                    .filter(|&e| e <= buf.len())?;
                if key >> 3 == field {
                    found = Some(&buf[start..end]);
                }
                pos = end;
            }
            5 => pos = pos.checked_add(4).filter(|&p| p <= buf.len())?,
            _ => return None,
        }
    }
    found
}

/// The `Workflow` tool's title is its script's `meta.name` literal — the
/// official card's title. Read from the head of the script only (a script can
/// be large; the meta block is required to be first), and only a `name` KEY
/// counts — at an identifier boundary and followed by `:` — so `filename:`,
/// `rename:` or a "name" inside a description never become the title.
fn workflow_name(script: &str) -> Option<String> {
    let end = script
        .char_indices()
        .nth(2048)
        .map(|(i, _)| i)
        .unwrap_or(script.len());
    let head = &script[..end];
    let region = &head[head.find("meta")?..];
    let mut from = 0usize;
    while let Some(rel) = region[from..].find("name") {
        let idx = from + rel;
        from = idx + "name".len();
        let bounded = region[..idx]
            .chars()
            .next_back()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '$'));
        if !bounded {
            continue;
        }
        let Some(rest) = region[from..].trim_start().strip_prefix(':') else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(quote) = rest
            .chars()
            .next()
            .filter(|c| matches!(c, '\'' | '"' | '`'))
        else {
            continue;
        };
        let body = &rest[quote.len_utf8()..];
        let Some(close) = body.find(quote) else {
            continue;
        };
        let name = body[..close].trim();
        if !name.is_empty() {
            return Some(name.to_string());
        }
    }
    None
}

/// `mcp__<server>__<tool>` → `tool (server)`: the CLI's MCP tool naming,
/// spelled for humans.
fn mcp_tool_label(name: &str) -> Option<String> {
    let rest = name.strip_prefix("mcp__")?;
    let (server, tool) = rest.split_once("__")?;
    if server.is_empty() || tool.is_empty() {
        return None;
    }
    Some(format!("{tool} ({server})"))
}

/// `93s` → `1m 33s`, `4800s` → `1h 20m 00s`: the one elapsed spelling every
/// driver-built progress and close line shares — the same ladder as the
/// client tray's `shared/time.ts::formatElapsedSeconds`, so one run never
/// shows two spellings across the card and the tray.
/// The subagent's own report out of its Agent tool_result. 2.1.281 wraps it
/// in model-facing scaffolding — a "[Subagent hand-back] … The report
/// follows:" preamble, every report line indented two spaces (a column-zero
/// line ends the report), then `agentId: …` and a `<usage>` block. The row
/// shows the report itself; any other shape passes through untouched.
pub(crate) fn agent_report_text(text: &str) -> String {
    const PREAMBLE: &str = "[Subagent hand-back]";
    const START: &str = "The report follows:\n";
    let Some(at) = text
        .starts_with(PREAMBLE)
        .then(|| text.find(START))
        .flatten()
    else {
        return text.to_string();
    };
    let mut report = String::new();
    for line in text[at + START.len()..].split('\n') {
        let line = match line.strip_prefix("  ") {
            Some(indented) => indented,
            None if line.trim().is_empty() => "",
            None => break,
        };
        report.push_str(line);
        report.push('\n');
    }
    let report = report.trim_end();
    if report.is_empty() {
        text.to_string()
    } else {
        report.to_string()
    }
}

/// "12 tools · 46.8k tokens · 6s" from a task frame's `usage` — the
/// subagent's footprint, as the official client's "Done (…)" line counts it.
fn subagent_stats(usage: &Value) -> Option<String> {
    let parts: Vec<String> = [
        usage["tool_uses"]
            .as_u64()
            .map(|n| format!("{n} tool{}", if n == 1 { "" } else { "s" })),
        usage["total_tokens"].as_u64().map(fmt_tokens),
        usage["duration_ms"]
            .as_u64()
            .filter(|ms| *ms >= 1000)
            .map(|ms| fmt_elapsed_secs(ms / 1000)),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// The whole command a shell tool runs, for the wire's `command` field —
/// the title keeps only its first line's worth.
fn execute_command(name: &str, input: &Value) -> Option<String> {
    match name {
        "Bash" | "PowerShell" => input["command"].as_str().map(clip_command),
        _ => None,
    }
}

pub(crate) fn tool_title(name: &str, input: &Value) -> String {
    // Composed titles first (they don't fit the `name: detail` mould).
    let owned: Option<String> = match name {
        "Workflow" => input["script"]
            .as_str()
            .and_then(workflow_name)
            .map(|n| format!("Workflow: {n}")),
        "ReportFindings" => input["findings"].as_array().map(|f| {
            format!(
                "ReportFindings: {} finding{}",
                f.len(),
                if f.len() == 1 { "" } else { "s" }
            )
        }),
        "SendUserFile" => input["files"].as_array().map(|files| {
            let first = files.first().and_then(|f| f.as_str()).unwrap_or_default();
            match files.len() {
                0 | 1 => format!("SendUserFile: {}", truncate_label(first, 120)),
                n => format!(
                    "SendUserFile: {} (+{} more)",
                    truncate_label(first, 100),
                    n - 1
                ),
            }
        }),
        "SendMessage" => match (input["to"].as_str(), input["message"].as_str()) {
            (Some(to), Some(msg)) => Some(format!(
                "SendMessage → {}: {}",
                truncate_label(to, 40),
                truncate_label(msg, 80)
            )),
            (Some(to), None) => Some(format!("SendMessage → {}", truncate_label(to, 60))),
            _ => None,
        },
        "ScheduleWakeup" => Some(
            match (input["delaySeconds"].as_u64(), input["reason"].as_str()) {
                (Some(s), Some(r)) => format!(
                    "ScheduleWakeup: in {} · {}",
                    fmt_elapsed_secs(s),
                    truncate_label(r, 90)
                ),
                (Some(s), None) => format!("ScheduleWakeup: in {}", fmt_elapsed_secs(s)),
                (None, Some(r)) => format!("ScheduleWakeup: {}", truncate_label(r, 120)),
                _ => "ScheduleWakeup".to_string(),
            },
        ),
        "Sleep" => input["seconds"]
            .as_u64()
            .or(input["duration"].as_u64())
            .map(|s| format!("Sleep: {}", fmt_elapsed_secs(s))),
        "LSP" => match (input["operation"].as_str(), input["filePath"].as_str()) {
            (Some(op), Some(path)) => Some(format!("LSP: {op} {}", truncate_label(path, 100))),
            (Some(op), None) => Some(format!("LSP: {op}")),
            _ => None,
        },
        "Skill" => input["skill"]
            .as_str()
            .map(|skill| match input["args"].as_str() {
                Some(args) if !args.trim().is_empty() => {
                    format!(
                        "Skill: /{} {}",
                        truncate_label(skill, 60),
                        truncate_label(args.trim(), 60)
                    )
                }
                _ => format!("Skill: /{}", truncate_label(skill, 100)),
            }),
        "CronCreate" => match (input["cron"].as_str(), input["prompt"].as_str()) {
            (Some(cron), Some(p)) => {
                Some(format!("CronCreate: {cron} · {}", truncate_label(p, 80)))
            }
            (Some(cron), None) => Some(format!("CronCreate: {cron}")),
            _ => None,
        },
        _ => mcp_tool_label(name).map(|label| {
            let (server, tool) = name
                .strip_prefix("mcp__")
                .and_then(|rest| rest.split_once("__"))
                .unwrap_or_default();
            label + &crate::model::comms_title_suffix(server, tool, input)
        }),
    };
    if let Some(title) = owned {
        return title;
    }
    let detail = match name {
        "Bash" | "PowerShell" => input["command"].as_str(),
        "Read" | "Edit" | "Write" | "MultiEdit" => input["file_path"].as_str(),
        "NotebookEdit" => input["notebook_path"].as_str(),
        "Grep" | "Glob" => input["pattern"].as_str(),
        "WebFetch" => input["url"].as_str(),
        "WebSearch" | "ToolSearch" | "MCPSearch" | "SuggestSkills" => input["query"].as_str(),
        "Task" | "Agent" => input["description"].as_str(),
        // BACKGROUND-lane tools, so still real rows — the todo-list `Task*`
        // tools never reach here (intercepted into the plan panel). Both key
        // off `task_id`, NOT the todo list's `taskId`: titling `TaskStop` with
        // the latter surfaced nothing at all.
        "TaskStop" | "TaskOutput" => input["task_id"].as_str(),
        "Monitor" => input["description"].as_str().or(input["command"].as_str()),
        "SendUserMessage" | "PushNotification" => {
            input["message"].as_str().or(input["text"].as_str())
        }
        "Artifact" => input["title"]
            .as_str()
            .or(input["file_path"].as_str())
            .or(input["action"].as_str()),
        "EnterWorktree" => input["name"].as_str(),
        "TeamCreate" | "TeamDelete" => input["team_name"].as_str(),
        "Config" => input["setting"].as_str(),
        "CronDelete" => input["id"].as_str(),
        "RemoteTrigger" => input["prompt"].as_str().or(input["description"].as_str()),
        "ReadMcpResourceTool" => input["uri"].as_str(),
        "ListMcpResourcesTool" => input["server"].as_str(),
        _ => None,
    };
    match detail {
        Some(detail) => format!("{name}: {}", truncate_label(detail, 120)),
        None => name.to_string(),
    }
}

/// Paths a tool call touches — the card's open-in-a-pane affordance and the
/// inline preview's source. `files` is the `SendUserFile` list (bounded: a
/// card links a handful, not a directory listing).
pub(crate) fn tool_locations(input: &Value) -> Vec<String> {
    let mut out: Vec<String> = ["file_path", "path", "notebook_path", "filePath"]
        .iter()
        .filter_map(|key| input[key].as_str())
        .map(String::from)
        .collect();
    if let Some(files) = input["files"].as_array() {
        out.extend(
            files
                .iter()
                .filter_map(|f| f.as_str())
                .filter(|f| !f.is_empty())
                .take(8)
                .map(String::from),
        );
    }
    out.dedup();
    out
}

/// Strip the CLI's `<local-command-stdout>` / `<local-command-stderr>`
/// wrappers off a slash command's output (both may be present; stderr is
/// appended after stdout).
fn local_command_text(raw: &str) -> String {
    let mut parts = Vec::new();
    for tag in ["local-command-stdout", "local-command-stderr"] {
        let open = format!("<{tag}>");
        let close = format!("</{tag}>");
        let mut rest = raw;
        while let Some(start) = rest.find(&open) {
            let body = &rest[start + open.len()..];
            let end = body.find(&close).unwrap_or(body.len());
            let text = body[..end].trim();
            if !text.is_empty() {
                parts.push(text.to_string());
            }
            rest = &body[end..];
        }
    }
    if parts.is_empty() && !raw.contains("<local-command-") {
        return raw.trim().to_string();
    }
    parts.join("\n")
}

/// Edit-family inputs carry the change itself — surface it as diff content
/// without waiting for the (uninformative) tool result.
pub(crate) fn edit_diff_content(name: &str, input: &Value) -> Option<ToolContent> {
    let path = input["file_path"].as_str()?.to_string();
    match name {
        "Write" => {
            let (new_text, truncated) = cap_diff(input["content"].as_str()?);
            Some(ToolContent::Diff {
                path,
                old_text: None,
                new_text,
                truncated,
            })
        }
        "Edit" => {
            let (new_text, truncated) = cap_diff(input["new_string"].as_str()?);
            let (old_text, old_truncated) = cap_diff(input["old_string"].as_str()?);
            Some(ToolContent::Diff {
                path,
                old_text: Some(old_text),
                new_text,
                truncated: truncated || old_truncated,
            })
        }
        "MultiEdit" => {
            let edits = input["edits"].as_array()?;
            // A MultiEdit can carry an unbounded number of edits, each up to the
            // per-file cap — enforce the per-turn diff budget so one tool call
            // can't produce a tens-of-megabytes event.
            let mut diffs: Vec<ToolContent> = Vec::new();
            let mut used = 0usize;
            for e in edits {
                let (Some(new_str), Some(old_str)) =
                    (e["new_string"].as_str(), e["old_string"].as_str())
                else {
                    continue;
                };
                if used + new_str.len() + old_str.len() > DIFF_TURN_BUDGET && !diffs.is_empty() {
                    // Mark the batch as truncated via the last kept diff.
                    if let Some(ToolContent::Diff { truncated, .. }) = diffs.last_mut() {
                        *truncated = true;
                    }
                    break;
                }
                let (new_text, truncated) = cap_diff(new_str);
                let (old_text, old_truncated) = cap_diff(old_str);
                used += new_text.len() + old_text.len();
                diffs.push(ToolContent::Diff {
                    path: path.clone(),
                    old_text: Some(old_text),
                    new_text,
                    truncated: truncated || old_truncated,
                });
            }
            if diffs.is_empty() {
                None
            } else {
                Some(ToolContent::Batch { diffs })
            }
        }
        _ => None,
    }
}

fn cap_diff(text: &str) -> (String, bool) {
    if text.len() <= DIFF_FILE_BUDGET {
        (text.to_string(), false)
    } else {
        cap_head_tail(text, DIFF_FILE_BUDGET, 0)
    }
}

pub(crate) fn tool_result_text(block: &Value) -> String {
    match &block["content"] {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        // Absent content (`content` omitted → Null) is empty output, not the
        // literal string "null"; other structured values stringify as-is.
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// The shared preview capper (model.rs) — the verbatim input is kept
/// separately for the allow-response echo.
use crate::model::cap_preview;

#[cfg(test)]
pub(crate) mod tests {
    #[test]
    fn startup_hooks_wait_for_every_hook_and_bound_native_ids() {
        let mut hooks = super::StartupHooks::default();
        let start =
            |id: &str| serde_json::json!({"type":"system","subtype":"hook_started","hook_id":id});
        let done =
            |id: &str| serde_json::json!({"type":"system","subtype":"hook_response","hook_id":id});
        assert_eq!(hooks.observe(&start("a")), Some("Running startup hooks…"));
        assert_eq!(hooks.observe(&start("b")), None);
        assert_eq!(hooks.observe(&start("a")), None);
        assert_eq!(hooks.observe(&done("unknown")), None);
        assert_eq!(hooks.observe(&done("a")), None);
        assert_eq!(
            hooks.observe(&done("b")),
            Some("Loading agent settings and tools…")
        );
        assert_eq!(hooks.observe(&done("b")), None);
        assert_eq!(hooks.observe(&start(&"a".repeat(513))), None);
        for id in 0..200 {
            hooks.observe(&start(&id.to_string()));
        }
        assert_eq!(hooks.pending.len(), 128);
    }

    use super::*;

    #[test]
    fn rate_limit_event_carries_both_plan_windows() {
        // Live 2.1.300 frame: the chip names the weekly window, and every
        // request carries both windows alongside.
        let mut m = mapper();
        let step = m.on_frame(&json!({
            "type": "rate_limit_event",
            "rate_limit_info": {
                "status": "allowed_warning", "resetsAt": 1792551600u64,
                "rateLimitType": "seven_day", "utilization": 0.56,
                "overageStatus": "rejected", "isUsingOverage": false,
                "unifiedWindows": {
                    "five_hour": { "utilization": 0.2, "resetsAt": 1792110000u64 },
                    "seven_day": { "utilization": 0.56, "resetsAt": 1792551600u64 },
                },
            },
        }));
        match &step.events[..] {
            [AgentEvent::RateLimit {
                utilization,
                label,
                limit_reached,
                windows,
                ..
            }] => {
                assert!((utilization - 56.0).abs() < 0.01);
                assert_eq!(label.as_deref(), Some("weekly limit"));
                assert!(!limit_reached);
                assert_eq!(windows.len(), 2);
                assert_eq!(windows[0].label, "session limit");
                assert!((windows[0].utilization - 20.0).abs() < 0.01);
                assert_eq!(windows[0].resets_at.as_deref(), Some("1792110000"));
                assert_eq!(windows[1].label, "weekly limit");
            }
            other => panic!("expected one RateLimit, got {other:?}"),
        }
    }

    #[test]
    fn usage_windows_label_like_the_chip_and_never_repeat() {
        let windows = usage_windows(&json!({ "rate_limits": {
            "five_hour": { "utilization": 42.0, "resets_at": "2026-10-15T20:00:00Z" },
            "seven_day": { "utilization": 57.0, "resets_at": null },
            "seven_day_opus": { "utilization": 12.0 },
            "extra_usage": { "utilization": 0, "is_enabled": false },
            "model_scoped": [
                { "display_name": "Opus", "utilization": 12.0 },
                { "display_name": "Fable 5", "utilization": 3.0 },
            ],
        }}));
        let labels: Vec<_> = windows.iter().map(|w| w.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "session limit",
                "weekly limit",
                "weekly Opus limit",
                "weekly Fable 5 limit"
            ]
        );
        assert_eq!(
            windows[0].resets_at.as_deref(),
            Some("2026-10-15T20:00:00Z")
        );
    }

    fn mapper() -> ClaudeMapper {
        ClaudeMapper::new(
            Some("native-1".into()),
            None,
            &json!({ "commands": [{ "name": "compact", "description": "Compact history" }] }),
        )
    }

    #[test]
    fn mcp_form_validates_preserves_types_and_settles_once() {
        let mut m = mapper();
        let frame = json!({"type":"control_request","request_id":"form-1","request":{"subtype":"elicitation","mcp_server_name":"fixture","mode":"form","message":"Configure","requested_schema":{"type":"object","required":["n"],"properties":{"n":{"type":"integer","minimum":0}}}}});
        let step = m.on_frame(&frame);
        assert!(matches!(
            &step.events[0],
            AgentEvent::ElicitationRequest { .. }
        ));
        let invalid = m.on_command(AgentCommand::Elicitation {
            request_id: "form-1".into(),
            action: ElicitationAction::Accept,
            content: json!({"n":"0"}),
        });
        assert!(invalid.outbound.is_empty());
        assert!(!m.pending_elicitations.is_empty());
        let valid = m.on_command(AgentCommand::Elicitation {
            request_id: "form-1".into(),
            action: ElicitationAction::Accept,
            content: json!({"n":0}),
        });
        assert_eq!(
            valid.outbound[0]["response"]["response"]["content"],
            json!({"n":0})
        );
        assert!(m.pending_elicitations.is_empty());
        assert!(!serde_json::to_string(&valid.events)
            .unwrap()
            .contains("content"));
        let stale = m.on_command(AgentCommand::Elicitation {
            request_id: "form-1".into(),
            action: ElicitationAction::Accept,
            content: json!({"n":1}),
        });
        assert!(stale.outbound.is_empty());
        m.on_frame(&frame);
        let cancelled = m.on_frame(&json!({"type":"control_cancel_request","request_id":"form-1"}));
        assert!(
            matches!(&cancelled.events[0], AgentEvent::ElicitationResolved { action, .. } if action == "cancel")
        );
        for action in [ElicitationAction::Cancel, ElicitationAction::Decline] {
            m.on_frame(&frame);
            let reply = m.on_command(AgentCommand::Elicitation {
                request_id: "form-1".into(),
                action,
                content: Value::Null,
            });
            assert_eq!(
                reply.outbound[0]["response"]["response"]["action"],
                action.as_str()
            );
        }
        m.on_frame(&frame);
        assert!(m.drain_pending().iter().any(
            |e| matches!(e, AgentEvent::ElicitationResolved { action, .. } if action == "expired")
        ));
    }

    #[test]
    fn advertised_modes_include_full_access_and_chat_args_allow_it() {
        let modes = claude_modes();
        assert!(
            modes
                .iter()
                .any(|mode| mode.id == "bypassPermissions" && mode.label == NO_PROMPT_MODE_LABEL),
            "chat sessions allow switching into bypassPermissions under the consistent Full access label"
        );
        let args = chat_args(None, None);
        assert!(
            args.iter()
                .any(|a| a == "--allow-dangerously-skip-permissions"),
            "chat_args must unlock bypassPermissions without enabling it by default: {args:?}"
        );
        assert!(
            !args.iter().any(|a| a == "--dangerously-skip-permissions"),
            "chat_args must never enable bypassPermissions at startup"
        );
    }

    #[test]
    fn slash_catalog_is_bounded_at_construction() {
        let mut commands: Vec<Value> = (0..=crate::model::SLASH_COMMANDS_CAP)
            .map(|i| {
                json!({
                    "name": format!("command-{i}"),
                    "description": "x".repeat(SLASH_DESCRIPTION_MAX * 2),
                })
            })
            .collect();
        commands.insert(
            1,
            json!({ "name": "COMMAND-0", "description": "duplicate" }),
        );
        let mapper = ClaudeMapper::new(None, None, &json!({ "commands": commands }));

        assert_eq!(
            mapper.slash_commands.len(),
            crate::model::SLASH_COMMANDS_CAP
        );
        assert_eq!(
            mapper
                .slash_commands
                .iter()
                .filter(|command| command.name.eq_ignore_ascii_case("command-0"))
                .count(),
            1
        );
        assert!(mapper
            .slash_commands
            .iter()
            .all(|command| command.description.len() <= SLASH_DESCRIPTION_MAX));
    }

    #[test]
    fn send_echo_carries_saved_image_paths_but_the_cli_gets_only_pixels() {
        let mut m = mapper();
        let step = m.on_command(AgentCommand::Send {
            blocks: vec![
                ContentBlock::Text {
                    text: "look".into(),
                },
                ContentBlock::Image {
                    media_type: "image/png".into(),
                    data: "QUJD".into(),
                    path: Some("/uploads/s-1/image-ab12cd34.png".into()),
                },
                // A save that failed: counted, not listed.
                ContentBlock::Image {
                    media_type: "image/png".into(),
                    data: "REVG".into(),
                    path: None,
                },
            ],
        });
        match &step.events[0] {
            AgentEvent::UserMessage {
                attachments,
                attachment_paths,
                ..
            } => {
                assert_eq!(*attachments, 2);
                assert_eq!(
                    attachment_paths,
                    &vec!["/uploads/s-1/image-ab12cd34.png".to_string()]
                );
            }
            other => panic!("expected UserMessage, got {other:?}"),
        }
        let content = &step.outbound[0]["message"]["content"];
        assert_eq!(content[1]["type"], "image");
        assert_eq!(content[1]["source"]["data"], "QUJD");
        assert!(
            content[1].get("path").is_none() && content[1]["source"].get("path").is_none(),
            "the saved copy is display metadata, never agent input"
        );
    }

    #[test]
    fn send_command_emits_user_message_checkpoint_and_turn_start() {
        let mut m = mapper();
        let step = m.on_command(AgentCommand::Send {
            blocks: vec![ContentBlock::Text {
                text: "hello".into(),
            }],
        });
        match &step.events[0] {
            AgentEvent::UserMessage {
                text,
                attachments,
                attachment_paths: _,
                id,
                queued,
                after_turn: _,
                origin: _,
            } => {
                assert_eq!(text, "hello");
                assert_eq!(*attachments, 0);
                assert!(id.is_some(), "sends carry a delivery id");
                assert!(!queued, "a fresh-turn send is not queued");
            }
            other => panic!("expected UserMessage, got {other:?}"),
        }
        let uuid = match &step.events[1] {
            AgentEvent::Checkpoint {
                user_message_id,
                preceding_uuid,
            } => {
                assert!(preceding_uuid.is_none(), "nothing precedes the first send");
                user_message_id.clone()
            }
            other => panic!("expected Checkpoint, got {other:?}"),
        };
        assert!(matches!(step.events[2], AgentEvent::TurnStarted { .. }));
        // Outbound: the uuid-stamped user frame + the one-shot title request.
        assert_eq!(step.outbound[0]["type"], "user");
        assert_eq!(step.outbound[0]["uuid"], json!(uuid));
        assert_eq!(
            step.outbound[1]["request"]["subtype"],
            "generate_session_title"
        );
        assert_eq!(step.outbound[1]["request"]["description"], "hello");

        // A mid-turn send is queued by the CLI: no second TurnStarted until
        // the running turn's result lands.
        let step = m.on_command(AgentCommand::Send {
            blocks: vec![ContentBlock::Text {
                text: "and this".into(),
            }],
        });
        assert!(
            !step
                .events
                .iter()
                .any(|e| matches!(e, AgentEvent::TurnStarted { .. })),
            "mid-turn send must not open a turn"
        );
        let queued_id = match &step.events[0] {
            AgentEvent::UserMessage { id, queued, .. } => {
                assert!(queued, "a mid-turn send echoes queued");
                id.clone().unwrap()
            }
            other => panic!("expected UserMessage, got {other:?}"),
        };
        assert!(
            !step
                .events
                .iter()
                .any(|e| matches!(e, AgentEvent::Checkpoint { .. })),
            "a waiting message's rewind boundary lands when it is delivered"
        );
        let step = m.on_frame(&json!({
            "type": "result", "is_error": false,
            "usage": { "output_tokens": 1 }, "duration_ms": 10,
        }));
        // Delivered as the next turn's opener: its boundary, anchored after
        // the finished turn, lands right before `sent`.
        let checkpoint = step
            .events
            .iter()
            .position(|e| {
                matches!(e, AgentEvent::Checkpoint { user_message_id, preceding_uuid }
                    if *user_message_id == queued_id
                        && preceding_uuid.as_deref() == Some(uuid.as_str()))
            })
            .expect("checkpoint at delivery");
        assert!(matches!(
            &step.events[checkpoint + 1],
            AgentEvent::UserMessageUpdate { id, state: UserMessageState::Sent } if *id == queued_id
        ));
        // The result resolves the queued message `sent` but opens NO turn: the
        // boundary is LAZY (a synthetic TurnStarted here per queued message was
        // the "stuck running" bug, since the CLI coalesces rapid queued sends).
        assert!(
            !step
                .events
                .iter()
                .any(|e| matches!(e, AgentEvent::TurnStarted { .. })),
            "queued pop must NOT eagerly open a turn: {:?}",
            step.events
        );
        assert!(
            step.events.iter().any(|e| matches!(
                e,
                AgentEvent::UserMessageUpdate {
                    id,
                    state: UserMessageState::Sent,
                } if *id == queued_id
            )),
            "the dequeued message resolves sent at that boundary: {:?}",
            step.events
        );
        // The turn opens only when the queued message's first real frame
        // streams (ensure_turn) — then it is t2.
        let step = m.on_frame(&json!({
            "type": "stream_event",
            "event": { "type": "content_block_delta",
                       "delta": { "type": "text_delta", "text": "hi" } },
        }));
        assert!(
            step.events
                .iter()
                .any(|e| matches!(e, AgentEvent::TurnStarted { turn_id } if turn_id == "t2")),
            "the queued turn opens lazily on its first real frame: {:?}",
            step.events
        );
    }

    /// All MessageChunk text for `turn` (empty filter = every turn), joined.
    fn message_text(steps: &[DriverStep], turn: &str) -> String {
        steps
            .iter()
            .flat_map(|s| &s.events)
            .filter_map(|e| match e {
                AgentEvent::MessageChunk { turn_id, text }
                    if turn.is_empty() || turn_id == turn =>
                {
                    Some(text.as_str())
                }
                _ => None,
            })
            .collect()
    }

    fn block_start(kind: &str) -> Value {
        json!({ "type": "stream_event",
                "event": { "type": "content_block_start",
                           "content_block": { "type": kind } } })
    }

    fn text_delta(text: &str) -> Value {
        json!({ "type": "stream_event",
                "event": { "type": "content_block_delta",
                           "delta": { "type": "text_delta", "text": text } } })
    }

    fn result_frame() -> Value {
        json!({ "type": "result", "is_error": false,
                "usage": { "output_tokens": 1 }, "duration_ms": 10 })
    }

    /// Prose arriving as TWO text content blocks (interleaved thinking splits
    /// messages constantly): the paragraph break lives in the BLOCK BOUNDARY,
    /// so the driver re-inserts it — without this, a second block opening
    /// with "#### Heading" glues to the first block's final sentence and the
    /// client renders the marks as literal mid-paragraph text.
    #[test]
    fn text_block_boundary_restores_paragraph_break() {
        let mut m = mapper();
        let mut steps = Vec::new();
        for frame in [
            block_start("text"),
            text_delta("the allelic loss."),
            block_start("text"),
            text_delta("#### Aim 2"),
            result_frame(),
        ] {
            steps.push(m.on_frame(&frame));
        }
        assert_eq!(message_text(&steps, ""), "the allelic loss.\n\n#### Aim 2");
    }

    /// The non-streamed fallback (a complete `assistant` frame that never
    /// streamed deltas) owes the same boundary break between its text blocks.
    #[test]
    fn unstreamed_assistant_text_blocks_keep_their_break() {
        let mut m = mapper();
        let mut steps = Vec::new();
        steps.push(m.on_frame(&json!({
            "type": "assistant",
            "message": { "id": "m-unstreamed", "content": [
                { "type": "text", "text": "prose." },
                { "type": "text", "text": "#### Heading" },
            ] },
        })));
        steps.push(m.on_frame(&result_frame()));
        assert_eq!(message_text(&steps, ""), "prose.\n\n#### Heading");
    }

    /// The COMMON path: an idle send opens the next turn itself (send path,
    /// not ensure_turn). Its first block must not inherit a boundary from the
    /// previous turn's prose — the flag-based first cut leaked a spurious
    /// leading "\n\n" onto every reply after the first.
    #[test]
    fn send_opened_turns_never_lead_with_a_break() {
        let mut m = mapper();
        let mut steps = Vec::new();
        for frame in [block_start("text"), text_delta("first"), result_frame()] {
            steps.push(m.on_frame(&frame));
        }
        m.on_command(AgentCommand::Send {
            blocks: vec![ContentBlock::Text {
                text: "again".into(),
            }],
        });
        for frame in [block_start("text"), text_delta("second"), result_frame()] {
            steps.push(m.on_frame(&frame));
        }
        assert_eq!(message_text(&steps, "t1"), "first");
        assert_eq!(message_text(&steps, "t2"), "second");
    }

    /// The lazy queued-flush path: a block start arrives BEFORE any delta
    /// opens the next turn. The old eager separator was buffered under the
    /// CLOSED turn's id and flushed as a phantom whitespace-only chunk (an
    /// empty agent bubble in the transcript).
    #[test]
    fn lazy_turn_open_never_emits_a_phantom_chunk() {
        let mut m = mapper();
        let mut steps = Vec::new();
        for frame in [
            block_start("text"),
            text_delta("first"),
            result_frame(),
            block_start("text"),
            text_delta("second"),
            result_frame(),
        ] {
            steps.push(m.on_frame(&frame));
        }
        for e in steps.iter().flat_map(|s| &s.events) {
            if let AgentEvent::MessageChunk { turn_id, text } = e {
                assert!(
                    !text.trim().is_empty(),
                    "whitespace-only chunk on {turn_id}: {text:?}"
                );
            }
        }
        assert_eq!(message_text(&steps, "t2"), "second");
    }

    /// An empty text block between two real ones collapses into ONE break,
    /// and a trailing block start with no text leaves no dangling separator
    /// (the break is materialized by text, never committed eagerly).
    #[test]
    fn empty_blocks_neither_double_nor_dangle_breaks() {
        let mut m = mapper();
        let mut steps = Vec::new();
        for frame in [
            block_start("text"),
            text_delta("hello"),
            block_start("text"), // empty block: no delta follows
            block_start("text"),
            text_delta("world"),
            block_start("text"), // trailing empty block
            result_frame(),
        ] {
            steps.push(m.on_frame(&frame));
        }
        assert_eq!(message_text(&steps, ""), "hello\n\nworld");
    }

    /// Two mid-turn sends: the CLI's native queue is FIFO, so each finished
    /// turn resolves the OLDEST queued id and opens the next boundary.
    /// Queued sends are HELD, then flushed together the moment the running
    /// turn's result lands: every held id resolves `sent` in that one step and
    /// each is written to the CLI right then. No per-result FIFO guessing (the
    /// off-by-one that could strand a middle message), no result-count vs
    /// message-count race — a single result flushes the whole held batch.
    /// A mapper whose CLI keeps its own queue (2.1.283's `msg_lifecycle_v1`)
    /// with a turn running.
    fn native_mapper_mid_turn() -> ClaudeMapper {
        let mut m = mapper();
        m.on_command(AgentCommand::Send {
            blocks: vec![ContentBlock::Text { text: "A".into() }],
        });
        m.on_frame(&json!({
            "type": "system", "subtype": "init", "session_id": "native-1",
            "capabilities": ["interrupt_receipt_v1", "msg_lifecycle_v1"],
        }));
        assert_eq!(m.native_queue, Some(true));
        m
    }

    fn lifecycle(id: &str, state: &str) -> Value {
        json!({ "type": "command_lifecycle", "command_uuid": id, "state": state })
    }

    fn send_text(m: &mut ClaudeMapper, text: &str, after_turn: bool) -> (String, DriverStep) {
        let blocks = vec![ContentBlock::Text { text: text.into() }];
        let step = m.on_command(if after_turn {
            AgentCommand::SendAfterTurn { blocks }
        } else {
            AgentCommand::Send { blocks }
        });
        let AgentEvent::UserMessage { id: Some(id), .. } = &step.events[0] else {
            panic!("expected UserMessage, got {:?}", step.events);
        };
        (id.clone(), step)
    }

    /// Live 2.1.283: a message written mid-turn waits in the CLI's queue and
    /// is read at the agent's next step — `command_lifecycle started` right
    /// after a tool round — inside the SAME turn.
    #[test]
    fn native_queue_reads_a_mid_turn_send_at_the_next_step() {
        let mut m = native_mapper_mid_turn();
        let (b, step) = send_text(&mut m, "B", false);
        match &step.events[0] {
            AgentEvent::UserMessage {
                queued, after_turn, ..
            } => assert!(*queued && !*after_turn),
            other => panic!("expected UserMessage, got {other:?}"),
        }
        assert!(
            !step
                .events
                .iter()
                .any(|e| matches!(e, AgentEvent::Checkpoint { .. })),
            "no rewind boundary for a message that may join the turn"
        );
        // Written straight to the CLI, for its next step.
        assert_eq!(step.outbound[0]["type"], "user");
        assert_eq!(step.outbound[0]["uuid"], json!(b));
        assert_eq!(step.outbound[0]["priority"], "next");
        assert!(m.queued_sends.is_empty());

        // `queued` is the CLI taking it; nothing resolves yet.
        assert!(m.on_frame(&lifecycle(&b, "queued")).events.is_empty());
        // `started` mid-turn: read, folded into the running turn — `sent`,
        // with no rewind boundary and no new turn.
        let step = m.on_frame(&lifecycle(&b, "started"));
        assert_eq!(
            step.events,
            vec![AgentEvent::UserMessageUpdate {
                id: b.clone(),
                state: UserMessageState::Sent,
            }]
        );
        assert!(m.awaiting_read.is_empty());
        // Its later `completed` (and a `cancelled` after an interrupt) are
        // for a message already read: ignored.
        assert!(m.on_frame(&lifecycle(&b, "completed")).events.is_empty());
        assert!(m.on_frame(&lifecycle(&b, "cancelled")).events.is_empty());
    }

    /// Several messages waiting when the turn ends start together as the
    /// next turn (live: one `started` each, back to back, before any output):
    /// each is `sent` and a rewind boundary anchored after the finished turn,
    /// and the turn itself still opens lazily.
    #[test]
    fn native_queue_messages_waiting_at_turn_end_open_the_next_turn() {
        let mut m = native_mapper_mid_turn();
        m.on_frame(&json!({
            "type": "assistant", "uuid": "asst-1",
            "message": { "content": [{ "type": "text", "text": "done" }] },
        }));
        let (b, _) = send_text(&mut m, "B", true);
        let (c, step) = send_text(&mut m, "C", true);
        assert_eq!(step.outbound[0]["priority"], "later");
        assert!(matches!(
            &step.events[0],
            AgentEvent::UserMessage {
                after_turn: true,
                ..
            }
        ));
        m.on_frame(&json!({
            "type": "result", "is_error": false,
            "usage": { "output_tokens": 1 }, "duration_ms": 10,
        }));
        let step = m.on_frame(&lifecycle(&b, "started"));
        assert_eq!(
            step.events,
            vec![
                AgentEvent::Checkpoint {
                    user_message_id: b.clone(),
                    preceding_uuid: Some("asst-1".into()),
                },
                AgentEvent::UserMessageUpdate {
                    id: b.clone(),
                    state: UserMessageState::Sent,
                },
            ]
        );
        let step = m.on_frame(&lifecycle(&c, "started"));
        assert!(matches!(
            &step.events[0],
            AgentEvent::Checkpoint { user_message_id, preceding_uuid }
                if *user_message_id == c && preceding_uuid.as_deref() == Some(b.as_str())
        ));
        assert!(
            !step
                .events
                .iter()
                .any(|e| matches!(e, AgentEvent::TurnStarted { .. })),
            "the turn opens on its first real frame"
        );
        // A send in the gap before the CLI starts that turn waits too.
        let mut m = native_mapper_mid_turn();
        let (d, _) = send_text(&mut m, "D", false);
        m.on_frame(&json!({
            "type": "result", "is_error": false,
            "usage": { "output_tokens": 1 }, "duration_ms": 10,
        }));
        let (_, step) = send_text(&mut m, "E", false);
        assert!(matches!(
            &step.events[0],
            AgentEvent::UserMessage { queued: true, .. }
        ));
        assert_eq!(step.outbound[0]["priority"], "next");
        assert_eq!(m.awaiting_read.len(), 2, "{d} and E wait together");
    }

    /// ✕ on a message in the CLI's queue withdraws it there. The CLI's
    /// `cancelled` frame and the request's `{cancelled:true}` both say so;
    /// whichever lands first resolves it, once.
    #[test]
    fn native_queue_cancel_withdraws_from_the_cli_queue() {
        let mut m = native_mapper_mid_turn();
        let (b, _) = send_text(&mut m, "B", false);
        let step = m.on_command(AgentCommand::CancelQueued { id: b.clone() });
        assert!(step.events.is_empty(), "resolved by the CLI's answer");
        assert_eq!(
            step.outbound[0]["request"]["subtype"],
            "cancel_async_message"
        );
        assert_eq!(step.outbound[0]["request"]["message_uuid"], json!(b));
        let ctl = step.outbound[0]["request_id"].as_str().unwrap().to_string();
        let step = m.on_frame(&lifecycle(&b, "cancelled"));
        assert_eq!(
            step.events,
            vec![AgentEvent::UserMessageUpdate {
                id: b.clone(),
                state: UserMessageState::Cancelled,
            }]
        );
        let step = m.on_frame(&json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": ctl,
                          "response": { "cancelled": true } },
        }));
        assert!(step.events.is_empty(), "already resolved");

        // Too late (the agent already took it): `{cancelled:false}` changes
        // nothing, and its `started` resolves it `sent`.
        let (c, _) = send_text(&mut m, "C", false);
        let step = m.on_command(AgentCommand::CancelQueued { id: c.clone() });
        let ctl = step.outbound[0]["request_id"].as_str().unwrap().to_string();
        let step = m.on_frame(&json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": ctl,
                          "response": { "cancelled": false } },
        }));
        assert!(step.events.is_empty());
        let step = m.on_frame(&lifecycle(&c, "started"));
        assert!(matches!(
            &step.events[..],
            [AgentEvent::UserMessageUpdate {
                state: UserMessageState::Sent,
                ..
            }]
        ));
    }

    /// Live 2.1.318 (Pass 59): ✕ on a message sent right after a model
    /// change answers `cancelled: false` while the CLI still holds it behind
    /// the model check; once that ends, the message queues and runs anyway.
    /// Its `queued` frame sends the cancel again, which withdraws it.
    #[test]
    fn a_held_message_is_cancelled_once_it_queues() {
        let mut m = native_mapper_mid_turn();
        let (b, _) = send_text(&mut m, "B", false);
        let step = m.on_command(AgentCommand::CancelQueued { id: b.clone() });
        let ctl = step.outbound[0]["request_id"].as_str().unwrap().to_string();
        let step = m.on_frame(&json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": ctl,
                          "response": { "cancelled": false } },
        }));
        assert!(step.events.is_empty() && step.outbound.is_empty());
        let step = m.on_frame(&lifecycle(&b, "queued"));
        assert!(step.events.is_empty());
        assert_eq!(
            step.outbound[0]["request"],
            json!({ "subtype": "cancel_async_message", "message_uuid": b })
        );
        let retry = step.outbound[0]["request_id"].as_str().unwrap().to_string();
        let step = m.on_frame(&lifecycle(&b, "cancelled"));
        assert_eq!(
            step.events,
            vec![AgentEvent::UserMessageUpdate {
                id: b.clone(),
                state: UserMessageState::Cancelled,
            }]
        );
        let step = m.on_frame(&json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": retry,
                          "response": { "cancelled": true } },
        }));
        assert!(step.events.is_empty(), "already resolved");
        assert!(m.held_cancels.is_empty());

        // Only once: a second `queued` (a Stop putting it back) after the
        // retry sends nothing more.
        let (c, _) = send_text(&mut m, "C", false);
        let step = m.on_command(AgentCommand::CancelQueued { id: c.clone() });
        let ctl = step.outbound[0]["request_id"].as_str().unwrap().to_string();
        m.on_frame(&json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": ctl,
                          "response": { "cancelled": false } },
        }));
        assert_eq!(m.on_frame(&lifecycle(&c, "queued")).outbound.len(), 1);
        assert!(m.on_frame(&lifecycle(&c, "queued")).outbound.is_empty());
    }

    /// 2.1.317 `system/session_writes_lost`: one Notice naming what the CLI
    /// could not save, and why.
    #[test]
    fn lost_session_writes_become_one_notice() {
        let mut m = native_mapper_mid_turn();
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "session_writes_lost",
            "error_code": "EDQUOT", "lost": ["transcript", "global_config"],
            "transcript_session_ids": ["native-1"],
        }));
        assert_eq!(
            step.events,
            vec![AgentEvent::Notice {
                text: "Claude couldn't save this conversation or ~/.claude.json: \
                       the disk quota is used up. Reopening it may miss the latest turns."
                    .into(),
            }]
        );
        let notice = |frame: Value| match &m_notice(frame)[..] {
            [AgentEvent::Notice { text }] => Some(text.clone()),
            _ => None,
        };
        assert_eq!(
            notice(json!({ "error_code": "ENOSPC", "lost": ["global_config"] })).as_deref(),
            Some("Claude couldn't save ~/.claude.json: the disk is full.")
        );
        assert_eq!(
            notice(json!({ "error_code": "EIO", "lost": ["memory"] })).as_deref(),
            Some("Claude couldn't save some of its files: EIO.")
        );
        assert_eq!(notice(json!({ "error_code": "ENOSPC", "lost": [] })), None);
    }

    fn m_notice(mut frame: Value) -> Vec<AgentEvent> {
        frame["type"] = json!("system");
        frame["subtype"] = json!("session_writes_lost");
        native_mapper_mid_turn().on_frame(&frame).events
    }

    /// Live 2.1.289: a plain interrupt killed a running background agent for
    /// good (SendMessage: "was stopped by the user and won't be resumed");
    /// `interrupt {send_now, message_uuid}` stopped the turn and left it
    /// running. The watchdog waits for the `stopped` receipt.
    #[test]
    fn send_now_spares_background_agents_on_a_capable_cli() {
        let mut m = native_mapper_mid_turn();
        m.on_frame(&json!({
            "type": "system", "subtype": "init", "session_id": "native-1",
            "capabilities": ["msg_lifecycle_v1", "interrupt_send_now_v1"],
        }));
        let (b, _) = send_text(&mut m, "B", false);
        let step = m.on_command(AgentCommand::SendNow { id: b.clone() });
        assert_eq!(
            step.outbound[0]["request"],
            json!({ "subtype": "interrupt", "send_now": true, "message_uuid": b })
        );
        assert!(m.interrupt_requested);
        assert!(m.interrupt_grace.is_none(), "the turn may keep running");
        let ctl = step.outbound[0]["request_id"].clone();
        m.on_frame(&json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": ctl,
                "response": { "still_queued": [b], "send_now": "stopped" } },
        }));
        assert!(m.interrupt_grace.is_some(), "a promised result is watched");
        // The Stop button stays the CLI's Stop.
        let step = m.on_command(AgentCommand::Interrupt);
        assert_eq!(
            step.outbound[0]["request"],
            json!({ "subtype": "interrupt" })
        );
    }

    /// A mid-turn mapper on a 2.1.310 CLI (`interrupt_requeue_taken_v1`).
    fn requeue_mapper_mid_turn() -> (ClaudeMapper, String) {
        let mut m = mapper();
        m.on_frame(&json!({
            "type": "system", "subtype": "init", "session_id": "native-1",
            "capabilities": ["interrupt_receipt_v1", "msg_lifecycle_v1",
                "interrupt_send_now_v1", "interrupt_requeue_taken_v1"],
        }));
        let (a, _) = send_text(&mut m, "A", false);
        (m, a)
    }

    fn sent(step: &DriverStep, id: &str) -> bool {
        step.events.iter().any(|e| {
            matches!(e, AgentEvent::UserMessageUpdate { id: i, state: UserMessageState::Sent }
                if i == id)
        })
    }

    /// Live 2.1.310: B waited while A's `sleep 6` ran and was taken at the
    /// step after it; a Stop sent the instant B started crossed that intake.
    /// The CLI put B back (`queued` again, then the receipt's `put_back`),
    /// stopped A's turn and ran B as a turn of its own. B never shows as read
    /// with the stopped turn: it stays queued until it opens its own.
    #[test]
    fn a_stop_that_crosses_a_just_taken_message_puts_it_back() {
        let (mut m, a) = requeue_mapper_mid_turn();
        let (b, step) = send_text(&mut m, "B", false);
        let frame = step.outbound.iter().find(|f| f["type"] == "user").unwrap();
        assert_eq!(frame["priority"], "next");
        assert_eq!(frame["requeue_if_interrupted_within_ms"], 2000);

        assert!(
            m.on_frame(&lifecycle(&b, "started")).events.is_empty(),
            "not yet read"
        );
        let step = m.on_command(AgentCommand::Interrupt);
        assert_eq!(
            step.outbound[0]["request"],
            json!({ "subtype": "interrupt", "for_user_message_uuids": [a, b] })
        );
        let ctl = step.outbound[0]["request_id"].clone();
        let mut seen = Vec::new();
        for frame in [
            json!({"type": "system", "subtype": "status", "status": "requesting",
                "user_message_uuids": [a, b]}),
            lifecycle(&b, "queued"),
            json!({"type": "control_response", "response": {"subtype": "success",
                "request_id": ctl, "response": {"still_queued": [b], "put_back": [b],
                "turn": "stopped"}}}),
            json!({"type": "user", "uuid": "u-int", "parent_tool_use_id": null,
                "message": {"role": "user", "content": [
                    {"type": "text", "text": "[Request interrupted by user]"}]}}),
            json!({"type": "result", "subtype": "error_during_execution", "is_error": true,
                "user_message_uuids": [a], "terminal_reason": "aborted_streaming"}),
            lifecycle(&a, "cancelled"),
        ] {
            seen.extend(m.on_frame(&frame).events);
        }
        assert!(
            !seen
                .iter()
                .any(|e| matches!(e, AgentEvent::UserMessageUpdate { id, .. } if *id == b)),
            "{seen:?}"
        );
        assert!(seen.iter().any(|e| matches!(
            e,
            AgentEvent::TurnAborted {
                interrupted: true,
                ..
            }
        )));
        // Its own turn: read at once (the CLI puts a message back only once),
        // as the rewind boundary that turn opens.
        let step = m.on_frame(&lifecycle(&b, "started"));
        assert!(sent(&step, &b));
        assert!(step.events.iter().any(|e| matches!(e,
            AgentEvent::Checkpoint { user_message_id, .. } if *user_message_id == b)));
    }

    /// A taken message reads as read the moment the model's reply begins (or
    /// the window passes), before anything that reply says.
    #[test]
    fn a_taken_message_reads_as_read_once_it_can_no_longer_be_put_back() {
        let (mut m, _a) = requeue_mapper_mid_turn();
        let (b, _) = send_text(&mut m, "B", false);
        m.on_frame(&lifecycle(&b, "started"));
        let step = m.on_frame(&json!({"type": "stream_event",
            "event": {"type": "message_start", "message": {"id": "msg-2"}}}));
        assert!(sent(&step, &b));

        let (c, _) = send_text(&mut m, "C", false);
        m.on_frame(&lifecycle(&c, "started"));
        assert!(m.tick().events.is_empty(), "inside the window");
        m.taken.as_mut().unwrap().deadline = std::time::Instant::now();
        assert!(sent(&m.tick(), &c));

        // A Stop whose receipt left it with the stopped turn: read then.
        let (d, _) = send_text(&mut m, "D", false);
        m.on_frame(&lifecycle(&d, "started"));
        let ctl = m.on_command(AgentCommand::Interrupt).outbound[0]["request_id"].clone();
        let step = m.on_frame(&json!({"type": "control_response", "response": {
            "subtype": "success", "request_id": ctl,
            "response": {"still_queued": [], "turn": "stopped"}}}));
        assert!(sent(&step, &d));
    }

    /// #355: Send now pressed on the message the CLI is taking in right now
    /// (held `Taken`, its bubble still waiting) names the next one still
    /// queued; the CLI's send-now acts on everything waiting either way.
    /// Nothing else waiting: it is being read, so nothing is sent.
    #[test]
    fn send_now_on_a_taken_message_names_the_next_one_waiting() {
        let (mut m, _a) = requeue_mapper_mid_turn();
        let (b, _) = send_text(&mut m, "B", false);
        let (c, _) = send_text(&mut m, "C", false);
        m.on_frame(&lifecycle(&b, "started"));
        assert!(m.taken.as_ref().is_some_and(|t| t.id == b));
        let step = m.on_command(AgentCommand::SendNow { id: b.clone() });
        assert_eq!(
            step.outbound[0]["request"],
            json!({ "subtype": "interrupt", "send_now": true, "message_uuid": c })
        );

        let (mut m, _a) = requeue_mapper_mid_turn();
        let (b, _) = send_text(&mut m, "B", false);
        m.on_frame(&lifecycle(&b, "started"));
        let step = m.on_command(AgentCommand::SendNow { id: b });
        assert!(step.outbound.is_empty(), "{:?}", step.outbound);
    }

    /// Live 2.1.310: a Stop naming a turn that already ended answered
    /// `{still_queued: [], turn: "spared"}` and the next turn ran on. Nothing
    /// was stopped, so the watchdog must not abort that turn.
    #[test]
    fn a_stop_for_a_turn_that_already_ended_stops_nothing() {
        let (mut m, a) = requeue_mapper_mid_turn();
        let step = m.on_command(AgentCommand::Interrupt);
        assert_eq!(
            step.outbound[0]["request"]["for_user_message_uuids"],
            json!([a])
        );
        assert!(m.interrupt_grace.is_some());
        let ctl = step.outbound[0]["request_id"].clone();
        m.on_frame(
            &json!({"type": "control_response", "response": {"subtype": "success",
            "request_id": ctl, "response": {"still_queued": [], "turn": "spared"}}}),
        );
        assert!(m.interrupt_grace.is_none());
        assert!(!m.interrupt_requested);
    }

    /// A turn the CLI opens by itself (a wakeup, a job) is, to the CLI, part
    /// of the last client message's turn ("the latest one dequeued for a
    /// client's message, with every turn started since"): a Stop there names
    /// that message, which stops it, and still spares a next turn of ours if
    /// it lands late.
    #[test]
    fn a_stop_in_a_self_opened_turn_names_the_last_client_turn() {
        let (mut m, a) = requeue_mapper_mid_turn();
        m.on_frame(&result_frame());
        assert!(!m.turn_active);
        m.on_frame(&lifecycle("cli-wake-1", "started"));
        m.on_frame(&text_frame("msg-w", "claude-sonnet-5-5", "tick"));
        assert!(m.turn_active);
        let step = m.on_command(AgentCommand::Interrupt);
        assert_eq!(
            step.outbound[0]["request"]["for_user_message_uuids"],
            json!([a])
        );
    }

    /// An older CLI: no field on the frame, a plain Stop, read at `started`.
    #[test]
    fn a_cli_without_requeue_keeps_the_plain_frames() {
        let mut m = native_mapper_mid_turn();
        let (b, step) = send_text(&mut m, "B", false);
        let frame = step.outbound.iter().find(|f| f["type"] == "user").unwrap();
        assert!(frame.get("requeue_if_interrupted_within_ms").is_none());
        assert!(sent(&m.on_frame(&lifecycle(&b, "started")), &b));
        let step = m.on_command(AgentCommand::Interrupt);
        assert_eq!(
            step.outbound[0]["request"],
            json!({ "subtype": "interrupt" })
        );
    }

    /// The ✕ on a taken message asks the CLI: `cancelled: false` means the
    /// turn has it, so it reads as read.
    #[test]
    fn cancelling_a_taken_message_asks_the_cli() {
        let (mut m, _a) = requeue_mapper_mid_turn();
        let (b, _) = send_text(&mut m, "B", false);
        m.on_frame(&lifecycle(&b, "started"));
        let step = m.on_command(AgentCommand::CancelQueued { id: b.clone() });
        assert_eq!(
            step.outbound[0]["request"]["subtype"],
            "cancel_async_message"
        );
        assert!(step.events.is_empty(), "no tombstone while the CLI decides");
        let ctl = step.outbound[0]["request_id"].clone();
        let step = m.on_frame(&json!({"type": "control_response", "response": {
            "subtype": "success", "request_id": ctl, "response": {"cancelled": false}}}));
        assert!(sent(&step, &b));
    }

    /// The turn a send-now aborts takes its foreground agents with it, not a
    /// backgrounded one the CLI still lists: that row must not read "stopped".
    #[test]
    fn an_aborted_turn_leaves_a_listed_background_agent_row_alone() {
        let mut m = native_mapper_mid_turn();
        for (id, backgrounded) in [("tk-bg", true), ("tk-fg", false)] {
            m.on_frame(&json!({
                "type": "system", "subtype": "task_started", "task_type": "local_agent",
                "task_id": id, "description": id, "is_backgrounded": backgrounded,
            }));
        }
        m.on_frame(&json!({
            "type": "system", "subtype": "background_tasks_changed",
            "tasks": [{ "task_id": "tk-bg", "task_type": "local_agent", "description": "tk-bg" }],
        }));
        m.on_frame(&json!({
            "type": "stream_event",
            "event": { "type": "content_block_delta", "index": 0,
                "delta": { "type": "text_delta", "text": "working" } },
        }));
        m.interrupt_requested = true;
        let step = m.on_frame(&json!({ "type": "result", "is_error": true }));
        let closed: Vec<&str> = step
            .events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::ToolCallUpdate { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(closed, ["task:tk-fg"]);
    }

    /// A send-now that found nothing waiting did nothing: a later genuine
    /// error must not read as the user's stop.
    #[test]
    fn send_now_that_finds_nothing_waiting_leaves_no_interrupt_behind() {
        let mut m = native_mapper_mid_turn();
        m.on_frame(&json!({
            "type": "system", "subtype": "init", "session_id": "native-1",
            "capabilities": ["msg_lifecycle_v1", "interrupt_send_now_v1"],
        }));
        let (b, _) = send_text(&mut m, "B", false);
        let step = m.on_command(AgentCommand::SendNow { id: b });
        let ctl = step.outbound[0]["request_id"].clone();
        m.on_frame(&json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": ctl,
                "response": { "still_queued": [], "send_now": "nothing_waiting" } },
        }));
        assert!(!m.interrupt_requested);
        assert!(m.interrupt_grace.is_none());
    }

    /// A Stop pressed while a send-now is in flight stays the user's stop,
    /// whatever the send-now's receipt says; a refused send-now on its own
    /// leaves no flag behind.
    #[test]
    fn a_send_now_receipt_never_clears_a_stop_in_flight() {
        let capable = || {
            let mut m = native_mapper_mid_turn();
            m.on_frame(&json!({
                "type": "system", "subtype": "init", "session_id": "native-1",
                "capabilities": ["msg_lifecycle_v1", "interrupt_send_now_v1"],
            }));
            let (b, _) = send_text(&mut m, "B", false);
            let step = m.on_command(AgentCommand::SendNow { id: b });
            let ctl = step.outbound[0]["request_id"].clone();
            (m, ctl)
        };
        let nothing_waiting = |ctl: &Value| {
            json!({
                "type": "control_response",
                "response": { "subtype": "success", "request_id": ctl,
                    "response": { "still_queued": [], "send_now": "nothing_waiting" } },
            })
        };
        let refused = |ctl: &Value| {
            json!({
                "type": "control_response",
                "response": { "subtype": "error", "request_id": ctl, "error": "no" },
            })
        };

        let (mut m, ctl) = capable();
        m.on_command(AgentCommand::Interrupt);
        m.on_frame(&nothing_waiting(&ctl));
        assert!(m.interrupt_requested, "the Stop's abort is the user's");

        let (mut m, ctl) = capable();
        m.on_command(AgentCommand::Interrupt);
        m.on_frame(&refused(&ctl));
        assert!(m.interrupt_requested);

        let (mut m, ctl) = capable();
        m.on_frame(&refused(&ctl));
        assert!(!m.interrupt_requested, "a refused send-now stopped nothing");
    }

    /// Send now ends the running turn; the CLI then runs what is still in its
    /// queue (live: interrupt → `still_queued` → `started`). Nothing to do
    /// for a message already read.
    #[test]
    fn native_queue_send_now_interrupts_the_turn() {
        let mut m = native_mapper_mid_turn();
        let (b, _) = send_text(&mut m, "B", false);
        let step = m.on_command(AgentCommand::SendNow { id: b.clone() });
        assert_eq!(step.outbound[0]["request"]["subtype"], "interrupt");
        assert!(m.interrupt_requested);
        m.on_frame(&lifecycle(&b, "started"));
        let step = m.on_command(AgentCommand::SendNow { id: b });
        assert!(step.outbound.is_empty() && step.events.is_empty());
    }

    /// A send made before the first `system/init` could say which kind of
    /// CLI this is is held; an init that advertises the queue hands it over.
    /// A CLI without the capability keeps the held fallback.
    #[test]
    fn held_sends_hand_over_when_init_advertises_the_queue() {
        let mut m = mapper();
        m.on_command(AgentCommand::Send {
            blocks: vec![ContentBlock::Text { text: "A".into() }],
        });
        let (b, step) = send_text(&mut m, "B", true);
        assert!(step.outbound.is_empty(), "held until the CLI says");
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "init", "session_id": "native-1",
            "capabilities": ["msg_lifecycle_v1"],
        }));
        let frame = step
            .outbound
            .iter()
            .find(|f| f["type"] == "user")
            .expect("handed to the CLI's queue");
        assert_eq!(frame["uuid"], json!(b));
        assert_eq!(frame["priority"], "later");
        assert!(m.queued_sends.is_empty());
        assert_eq!(m.awaiting_read, VecDeque::from([b]));

        let mut m = mapper();
        m.on_command(AgentCommand::Send {
            blocks: vec![ContentBlock::Text { text: "A".into() }],
        });
        m.on_frame(&json!({ "type": "system", "subtype": "init", "session_id": "old" }));
        assert_eq!(m.native_queue, Some(false));
        let (_, step) = send_text(&mut m, "B", false);
        assert!(
            step.outbound.is_empty(),
            "an old CLI gets the held fallback"
        );
        assert_eq!(m.queued_sends.len(), 1);
    }

    /// A `cancelled` the user did not ask for (the CLI sweeping its queue)
    /// is not a pull-back: the message reads "not delivered", never vanishes.
    #[test]
    fn native_queue_unrequested_cancel_is_not_delivered() {
        let mut m = native_mapper_mid_turn();
        let (b, _) = send_text(&mut m, "B", false);
        assert!(matches!(
            &m.on_frame(&lifecycle(&b, "cancelled")).events[..],
            [AgentEvent::UserMessageUpdate {
                state: UserMessageState::Dropped,
                ..
            }]
        ));
    }

    /// Between a waiting message's `started` (it opens the next turn) and
    /// that turn's first frame, a new send waits too — it neither opens a
    /// turn of its own nor claims delivery. A `result` listing a message whose
    /// `started` never came resolves it.
    #[test]
    fn native_queue_turn_opening_gap_and_result_backstop() {
        let mut m = native_mapper_mid_turn();
        let (b, _) = send_text(&mut m, "B", true);
        m.on_frame(&json!({
            "type": "result", "is_error": false,
            "usage": { "output_tokens": 1 }, "duration_ms": 10,
        }));
        m.on_frame(&lifecycle(&b, "started"));
        let (c, step) = send_text(&mut m, "C", false);
        assert!(matches!(
            &step.events[0],
            AgentEvent::UserMessage { queued: true, .. }
        ));
        assert!(
            !step
                .events
                .iter()
                .any(|e| matches!(e, AgentEvent::TurnStarted { .. })),
            "no turn of its own"
        );
        assert_eq!(step.outbound[0]["priority"], "next");
        // B's turn streams, then ends listing C as consumed with no `started`.
        m.on_frame(&json!({
            "type": "stream_event",
            "event": { "type": "content_block_delta",
                       "delta": { "type": "text_delta", "text": "ok" } },
        }));
        let step = m.on_frame(&json!({
            "type": "result", "is_error": false,
            "usage": { "output_tokens": 1 }, "duration_ms": 10,
            "user_message_uuids": [b, c],
        }));
        let sent = step
            .events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    AgentEvent::UserMessageUpdate { id, state: UserMessageState::Sent } if *id == c
                )
            })
            .expect("the backstop resolves C");
        let ended = step
            .events
            .iter()
            .position(|e| matches!(e, AgentEvent::TurnCompleted { .. }))
            .expect("the turn ends");
        assert!(sent < ended, "read inside the turn, so before its end");
        assert!(m.awaiting_read.is_empty());
        // Idle again: a send opens a fresh turn.
        let (_, step) = send_text(&mut m, "D", false);
        assert!(matches!(
            &step.events[0],
            AgentEvent::UserMessage { queued: false, .. }
        ));
    }

    /// Send now in the gap before a starting turn's first frame interrupts
    /// that turn; the CLI then runs what is still queued.
    #[test]
    fn native_queue_send_now_reaches_a_starting_turn() {
        let mut m = native_mapper_mid_turn();
        let (b, _) = send_text(&mut m, "B", true);
        m.on_frame(&json!({
            "type": "result", "is_error": false,
            "usage": { "output_tokens": 1 }, "duration_ms": 10,
        }));
        m.on_frame(&lifecycle(&b, "started"));
        let (c, _) = send_text(&mut m, "C", false);
        let step = m.on_command(AgentCommand::SendNow { id: c });
        assert_eq!(step.outbound[0]["request"]["subtype"], "interrupt");
    }

    /// The process died with messages in its queue: they were never read.
    #[test]
    fn native_queue_drops_unread_messages_at_teardown() {
        let mut m = native_mapper_mid_turn();
        let (b, _) = send_text(&mut m, "B", false);
        let events = m.drain_pending();
        assert!(events.iter().any(|e| matches!(
            e,
            AgentEvent::UserMessageUpdate { id, state: UserMessageState::Dropped } if *id == b
        )));
        // A discarded/refused one never reaches the agent either.
        let mut m = native_mapper_mid_turn();
        let (c, _) = send_text(&mut m, "C", false);
        assert!(matches!(
            &m.on_frame(&lifecycle(&c, "discarded")).events[..],
            [AgentEvent::UserMessageUpdate {
                state: UserMessageState::Dropped,
                ..
            }]
        ));
    }

    #[test]
    fn queued_sends_flush_together_on_turn_end() {
        let mut m = mapper();
        m.on_command(AgentCommand::Send {
            blocks: vec![ContentBlock::Text { text: "run".into() }],
        });
        let queued_id = |step: &DriverStep| match &step.events[0] {
            AgentEvent::UserMessage {
                id, queued: true, ..
            } => id.clone().unwrap(),
            other => panic!("expected queued UserMessage, got {other:?}"),
        };
        let second = queued_id(&m.on_command(AgentCommand::Send {
            blocks: vec![ContentBlock::Text {
                text: "then this".into(),
            }],
        }));
        let third = queued_id(&m.on_command(AgentCommand::Send {
            blocks: vec![ContentBlock::Text {
                text: "and this".into(),
            }],
        }));
        // Held, not dumped: nothing reached the CLI while the turn ran.
        assert_eq!(m.queued_sends.len(), 2, "both sends are held, not written");

        let result = json!({
            "type": "result", "is_error": false,
            "usage": { "output_tokens": 1 }, "duration_ms": 10,
        });
        let step = m.on_frame(&result);
        // BOTH held messages resolve sent on the single turn-end result…
        for id in [&second, &third] {
            assert!(
                step.events.iter().any(|e| matches!(
                    e,
                    AgentEvent::UserMessageUpdate { id: got, state: UserMessageState::Sent } if got == id
                )),
                "every held send flushes sent on the turn's result: {:?}",
                step.events
            );
        }
        // …and each is written to the CLI at that flush (a `user` frame per id).
        let flushed: Vec<&str> = step
            .outbound
            .iter()
            .filter(|o| o["type"] == "user")
            .filter_map(|o| o["uuid"].as_str())
            .collect();
        assert_eq!(
            flushed,
            vec![second.as_str(), third.as_str()],
            "both held sends are written to the CLI, in order: {:?}",
            step.outbound
        );
        assert!(m.queued_sends.is_empty(), "the held queue drained");

        // Queue drained: the next turn's result opens no phantom boundary and
        // resolves nothing.
        let step = m.on_frame(&result);
        assert!(
            !step
                .events
                .iter()
                .any(|e| matches!(e, AgentEvent::TurnStarted { .. }))
                && !step
                    .events
                    .iter()
                    .any(|e| matches!(e, AgentEvent::UserMessageUpdate { .. })),
            "no phantom turn or resolution after the queue drains: {:?}",
            step.events
        );
    }

    /// The flush stages its batch until the write is confirmed shipped: if the
    /// child wedges/dies right after its result, `deliver`'s stdin write fails
    /// and the `sent` events never leave — so the teardown MUST drop the staged
    /// batch, not strand it "queued" forever. And once a later frame confirms
    /// the ship, the teardown drops nothing.
    #[test]
    fn a_flush_whose_write_never_ships_is_dropped_on_teardown() {
        let result = json!({
            "type": "result", "is_error": false,
            "usage": { "output_tokens": 1 }, "duration_ms": 10,
        });

        // Write-failure path: flush, then NO confirming frame → teardown drops.
        let mut m = mapper();
        m.on_command(AgentCommand::Send {
            blocks: vec![ContentBlock::Text { text: "run".into() }],
        });
        let queued = match &m
            .on_command(AgentCommand::Send {
                blocks: vec![ContentBlock::Text {
                    text: "held".into(),
                }],
            })
            .events[0]
        {
            AgentEvent::UserMessage { id, .. } => id.clone().unwrap(),
            other => panic!("expected UserMessage, got {other:?}"),
        };
        // Turn ends: on_result stages the batch (write + sent are in the step,
        // but `deliver` performs the write AFTER — it can still fail).
        let step = m.on_frame(&result);
        assert!(
            step.events.iter().any(|e| matches!(
                e,
                AgentEvent::UserMessageUpdate { id, state: UserMessageState::Sent } if *id == queued
            )),
            "the flush built a sent event: {:?}",
            step.events
        );
        assert_eq!(m.flushing, vec![queued.clone()], "the batch is staged");
        // The write failed (child gone): no frame ever confirms it, and teardown
        // drops the staged id rather than leaving it stranded "queued".
        let drained = m.drain_pending();
        assert!(
            drained.iter().any(|e| matches!(
                e,
                AgentEvent::UserMessageUpdate { id, state: UserMessageState::Dropped } if *id == queued
            )),
            "the un-shipped flush drops on teardown: {drained:?}"
        );

        // Ship-confirmed path: a later frame clears the stage, so teardown drops
        // nothing (the message already resolved sent).
        let mut m = mapper();
        m.on_command(AgentCommand::Send {
            blocks: vec![ContentBlock::Text { text: "run".into() }],
        });
        m.on_command(AgentCommand::Send {
            blocks: vec![ContentBlock::Text {
                text: "held".into(),
            }],
        });
        m.on_frame(&result); // flush stages the batch
        assert!(!m.flushing.is_empty(), "staged after the flush");
        // The CLI responds — a subsequent frame proves the write shipped.
        m.on_frame(&json!({
            "type": "stream_event",
            "event": { "type": "content_block_delta",
                       "delta": { "type": "text_delta", "text": "hi" } },
        }));
        assert!(m.flushing.is_empty(), "a confirming frame clears the stage");
        assert!(
            m.drain_pending()
                .iter()
                .all(|e| !matches!(e, AgentEvent::UserMessageUpdate { .. })),
            "a shipped flush is not re-dropped on teardown"
        );
    }

    /// A user interrupt aborts ONLY the running turn: the abort carries the
    /// structural `interrupted` flag, and the held queue SURVIVES — it flushes
    /// (written + `sent`) right after the abort, so a stop never un-delivers
    /// the user's queued messages (maintainer decision 2026-07-11).
    #[test]
    fn interrupt_marks_abort_user_initiated_and_preserves_queue() {
        let mut m = mapper();
        m.on_command(AgentCommand::Send {
            blocks: vec![ContentBlock::Text { text: "run".into() }],
        });
        let step = m.on_command(AgentCommand::Send {
            blocks: vec![ContentBlock::Text {
                text: "queued".into(),
            }],
        });
        let queued = match &step.events[0] {
            AgentEvent::UserMessage {
                id, queued: true, ..
            } => id.clone().unwrap(),
            other => panic!("expected queued UserMessage, got {other:?}"),
        };

        let step = m.on_command(AgentCommand::Interrupt);
        assert_eq!(step.outbound[0]["request"]["subtype"], "interrupt");

        // The CLI ends the turn with an is_error result; its `result` string
        // is free text (often absent) — the flag, not the string, classifies.
        let step = m.on_frame(&json!({ "type": "result", "is_error": true }));
        assert!(
            step.events.iter().any(|e| matches!(
                e,
                AgentEvent::TurnAborted { interrupted: true, reason, .. } if reason == "interrupted"
            )),
            "a user stop is structurally marked: {:?}",
            step.events
        );
        // The held message survives the stop: it flushes to the CLI and
        // resolves `sent` in the same step — never `dropped`.
        assert!(
            step.events.iter().any(|e| matches!(
                e,
                AgentEvent::UserMessageUpdate { id, state: UserMessageState::Sent } if *id == queued
            )),
            "the queued send still delivers after the stop: {:?}",
            step.events
        );
        assert!(
            step.outbound
                .iter()
                .any(|o| o["type"] == "user" && o["uuid"] == json!(queued.as_str())),
            "the held send is written to the CLI at the abort flush: {:?}",
            step.outbound
        );
        // The abort precedes the flush in the step, so the delivered bubble
        // lands AFTER the aborted turn in the transcript.
        let abort_pos = step
            .events
            .iter()
            .position(|e| matches!(e, AgentEvent::TurnAborted { .. }))
            .unwrap();
        let sent_pos = step
            .events
            .iter()
            .position(|e| matches!(e, AgentEvent::UserMessageUpdate { .. }))
            .unwrap();
        assert!(abort_pos < sent_pos, "abort first, then the flush");

        // The flushed message's turn streams; then the flag is consumed: a
        // later genuine failure of that turn stays a failure.
        m.on_frame(&json!({
            "type": "stream_event",
            "event": { "type": "content_block_delta",
                       "delta": { "type": "text_delta", "text": "ok" } },
        }));
        let step = m.on_frame(&json!({ "type": "result", "is_error": true }));
        assert!(
            step.events.iter().any(|e| matches!(
                e,
                AgentEvent::TurnAborted { interrupted: false, reason, .. } if reason == "turn failed"
            )),
            "the next failure is not mislabeled a stop: {:?}",
            step.events
        );
    }

    /// An interrupt raced past the turn end (benign on the CLI) must not
    /// relabel the NEXT turn's outcome: the flag clears at every result and
    /// at every fresh-turn open.
    #[test]
    fn stale_interrupt_never_relabels_the_next_turn() {
        let mut m = mapper();
        m.on_command(AgentCommand::Send {
            blocks: vec![ContentBlock::Text { text: "run".into() }],
        });
        m.on_command(AgentCommand::Interrupt);
        // The turn completed normally before the interrupt reached the CLI.
        m.on_frame(&json!({
            "type": "result", "is_error": false,
            "usage": { "output_tokens": 1 }, "duration_ms": 10,
        }));
        m.on_command(AgentCommand::Send {
            blocks: vec![ContentBlock::Text {
                text: "next".into(),
            }],
        });
        let step = m.on_frame(&json!({ "type": "result", "is_error": true }));
        assert!(
            step.events.iter().any(|e| matches!(
                e,
                AgentEvent::TurnAborted {
                    interrupted: false,
                    ..
                }
            )),
            "stale interrupt cleared at the result boundary: {:?}",
            step.events
        );
    }

    fn lifecycle_init() -> Value {
        json!({ "type": "system", "subtype": "init", "session_id": "native-1",
            "capabilities": ["msg_lifecycle_v1"] })
    }

    /// The `result` a resumed 2.1.337 writes for closing a background shell
    /// the previous process left unfinished (captured live, Pass 71): no API
    /// call, no message uuids, and its own word for what it was.
    fn own_turn_result() -> Value {
        json!({ "type": "result", "subtype": "success", "is_error": false,
            "num_turns": 0, "duration_ms": 1103, "duration_api_ms": 0,
            "stop_reason": null, "total_cost_usd": 0, "result": "", "result_index": 0,
            "origin": { "kind": "task-notification" }, "usage": { "iterations": [] } })
    }

    fn turn_marks(events: &[AgentEvent]) -> Vec<String> {
        events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::TurnStarted { turn_id } => Some(format!("start {turn_id}")),
                AgentEvent::TurnCompleted { turn_id, .. } => Some(format!("done {turn_id}")),
                AgentEvent::TurnAborted { turn_id, .. } => Some(format!("aborted {turn_id}")),
                _ => None,
            })
            .collect()
    }

    /// A resume that left a background shell unfinished (live 2.1.337): the
    /// CLI closes the shell at startup and writes a `result` for that. A
    /// message sent before that result is read only after it, so the result
    /// lands before the message's `started`, and it can outrun its `queued`
    /// too. It is not the message's turn: the turn the send opened stays
    /// open and takes the answer, instead of ending empty and leaving the
    /// answer in a turn nobody sent.
    #[test]
    fn a_result_before_the_sent_message_is_read_does_not_end_its_turn() {
        for queued_first in [true, false] {
            let mut m = mapper();
            let (ours, step) = send_text(&mut m, "which file did I ask for?", false);
            let mut events = step.events;
            let mut frames = vec![lifecycle_init(), own_turn_result()];
            frames.insert(if queued_first { 1 } else { 2 }, lifecycle(&ours, "queued"));
            frames.extend([
                lifecycle(&ours, "started"),
                lifecycle_init(),
                text_frame("msg-1", "claude-sonnet-5-5", "notes.md"),
            ]);
            for frame in frames {
                events.extend(m.on_frame(&frame).events);
            }
            assert_eq!(turn_marks(&events), ["start t1"], "{events:?}");
            assert!(m.turn_active, "the message's turn is still running");

            let mut answered = result_frame();
            answered["user_message_uuids"] = json!([ours]);
            events.extend(m.on_frame(&answered).events);
            events.extend(m.on_frame(&lifecycle(&ours, "completed")).events);
            assert_eq!(turn_marks(&events), ["start t1", "done t1"], "{events:?}");
            assert!(!m.turn_active);
        }
    }

    /// A result that does not say it is the CLI's own holds the turn open
    /// only while the CLI has said the message waits (`queued`, no
    /// `started`). One that names the message (a `started` frame that never
    /// came), or one with neither sign, ends the turn as before.
    #[test]
    fn a_result_ends_the_turn_unless_it_is_known_to_be_the_clis_own() {
        let mut m = mapper();
        m.on_frame(&lifecycle_init());
        send_text(&mut m, "one", false);
        let step = m.on_frame(&result_frame());
        assert_eq!(turn_marks(&step.events), ["done t1"], "no sign at all");

        let (ours, _) = send_text(&mut m, "two", false);
        m.on_frame(&lifecycle(&ours, "queued"));
        let mut named = result_frame();
        named["user_message_uuids"] = json!([ours]);
        let step = m.on_frame(&named);
        assert_eq!(turn_marks(&step.events), ["done t2"], "the result names it");

        let (ours, _) = send_text(&mut m, "three", false);
        m.on_frame(&lifecycle(&ours, "queued"));
        let step = m.on_frame(&result_frame());
        assert!(turn_marks(&step.events).is_empty(), "it still waits");
        m.on_frame(&lifecycle(&ours, "started"));
        let step = m.on_frame(&result_frame());
        assert_eq!(
            turn_marks(&step.events),
            ["done t3"],
            "read: the next is its own"
        );

        // A CLI that reports no lifecycle never says a message waits, but
        // its own word for a result still counts.
        let mut old = mapper();
        old.on_frame(&json!({ "type": "system", "subtype": "init", "session_id": "native-1" }));
        send_text(&mut old, "four", false);
        assert!(turn_marks(&old.on_frame(&own_turn_result()).events).is_empty());
        let step = old.on_frame(&result_frame());
        assert_eq!(turn_marks(&step.events), ["done t1"]);
        let (ours, _) = send_text(&mut old, "five", false);
        old.on_frame(&lifecycle(&ours, "queued"));
        let step = old.on_frame(&result_frame());
        assert_eq!(turn_marks(&step.events), ["done t2"]);
    }

    /// The CLI dropping the waiting message after its own turn's result was
    /// set aside ends the turn the send opened: nothing else would.
    #[test]
    fn a_waiting_opener_the_cli_drops_ends_its_turn() {
        let mut m = mapper();
        m.on_frame(&lifecycle_init());
        let (ours, _) = send_text(&mut m, "hi", false);
        m.on_frame(&lifecycle(&ours, "queued"));
        assert!(turn_marks(&m.on_frame(&own_turn_result()).events).is_empty());
        let step = m.on_frame(&lifecycle(&ours, "discarded"));
        assert_eq!(
            turn_marks(&step.events),
            ["aborted t1"],
            "{:?}",
            step.events
        );
        assert!(!m.turn_active);

        // Dropped while the CLI's own turn still runs: that turn's result
        // ends it.
        let (ours, _) = send_text(&mut m, "again", false);
        m.on_frame(&lifecycle(&ours, "queued"));
        assert!(m.on_frame(&lifecycle(&ours, "cancelled")).events.is_empty());
        let step = m.on_frame(&own_turn_result());
        assert_eq!(turn_marks(&step.events), ["done t2"]);
    }

    /// The `was_active` guard: a result can arrive with NO turn open — e.g. the
    /// CLI answered a flushed message with an empty response, so `ensure_turn`
    /// never fired. The held queue still flushes on that result, but a bare
    /// (turn-less) result must NOT emit a phantom TurnCompleted/TurnAborted —
    /// that stray turn-end was the "stuck running" symptom.
    #[test]
    fn bare_result_with_no_open_turn_emits_no_phantom_turn_end() {
        let mut m = mapper();
        assert!(!m.turn_active, "no turn is open");
        // Seed a held send directly (as if queued behind a turn that then ended
        // without ever opening a boundary of its own).
        m.queued_sends.push_back(("qid".into(), json!([]), false));

        let step = m.on_frame(&json!({
            "type": "result", "is_error": false,
            "usage": { "output_tokens": 1 }, "duration_ms": 10,
        }));
        assert!(
            !step
                .events
                .iter()
                .any(|e| matches!(e, AgentEvent::TurnCompleted { .. })),
            "a bare result opens no phantom TurnCompleted: {:?}",
            step.events
        );
        assert!(
            step.events.iter().any(|e| matches!(
                e,
                AgentEvent::UserMessageUpdate { id, state: UserMessageState::Sent } if id == "qid"
            )),
            "the held id still flushes sent, guard or not: {:?}",
            step.events
        );

        // Same for an is_error bare result: no phantom abort — and the held
        // queue STILL flushes (an error ends only the turn, never the queue).
        m.queued_sends.push_back(("qid2".into(), json!([]), false));
        let step = m.on_frame(&json!({ "type": "result", "is_error": true }));
        assert!(
            !step
                .events
                .iter()
                .any(|e| matches!(e, AgentEvent::TurnAborted { .. })),
            "a bare is_error result opens no phantom TurnAborted: {:?}",
            step.events
        );
        assert!(
            step.events.iter().any(|e| matches!(
                e,
                AgentEvent::UserMessageUpdate { id, state: UserMessageState::Sent } if id == "qid2"
            )),
            "the held id still flushes sent, error or not: {:?}",
            step.events
        );
    }

    /// The interrupt watchdog: when the CLI never answers an interrupt with a
    /// result (a no-op interrupt, or a wedged turn), the grace expires and the
    /// driver synthesizes the abort so the user escapes a stuck-running state.
    #[test]
    fn interrupt_watchdog_aborts_a_hung_turn_after_the_grace() {
        let mut m = mapper();
        // A running turn with a queued message behind it.
        m.on_command(AgentCommand::Send {
            blocks: vec![ContentBlock::Text { text: "go".into() }],
        });
        let queued = match &m
            .on_command(AgentCommand::Send {
                blocks: vec![ContentBlock::Text {
                    text: "queued".into(),
                }],
            })
            .events[0]
        {
            AgentEvent::UserMessage { id, .. } => id.clone().unwrap(),
            other => panic!("expected UserMessage, got {other:?}"),
        };

        // Interrupt: the CLI (fake) never answers with a result. Ticks below
        // the grace do nothing…
        let step = m.on_command(AgentCommand::Interrupt);
        assert_eq!(step.outbound[0]["request"]["subtype"], "interrupt");
        for _ in 0..(INTERRUPT_GRACE_TICKS - 1) {
            let step = m.tick();
            assert!(step.events.is_empty(), "no abort before the grace expires");
        }
        assert!(m.turn_active, "still running until the grace fires");

        // …the expiring tick synthesizes the abort — and, like every turn end,
        // flushes the held queue (best-effort write; `sent`). A stop never
        // un-delivers the user's queued messages.
        let step = m.tick();
        assert!(
            step.events.iter().any(|e| matches!(
                e,
                AgentEvent::TurnAborted { interrupted: true, reason, .. } if reason == "interrupted"
            )),
            "the watchdog aborts the hung turn as a user stop: {:?}",
            step.events
        );
        assert!(
            step.events.iter().any(|e| matches!(
                e,
                AgentEvent::UserMessageUpdate { id, state: UserMessageState::Sent } if *id == queued
            )),
            "the queue still delivers after the watchdog abort: {:?}",
            step.events
        );
        assert!(
            step.outbound
                .iter()
                .any(|o| o["type"] == "user" && o["uuid"] == json!(queued.as_str())),
            "the held send is written at the watchdog flush: {:?}",
            step.outbound
        );
        assert!(!m.turn_active, "the turn is closed");

        // Idempotent: a further tick does nothing (grace disarmed).
        assert!(m.tick().events.is_empty(), "watchdog fires exactly once");
    }

    /// A real result landing before the grace expires disarms the watchdog, so
    /// a genuine turn is never double-aborted.
    #[test]
    fn real_result_disarms_the_interrupt_watchdog() {
        let mut m = mapper();
        m.on_command(AgentCommand::Send {
            blocks: vec![ContentBlock::Text { text: "go".into() }],
        });
        m.on_command(AgentCommand::Interrupt);
        // The CLI answers the interrupt with its is_error result…
        let step = m.on_frame(&json!({ "type": "result", "is_error": true }));
        assert!(
            step.events
                .iter()
                .any(|e| matches!(e, AgentEvent::TurnAborted { .. })),
            "the real interrupt result aborts the turn: {:?}",
            step.events
        );
        assert!(m.interrupt_grace.is_none(), "the watchdog is disarmed");
        // …so ticking past the grace produces no second abort.
        for _ in 0..(INTERRUPT_GRACE_TICKS + 1) {
            assert!(
                m.tick().events.is_empty(),
                "no double abort after a real end"
            );
        }
    }

    /// A turn opened by an idle send on a CLI that advertises
    /// `lifecycle_idle_v1` (2.1.341), its opener `A` already read.
    fn idle_cancel_mapper(capabilities: Value) -> (ClaudeMapper, String) {
        let mut m = mapper();
        m.on_frame(&json!({
            "type": "system", "subtype": "init", "session_id": "native-1",
            "capabilities": capabilities,
        }));
        let (a, _) = send_text(&mut m, "A", false);
        m.on_frame(&lifecycle(&a, "queued"));
        m.on_frame(&lifecycle(&a, "started"));
        assert!(m.turn_active && m.unread_opener.is_none());
        (m, a)
    }

    fn idle_cancel(id: &str) -> Value {
        // Captured, claude 2.1.341 (Pass 85).
        json!({ "type": "command_lifecycle", "command_uuid": id, "state": "cancelled",
            "idle": true, "uuid": "b4b75eb7-9519-46a5-bb21-136c62bbfcd8",
            "written_at": "2026-12-10T20:56:37.197Z" })
    }

    fn aborts(step: &DriverStep) -> Vec<(bool, String)> {
        step.events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::TurnAborted {
                    interrupted,
                    reason,
                    ..
                } => Some((*interrupted, reason.clone())),
                _ => None,
            })
            .collect()
    }

    /// Live 2.1.341 order for a Stop (Pass 85): the stopped turn's
    /// `error_during_execution` result, then the opener `cancelled` with
    /// `idle: true`. The result ended the turn; the idle frame ends nothing
    /// twice, and the watchdog stays quiet.
    #[test]
    fn idle_cancel_after_the_result_ends_nothing_twice() {
        let (mut m, a) = idle_cancel_mapper(json!(["msg_lifecycle_v1", "lifecycle_idle_v1"]));
        m.on_command(AgentCommand::Interrupt);
        let ended = m.on_frame(
            &json!({ "type": "result", "subtype": "error_during_execution",
            "is_error": true, "terminal_reason": "aborted_tools", "user_message_uuids": [a] }),
        );
        assert_eq!(aborts(&ended), [(true, "interrupted".to_string())]);
        let step = m.on_frame(&idle_cancel(&a));
        assert!(aborts(&step).is_empty(), "{:?}", step.events);
        for _ in 0..=INTERRUPT_GRACE_TICKS {
            assert!(aborts(&m.tick()).is_empty());
        }
    }

    /// A turn whose result never comes: the idle frame settles it at once,
    /// quietly after a Stop of ours, and disarms the watchdog.
    #[test]
    fn idle_cancel_settles_a_turn_whose_result_never_came() {
        let (mut m, a) = idle_cancel_mapper(json!(["msg_lifecycle_v1", "lifecycle_idle_v1"]));
        m.on_frame(&json!({ "type": "assistant", "message": { "id": "msg-1",
            "content": [{ "type": "text", "text": "working" }] } }));
        m.on_command(AgentCommand::Interrupt);
        let step = m.on_frame(&idle_cancel(&a));
        assert_eq!(aborts(&step), [(true, "interrupted".to_string())]);
        assert!(!m.turn_active && m.interrupt_grace.is_none());
        assert!(aborts(&m.on_frame(&idle_cancel(&a))).is_empty());
        // With no Stop of ours, the CLI dropped the turn: an honest abort.
        let (mut m, a) = idle_cancel_mapper(json!(["msg_lifecycle_v1", "lifecycle_idle_v1"]));
        let step = m.on_frame(&idle_cancel(&a));
        assert_eq!(
            aborts(&step),
            [(false, "the agent cancelled the turn".to_string())]
        );
    }

    /// The frame settles only what it can speak for: not without the
    /// capability, not without `idle: true`, and not a turn an idle send of
    /// ours opened that the CLI has not reported reading (that send may be
    /// on the pipe behind the frame).
    #[test]
    fn idle_cancel_spares_turns_it_cannot_speak_for() {
        let (mut m, a) = idle_cancel_mapper(json!(["msg_lifecycle_v1"]));
        assert!(aborts(&m.on_frame(&idle_cancel(&a))).is_empty());
        assert!(m.turn_active);

        let (mut m, a) = idle_cancel_mapper(json!(["msg_lifecycle_v1", "lifecycle_idle_v1"]));
        assert!(aborts(&m.on_frame(&lifecycle(&a, "cancelled"))).is_empty());
        assert!(m.turn_active);

        // A's turn ends with its result; B opens the next at its send, and a
        // late idle frame for A lands before B's `started`.
        let ended = m.on_frame(&json!({ "type": "result", "is_error": false,
            "user_message_uuids": [a] }));
        assert!(aborts(&ended).is_empty());
        let (b, _) = send_text(&mut m, "B", false);
        assert!(aborts(&m.on_frame(&idle_cancel(&a))).is_empty());
        assert!(m.turn_active);
        // B's own cancel, unread, with no result set aside: no result is owed
        // for it, so the turn its send opened ends.
        let step = m.on_frame(&idle_cancel(&b));
        assert_eq!(aborts(&step).len(), 1, "{:?}", step.events);
        assert!(!m.turn_active);
    }

    /// Interrupt pressed while idle is a no-op: the grace expires without an
    /// abort (there is no turn to stop).
    #[test]
    fn interrupt_while_idle_is_a_watchdog_no_op() {
        let mut m = mapper();
        assert!(!m.turn_active);
        m.on_command(AgentCommand::Interrupt);
        for _ in 0..(INTERRUPT_GRACE_TICKS + 1) {
            assert!(
                m.tick().events.is_empty(),
                "an idle interrupt never fabricates an abort"
            );
        }
        assert!(!m.turn_active);
    }

    /// Feature 1 (unit): a coalesced surplus flushes `sent` when the driver
    /// idles. Turn one's result pops the OLDEST queued id; the surplus never
    /// gets a result of its own (the CLI coalesced it), so the idle-flush
    /// resolves it once the grace expires — it must not stick "queued".
    /// Feature 2 (unit): cancelling a still-held message removes it locally and
    /// resolves it `Cancelled` — no `cancel_async_message` round-trip (the CLI
    /// never received it) — and the turn-end flush then delivers only the
    /// SURVIVING held message, never the cancelled one.
    /// Claude has no race-free "join the running turn or nothing": the
    /// daemon's agent message settles unsent at once, and nothing reaches
    /// the CLI.
    #[test]
    fn send_if_running_settles_dropped_without_writing() {
        let mut m = mapper();
        let step = m.on_command(AgentCommand::SendIfRunning {
            id: "agent-1".into(),
            blocks: vec![ContentBlock::Text {
                text: "heads-up".into(),
            }],
        });
        assert_eq!(
            step.events,
            vec![AgentEvent::UserMessageUpdate {
                id: "agent-1".into(),
                state: UserMessageState::Dropped,
            }]
        );
        assert!(step.outbound.is_empty(), "{:?}", step.outbound);
    }

    #[test]
    fn cancel_queued_removes_a_held_send() {
        let mut m = mapper();
        m.on_command(AgentCommand::Send {
            blocks: vec![ContentBlock::Text { text: "run".into() }],
        });
        let queued_id = |step: &DriverStep| match &step.events[0] {
            AgentEvent::UserMessage {
                id, queued: true, ..
            } => id.clone().unwrap(),
            other => panic!("expected queued UserMessage, got {other:?}"),
        };
        let second = queued_id(&m.on_command(AgentCommand::Send {
            blocks: vec![ContentBlock::Text {
                text: "second".into(),
            }],
        }));
        let third = queued_id(&m.on_command(AgentCommand::Send {
            blocks: vec![ContentBlock::Text {
                text: "third".into(),
            }],
        }));

        // Cancel the FIRST held ("second"): it leaves the queue and emits
        // Cancelled — with NO outbound (the CLI never had it to un-queue).
        let step = m.on_command(AgentCommand::CancelQueued { id: second.clone() });
        assert_eq!(
            step.events,
            vec![AgentEvent::UserMessageUpdate {
                id: second.clone(),
                state: UserMessageState::Cancelled,
            }]
        );
        assert!(
            step.outbound.is_empty(),
            "a held cancel needs no CLI round-trip: {:?}",
            step.outbound
        );

        // The turn-end flush now delivers only "third" — the cancelled one is
        // gone, so it neither resolves sent nor gets written to the CLI.
        let step = m.on_frame(&json!({
            "type": "result", "is_error": false,
            "usage": { "output_tokens": 1 }, "duration_ms": 10,
        }));
        assert!(
            step.events.iter().any(|e| matches!(
                e,
                AgentEvent::UserMessageUpdate { id, state: UserMessageState::Sent } if *id == third
            )),
            "the surviving message resolves sent: {:?}",
            step.events
        );
        assert!(
            !step.events.iter().any(|e| matches!(
                e,
                AgentEvent::UserMessageUpdate { id, .. } if *id == second
            )),
            "the cancelled message never resolves again: {:?}",
            step.events
        );
        let flushed: Vec<&str> = step
            .outbound
            .iter()
            .filter(|o| o["type"] == "user")
            .filter_map(|o| o["uuid"].as_str())
            .collect();
        assert_eq!(
            flushed,
            vec![third.as_str()],
            "only the surviving held send is written to the CLI: {:?}",
            step.outbound
        );
    }

    /// Cancelling a message that already resolved emits a tombstone
    /// `Cancelled` (no CLI frame): for an already-`sent` id the reducer
    /// no-ops (the message is visibly in the transcript), and for a DROPPED
    /// one the same event is the ✕-dismiss that clears the "not delivered"
    /// bubble on live and replay alike.
    #[test]
    fn cancel_queued_after_delivery_is_a_reducer_noop_tombstone() {
        let mut m = mapper();
        m.on_command(AgentCommand::Send {
            blocks: vec![ContentBlock::Text { text: "run".into() }],
        });
        let queued = match &m
            .on_command(AgentCommand::Send {
                blocks: vec![ContentBlock::Text {
                    text: "queued".into(),
                }],
            })
            .events[0]
        {
            AgentEvent::UserMessage { id, .. } => id.clone().unwrap(),
            other => panic!("expected UserMessage, got {other:?}"),
        };
        // Turn one's result flushes it `sent` — now it's delivered.
        m.on_frame(&json!({
            "type": "result", "is_error": false,
            "usage": { "output_tokens": 1 }, "duration_ms": 10,
        }));
        // A late cancel: the tombstone `Cancelled`, nothing to the CLI. The
        // reducer ignores a cancel for an id no longer pending, so the
        // delivered message is untouched.
        let step = m.on_command(AgentCommand::CancelQueued { id: queued.clone() });
        assert!(step.outbound.is_empty(), "nothing goes to the CLI");
        assert_eq!(
            step.events,
            vec![AgentEvent::UserMessageUpdate {
                id: queued,
                state: UserMessageState::Cancelled,
            }]
        );
    }

    #[test]
    fn tool_use_maps_kind_title_and_diff() {
        let mut m = mapper();
        m.turn_active = true; // a real tool_use always lands inside a turn
        let frame = json!({
            "type": "assistant",
            "message": { "id": "m1", "content": [
                { "type": "tool_use", "id": "tu1", "name": "Edit",
                  "input": { "file_path": "/tmp/a.rs", "old_string": "x", "new_string": "y" } },
            ]},
        });
        let step = m.on_frame(&frame);
        match &step.events[0] {
            AgentEvent::ToolCall {
                kind,
                title,
                locations,
                ..
            } => {
                assert_eq!(*kind, ToolKind::Edit);
                assert!(title.starts_with("Edit: /tmp/a.rs"));
                assert_eq!(locations, &vec!["/tmp/a.rs".to_string()]);
            }
            other => panic!("expected ToolCall, got {other:?}"),
        }
        match &step.events[1] {
            AgentEvent::ToolCallUpdate {
                content:
                    Some(ToolContent::Diff {
                        old_text, new_text, ..
                    }),
                ..
            } => {
                assert_eq!(old_text.as_deref(), Some("x"));
                assert_eq!(new_text, "y");
            }
            other => panic!("expected diff update, got {other:?}"),
        }
    }

    /// Chimaera's own `open_items` draws the Open card through the daemon's
    /// journal, so the call renders no row (its result's update targets a
    /// row the client never drew, as `update_plan`'s does).
    #[test]
    fn chimaera_open_items_renders_no_row() {
        let mut m = mapper();
        m.turn_active = true;
        let step = m.on_frame(&json!({
            "type": "assistant",
            "message": { "id": "m1", "content": [
                { "type": "tool_use", "id": "tu-open", "name": CHIMAERA_OPEN_ITEMS_TOOL,
                  "input": { "items": [] } },
            ]},
        }));
        let step2 = m.on_frame(&json!({
            "type": "user",
            "message": { "content": [
                { "type": "tool_result", "tool_use_id": "tu-open",
                  "content": "Open items cleared." },
            ]},
        }));
        for events in [&step.events, &step2.events] {
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, AgentEvent::ToolCall { .. })),
                "{events:?}"
            );
        }
    }

    /// Chimaera's own `update_plan` (the MCP tool a headless claude keeps
    /// its plan with) draws the card through the daemon's journal, so the
    /// call itself renders no row; its result is still absorbed, not
    /// reported as an update to a row that never was.
    #[test]
    fn chimaera_update_plan_renders_no_row() {
        let mut m = mapper();
        m.turn_active = true;
        let step = m.on_frame(&json!({
            "type": "assistant",
            "message": { "id": "m1", "content": [
                { "type": "tool_use", "id": "tu-plan", "name": CHIMAERA_PLAN_TOOL,
                  "input": { "items": [ { "content": "a", "status": "pending" } ] } },
            ]},
        }));
        assert!(
            !step
                .events
                .iter()
                .any(|e| matches!(e, AgentEvent::ToolCall { .. })),
            "{:?}",
            step.events
        );
        let step = m.on_frame(&json!({
            "type": "user",
            "message": { "content": [
                { "type": "tool_result", "tool_use_id": "tu-plan",
                  "content": "Plan shown (0/1 done)." },
            ]},
        }));
        assert!(
            !step
                .events
                .iter()
                .any(|e| matches!(e, AgentEvent::ToolCall { .. })),
            "{:?}",
            step.events
        );
    }

    #[test]
    fn todo_write_becomes_plan() {
        let mut m = mapper();
        m.turn_active = true;
        let frame = json!({
            "type": "assistant",
            "message": { "id": "m1", "content": [
                { "type": "tool_use", "id": "tu1", "name": "TodoWrite",
                  "input": { "todos": [
                      { "content": "a", "status": "completed" },
                      { "content": "b", "status": "in_progress",
                        "activeForm": "doing b" },
                  ]}},
            ]},
        });
        let step = m.on_frame(&frame);
        assert_eq!(
            step.events,
            vec![AgentEvent::Plan {
                entries: vec![
                    PlanEntry {
                        content: "a".into(),
                        status: PlanStatus::Done,
                        ..Default::default()
                    },
                    PlanEntry {
                        content: "b".into(),
                        status: PlanStatus::InProgress,
                        active_form: Some("doing b".into()),
                        ..Default::default()
                    },
                ]
            }]
        );
    }

    // ---- the `Task*` task list (TodoWrite's successor from 2.1.207) ----
    //
    // Every result string below is verbatim from a live 2.1.212 capture; the
    // whole mapping hangs off that exact wording, so these double as the
    // record of it.

    fn task_use(m: &mut ClaudeMapper, id: &str, name: &str, input: Value) -> DriverStep {
        m.on_frame(&json!({
            "type": "assistant",
            "message": { "id": "m1", "content": [
                { "type": "tool_use", "id": id, "name": name, "input": input },
            ]},
        }))
    }

    fn task_result(m: &mut ClaudeMapper, id: &str, text: &str) -> DriverStep {
        m.on_frame(&json!({
            "type": "user",
            "message": { "content": [
                { "type": "tool_result", "tool_use_id": id, "content": text },
            ]},
        }))
    }

    fn plan_of(step: &DriverStep) -> Vec<PlanEntry> {
        step.events
            .iter()
            .find_map(|e| match e {
                AgentEvent::Plan { entries } => Some(entries.clone()),
                _ => None,
            })
            .expect("a Plan event")
    }

    /// The id exists ONLY in the result text, so the create must not land a
    /// plan until its result arrives — and must never land a tool row.
    #[test]
    fn task_create_lands_on_its_result_not_its_use() {
        let mut m = mapper();
        m.turn_active = true;
        let step = task_use(
            &mut m,
            "tu1",
            "TaskCreate",
            json!({ "subject": "Alpha step", "description": "First.",
                    "activeForm": "Doing Alpha" }),
        );
        assert!(
            !step
                .events
                .iter()
                .any(|e| matches!(e, AgentEvent::Plan { .. } | AgentEvent::ToolCall { .. })),
            "no plan yet (no id) and never a row: {:?}",
            step.events
        );

        let step = task_result(&mut m, "tu1", "Task #1 created successfully: Alpha step");
        assert_eq!(
            plan_of(&step),
            vec![PlanEntry {
                content: "Alpha step".into(),
                status: PlanStatus::Todo,
                id: Some("1".into()),
                active_form: Some("Doing Alpha".into()),
                description: Some("First.".into()),
                ..Default::default()
            }]
        );
    }

    #[test]
    fn task_update_patches_status_owner_and_blockers() {
        let mut m = mapper();
        m.turn_active = true;
        for (tu, n, subject) in [("tu1", "1", "Alpha"), ("tu2", "2", "Beta")] {
            task_use(&mut m, tu, "TaskCreate", json!({ "subject": subject }));
            task_result(
                &mut m,
                tu,
                &format!("Task #{n} created successfully: {subject}"),
            );
        }

        task_use(
            &mut m,
            "tu3",
            "TaskUpdate",
            json!({ "taskId": "2", "addBlockedBy": ["1"] }),
        );
        let step = task_result(&mut m, "tu3", "Updated task #2 blockedBy");
        assert_eq!(plan_of(&step)[1].blocked_by, vec!["1".to_string()]);

        task_use(
            &mut m,
            "tu4",
            "TaskUpdate",
            json!({ "taskId": "1", "status": "in_progress", "owner": "scout" }),
        );
        let step = task_result(&mut m, "tu4", "Updated task #1 status");
        let plan = plan_of(&step);
        assert_eq!(plan[0].status, PlanStatus::InProgress);
        assert_eq!(plan[0].owner.as_deref(), Some("scout"));

        // Finishing the blocker clears the dependency: the harness itself
        // reports only OPEN blockers, so a stale "blocked by #1" would be a
        // task shown as unrunnable when it is ready.
        task_use(
            &mut m,
            "tu5",
            "TaskUpdate",
            json!({ "taskId": "1", "status": "completed" }),
        );
        let step = task_result(&mut m, "tu5", "Updated task #1 status");
        assert!(
            plan_of(&step)[1].blocked_by.is_empty(),
            "a completed blocker no longer blocks"
        );
    }

    #[test]
    fn task_delete_removes_the_entry() {
        let mut m = mapper();
        m.turn_active = true;
        task_use(&mut m, "tu1", "TaskCreate", json!({ "subject": "Alpha" }));
        task_result(&mut m, "tu1", "Task #1 created successfully: Alpha");
        task_use(
            &mut m,
            "tu2",
            "TaskUpdate",
            json!({ "taskId": "1", "status": "deleted" }),
        );
        assert!(plan_of(&task_result(&mut m, "tu2", "Updated task #1 deleted")).is_empty());
    }

    /// A rejected call did not change the agent's list, so it must not change
    /// ours — otherwise a denied update leaves the panel lying.
    #[test]
    fn failed_task_call_does_not_mutate_the_plan() {
        let mut m = mapper();
        m.turn_active = true;
        task_use(&mut m, "tu1", "TaskCreate", json!({ "subject": "Alpha" }));
        let step = m.on_frame(&json!({
            "type": "user",
            "message": { "content": [
                { "type": "tool_result", "tool_use_id": "tu1",
                  "content": "denied", "is_error": true },
            ]},
        }));
        assert!(!step
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::Plan { .. })));
    }

    /// `TaskList` is the one full-state level-set on the wire — the only way a
    /// RESUMED session (which starts blind: no frame carries task state at
    /// startup) ever recovers a list it never saw created.
    #[test]
    fn task_list_result_resyncs_unseen_tasks() {
        let mut m = mapper();
        m.turn_active = true;
        task_use(&mut m, "tu1", "TaskList", json!({}));
        let step = task_result(
            &mut m,
            "tu1",
            "#1 [in_progress] Alpha step\n\
             #2 [pending] Beta step (scout)\n\
             #3 [pending] Gamma step [blocked by #1, #2]",
        );
        let plan = plan_of(&step);
        assert_eq!(plan.len(), 3);
        assert_eq!(plan[0].status, PlanStatus::InProgress);
        assert_eq!(plan[0].id.as_deref(), Some("1"));
        assert_eq!(plan[1].content, "Beta step");
        assert_eq!(plan[1].owner.as_deref(), Some("scout"));
        assert_eq!(plan[2].blocked_by, vec!["1".to_string(), "2".to_string()]);
    }

    /// Output we can't parse a row out of must not blank a populated panel —
    /// and must not re-journal the whole list to say nothing changed.
    #[test]
    fn unparseable_task_list_keeps_the_existing_plan() {
        let mut m = mapper();
        m.turn_active = true;
        task_use(&mut m, "tu1", "TaskCreate", json!({ "subject": "Alpha" }));
        task_result(&mut m, "tu1", "Task #1 created successfully: Alpha");
        task_use(&mut m, "tu2", "TaskList", json!({}));
        let step = task_result(&mut m, "tu2", "No tasks found.");
        assert!(
            !step
                .events
                .iter()
                .any(|e| matches!(e, AgentEvent::Plan { .. })),
            "a refused resync emits nothing"
        );
        // Alpha survived: a later update still finds it.
        task_use(
            &mut m,
            "tu3",
            "TaskUpdate",
            json!({ "taskId": "1", "status": "completed" }),
        );
        let plan = plan_of(&task_result(&mut m, "tu3", "Updated task #1 status"));
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].status, PlanStatus::Done);
    }

    /// A resync REPLACES the list, so a PARTIALLY understood listing is the
    /// dangerous case: taking it would delete the tasks behind the lines we
    /// failed to parse. Worse than the all-unparsed case, and easy to miss.
    #[test]
    fn partially_parsed_task_list_does_not_drop_tasks() {
        let mut m = mapper();
        m.turn_active = true;
        for (tu, n) in [("tu1", "1"), ("tu2", "2"), ("tu3", "3")] {
            task_use(
                &mut m,
                tu,
                "TaskCreate",
                json!({ "subject": format!("T{n}") }),
            );
            task_result(&mut m, tu, &format!("Task #{n} created successfully: T{n}"));
        }
        task_use(&mut m, "tu4", "TaskList", json!({}));
        // Row 2 in a shape we don't understand (a reworded format upstream).
        let step = task_result(
            &mut m,
            "tu4",
            "#1 [pending] T1\n  * 2 — pending — T2\n#3 [pending] T3",
        );
        assert!(
            !step
                .events
                .iter()
                .any(|e| matches!(e, AgentEvent::Plan { .. })),
            "a partial listing must not replace the list"
        );
        // The list itself is untouched — the next update still sees all three.
        task_use(
            &mut m,
            "tu5",
            "TaskUpdate",
            json!({ "taskId": "2", "status": "completed" }),
        );
        let plan = plan_of(&task_result(&mut m, "tu5", "Updated task #2 status"));
        assert_eq!(plan.len(), 3, "task #2 survived the partial listing");
        assert_eq!(plan[1].status, PlanStatus::Done);
    }

    /// One assistant frame can carry more Task* calls than the pending bound,
    /// and every tool_use lands before any tool_result — so the bound must
    /// evict the OLDEST, not drop the whole map (which would strand the entire
    /// burst instead of keeping the newest, inverting PLAN_TASKS_CAP).
    #[test]
    fn pending_overflow_evicts_oldest_and_keeps_the_newest_creates() {
        let mut m = mapper();
        m.turn_active = true;
        let burst = PENDING_TASK_CAP + 4;
        for i in 0..burst {
            task_use(
                &mut m,
                &format!("tu{i}"),
                "TaskCreate",
                json!({ "subject": format!("T{i}") }),
            );
        }
        // The newest call still resolves into the plan.
        let last = burst - 1;
        let step = task_result(
            &mut m,
            &format!("tu{last}"),
            &format!("Task #{} created successfully: T{last}", last + 1),
        );
        let plan = plan_of(&step);
        assert_eq!(plan.last().unwrap().content, format!("T{last}"));
    }

    /// The background lane shares the `Task` prefix but is NOT the todo list —
    /// suppressing these would blank rows the tray depends on.
    #[test]
    fn background_task_tools_still_render_rows() {
        let mut m = mapper();
        m.turn_active = true;
        let step = task_use(&mut m, "tu1", "TaskStop", json!({ "task_id": "bg-7" }));
        match step
            .events
            .iter()
            .find(|e| matches!(e, AgentEvent::ToolCall { .. }))
        {
            Some(AgentEvent::ToolCall { title, .. }) => assert_eq!(title, "TaskStop: bg-7"),
            other => panic!("expected a TaskStop row, got {other:?}"),
        }
    }

    #[test]
    fn task_row_parser_handles_suffix_order_and_junk() {
        // Either suffix order settles; a bare subject keeps its parentheses.
        let row = parse_task_row("#4 [pending] Do it (scout) [blocked by #2]").unwrap();
        assert_eq!(row.subject, "Do it");
        assert_eq!(row.owner.as_deref(), Some("scout"));
        assert_eq!(row.blocked_by, vec!["2".to_string()]);

        let row = parse_task_row("#5 [completed] Fix the parser (v2)").unwrap();
        assert_eq!(row.status, PlanStatus::Done);
        // A single trailing token is indistinguishable from an owner here —
        // which is why a tracked task keeps its own exact owner and only an
        // id we never saw created takes the parsed one.
        assert_eq!(row.subject, "Fix the parser");

        assert!(parse_task_row("not a task row").is_none());
        assert!(parse_task_row("#x [pending] bad id").is_none());
    }

    #[test]
    fn streamed_messages_are_not_duplicated_by_complete_frames() {
        let mut m = mapper();
        m.on_command(AgentCommand::Send {
            blocks: vec![ContentBlock::Text { text: "go".into() }],
        });
        m.on_frame(&json!({
            "type": "stream_event",
            "event": { "type": "message_start", "message": { "id": "m1" } },
        }));
        let step = m.on_frame(&json!({
            "type": "stream_event",
            "event": { "type": "content_block_delta",
                       "delta": { "type": "text_delta", "text": "hi" } },
        }));
        assert_eq!(
            step.events,
            vec![AgentEvent::MessageIdentity {
                turn_id: "t1".into(),
                message_id: "m1".into()
            }],
            "identity precedes buffered prose"
        );

        // The complete assistant frame for the same message must be skipped…
        let step = m.on_frame(&json!({
            "type": "assistant",
            "message": { "id": "m1", "content": [{ "type": "text", "text": "hi there" }] },
        }));
        assert!(step.events.is_empty());

        // …and the buffered delta text flushes with the result.
        let step = m.on_frame(&json!({
            "type": "result", "is_error": false, "total_cost_usd": 0.01,
            "usage": { "input_tokens": 5, "output_tokens": 2 }, "duration_ms": 100,
        }));
        assert_eq!(
            step.events[0],
            AgentEvent::MessageChunk {
                turn_id: "t1".into(),
                text: "hi".into()
            }
        );
        match &step.events[1] {
            AgentEvent::TurnCompleted { usage, .. } => {
                assert_eq!(usage.cost_usd, Some(0.01));
                assert_eq!(usage.output_tokens, 2);
            }
            other => panic!("expected TurnCompleted, got {other:?}"),
        }
    }

    /// What "always allow" saves to the session is kept for the session's
    /// next process and handed to it as flag settings; a rule saved to a
    /// settings file is the CLI's to keep.
    #[test]
    fn session_grants_are_kept_and_handed_to_the_next_process() {
        let grants = crate::driver::SessionGrants::default();
        let mut first = mapper();
        first.grants = grants.clone();
        assert!(
            first.restore_session_grants().is_none(),
            "nothing to hand over"
        );
        for (id, destination) in [("req-1", "session"), ("req-2", "localSettings")] {
            first.on_frame(&json!({
                "type": "control_request",
                "request_id": id,
                "request": {
                    "subtype": "can_use_tool",
                    "tool_name": "Bash",
                    "input": { "command": "make" },
                    "tool_use_id": id,
                    "permission_suggestions": [
                        { "type": "addRules", "behavior": "allow", "destination": destination,
                          "rules": [{ "toolName": "Bash", "ruleContent": format!("make {id}") },
                                    { "toolName": "WebSearch" }] },
                        { "type": "addDirectories", "directories": [format!("/data/{id}")],
                          "destination": destination },
                        { "type": "setMode", "mode": "acceptEdits", "destination": "session" },
                    ],
                },
            }));
            first.on_command(AgentCommand::Permission {
                request_id: id.into(),
                option_id: "allow_always".into(),
                destination: None,
                feedback: None,
            });
        }

        let mut woken = mapper();
        woken.grants = grants;
        let step = woken.restore_session_grants().expect("grants to hand over");
        let request = &step.outbound[0]["request"];
        assert_eq!(request["subtype"], "apply_flag_settings");
        assert_eq!(
            request["settings"],
            json!({ "permissions": {
                "allow": ["Bash(make req-1)", "WebSearch"],
                "additionalDirectories": ["/data/req-1"],
            }})
        );
    }

    #[test]
    fn permission_request_roundtrip_allow_always_carries_rules() {
        let mut m = mapper();
        let step = m.on_frame(&json!({
            "type": "control_request",
            "request_id": "req-1",
            "request": {
                "subtype": "can_use_tool",
                "tool_name": "Bash",
                "display_name": "Bash",
                "input": { "command": "make" },
                "tool_use_id": "tu1",
                "permission_suggestions": [
                    { "type": "addRules", "rules": [{ "toolName": "Bash", "ruleContent": "make *" }],
                      "behavior": "allow", "destination": "localSettings" },
                ],
            },
        }));
        match &step.events[0] {
            AgentEvent::PermissionRequest {
                request_id,
                tool_call_id,
                options,
                ..
            } => {
                assert_eq!(request_id, "req-1");
                assert_eq!(tool_call_id.as_deref(), Some("tu1"));
                assert_eq!(options.len(), 3, "allow / always-allow / deny");
            }
            other => panic!("expected PermissionRequest, got {other:?}"),
        }

        let step = m.on_command(AgentCommand::Permission {
            request_id: "req-1".into(),
            option_id: "allow_always".into(),
            destination: None,
            feedback: None,
        });
        let response = &step.outbound[0]["response"]["response"];
        assert_eq!(response["behavior"], "allow");
        assert!(response["updatedPermissions"].is_array());
        assert_eq!(
            step.events[0],
            AgentEvent::PermissionResolved {
                request_id: "req-1".into(),
                option_id: "allow_always".into()
            }
        );
    }

    #[test]
    fn deny_with_feedback_keeps_turn_alive_and_echoes_user_text() {
        let mut m = mapper();
        m.on_frame(&json!({
            "type": "control_request",
            "request_id": "req-1",
            "request": {
                "subtype": "can_use_tool",
                "tool_name": "Bash",
                "input": { "command": "rm -rf build" },
                "tool_use_id": "tu1",
            },
        }));
        let step = m.on_command(AgentCommand::Permission {
            request_id: "req-1".into(),
            option_id: "reject_once".into(),
            destination: None,
            feedback: Some("  use `just clean` instead  ".into()),
        });
        let response = &step.outbound[0]["response"]["response"];
        assert_eq!(response["behavior"], "deny");
        assert_eq!(
            response["interrupt"],
            json!(false),
            "feedback-denials must not abort the turn"
        );
        let message = response["message"].as_str().unwrap();
        assert!(message.starts_with(DENY_DIRECTIVE));
        assert!(message.contains("use `just clean` instead"));
        assert!(matches!(
            &step.events[0],
            AgentEvent::PermissionResolved { option_id, .. } if option_id == "reject_once"
        ));
        assert_eq!(
            step.events[1],
            AgentEvent::UserMessage {
                text: "use `just clean` instead".into(),
                attachments: 0,
                attachment_paths: Vec::new(),
                id: None,
                queued: false,
                after_turn: false,
                origin: None,
            }
        );

        // A bare deny keeps the aborting directive shape.
        m.on_frame(&json!({
            "type": "control_request",
            "request_id": "req-2",
            "request": { "subtype": "can_use_tool", "tool_name": "Bash",
                         "input": { "command": "ls" }, "tool_use_id": "tu2" },
        }));
        let step = m.on_command(AgentCommand::Permission {
            request_id: "req-2".into(),
            option_id: "reject_once".into(),
            destination: None,
            feedback: Some("   ".into()), // whitespace = no feedback
        });
        let response = &step.outbound[0]["response"]["response"];
        assert_eq!(response["message"], DENY_DIRECTIVE);
        assert_eq!(response["interrupt"], json!(true));
        assert_eq!(step.events.len(), 1, "no user echo without feedback");
    }

    #[test]
    fn exit_plan_mode_maps_to_plan_approval_card() {
        let mut m = mapper();
        let step = m.on_frame(&json!({
            "type": "control_request",
            "request_id": "req-p",
            "request": {
                "subtype": "can_use_tool",
                "tool_name": "ExitPlanMode",
                "input": { "plan": "## Plan\n1. add the field" },
                "tool_use_id": "tu-p",
            },
        }));
        match &step.events[0] {
            AgentEvent::PermissionRequest {
                options,
                plan,
                input_preview,
                ..
            } => {
                assert_eq!(plan.as_deref(), Some("## Plan\n1. add the field"));
                let ids: Vec<&str> = options.iter().map(|o| o.id.as_str()).collect();
                assert_eq!(
                    ids,
                    ["allow_accept_edits", "allow_once", "reject_once"],
                    "the official plan-approval option set, in order"
                );
                assert_eq!(options[0].label, "Yes, and auto-accept edits");
                assert_eq!(options[1].label, "Yes, manually approve");
                assert_eq!(options[2].label, "No, keep planning");
                assert!(
                    input_preview["plan"].is_null(),
                    "the plan rides its own field, not the preview too"
                );
            }
            other => panic!("expected PermissionRequest, got {other:?}"),
        }

        // "Yes, and auto-accept edits" with comments: allow echoes the input
        // plus userFeedback/userComments, and a set_permission_mode follow-up
        // rides the same step.
        let step = m.on_command(AgentCommand::Permission {
            request_id: "req-p".into(),
            option_id: "allow_accept_edits".into(),
            destination: None,
            feedback: Some("also update the docs".into()),
        });
        let response = &step.outbound[0]["response"]["response"];
        assert_eq!(response["behavior"], "allow");
        assert_eq!(
            response["updatedInput"]["plan"],
            "## Plan\n1. add the field"
        );
        assert_eq!(
            response["updatedInput"]["userFeedback"],
            "also update the docs"
        );
        assert_eq!(
            response["updatedInput"]["userComments"],
            "also update the docs"
        );
        assert_eq!(
            step.outbound[1]["request"]["subtype"],
            "set_permission_mode"
        );
        assert_eq!(step.outbound[1]["request"]["mode"], "acceptEdits");
        assert!(matches!(
            &step.events[1],
            AgentEvent::UserMessage { text, .. } if text == "also update the docs"
        ));
        // The follow-up's ack resolves to ModeChanged(acceptEdits) — not a
        // pick (`chosen: false`): approving a plan must not become the next
        // chat's default mode.
        let ctl = step.outbound[1]["request_id"].as_str().unwrap().to_string();
        let step = m.on_frame(&json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": ctl, "response": {} },
        }));
        assert_eq!(
            step.events[0],
            AgentEvent::ModeChanged {
                mode_id: "acceptEdits".into(),
                chosen: false
            }
        );
    }

    #[test]
    fn plan_approval_manual_and_keep_planning_paths() {
        let plan_request = |id: &str| {
            json!({
                "type": "control_request",
                "request_id": id,
                "request": {
                    "subtype": "can_use_tool",
                    "tool_name": "ExitPlanMode",
                    "input": { "plan": "the plan" },
                    "tool_use_id": "tu-p",
                },
            })
        };

        // "Yes, manually approve": plain allow, no mode follow-up.
        let mut m = mapper();
        m.on_frame(&plan_request("req-p"));
        let step = m.on_command(AgentCommand::Permission {
            request_id: "req-p".into(),
            option_id: "allow_once".into(),
            destination: None,
            feedback: None,
        });
        let response = &step.outbound[0]["response"]["response"];
        assert_eq!(response["behavior"], "allow");
        assert!(
            response["updatedInput"]["userFeedback"].is_null(),
            "no comments ⇒ no injected fields"
        );
        assert_eq!(step.outbound.len(), 1, "manual approve sets no mode");

        // "No, keep planning" with comments: the feedback-denial shape.
        let mut m = mapper();
        m.on_frame(&plan_request("req-p"));
        let step = m.on_command(AgentCommand::Permission {
            request_id: "req-p".into(),
            option_id: "reject_once".into(),
            destination: None,
            feedback: Some("split step 1 into two".into()),
        });
        let response = &step.outbound[0]["response"]["response"];
        assert_eq!(response["behavior"], "deny");
        assert_eq!(response["interrupt"], json!(false));
        assert!(response["message"]
            .as_str()
            .unwrap()
            .contains("split step 1 into two"));
    }

    #[test]
    fn tool_results_cap_output_and_mark_failures() {
        let mut m = mapper();
        m.on_frame(&json!({
            "type": "assistant",
            "message": { "id": "m1", "content": [
                { "type": "tool_use", "id": "tu1", "name": "Bash", "input": { "command": "ls" } },
            ]},
        }));
        let step = m.on_frame(&json!({
            "type": "user",
            "message": { "content": [
                { "type": "tool_result", "tool_use_id": "tu1",
                  "content": "boom", "is_error": true },
            ]},
        }));
        match &step.events[0] {
            AgentEvent::ToolCallUpdate {
                id,
                status,
                content: Some(ToolContent::Output { text, .. }),
            } => {
                assert_eq!(id, "tu1");
                assert_eq!(*status, ToolStatus::Failed);
                assert_eq!(text, "boom");
            }
            other => panic!("expected failed update, got {other:?}"),
        }
    }

    #[test]
    fn set_mode_resolves_via_control_response() {
        let mut m = mapper();
        let step = m.on_command(AgentCommand::SetMode {
            mode_id: "acceptEdits".into(),
        });
        let ctl_id = step.outbound[0]["request_id"].as_str().unwrap().to_string();
        assert_eq!(
            step.outbound[0]["request"]["subtype"],
            "set_permission_mode"
        );

        let step = m.on_frame(&json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": ctl_id, "response": {} },
        }));
        assert_eq!(
            step.events[0],
            AgentEvent::ModeChanged {
                mode_id: "acceptEdits".into(),
                chosen: true
            }
        );
    }

    #[test]
    fn ask_user_question_roundtrips_as_question() {
        let mut m = mapper();
        let step = m.on_frame(&json!({
            "type": "control_request",
            "request_id": "req-q",
            "request": {
                "subtype": "can_use_tool",
                "tool_name": "AskUserQuestion",
                "tool_use_id": "tu-q",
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
        match &step.events[0] {
            AgentEvent::QuestionRequest {
                request_id,
                questions,
                ..
            } => {
                assert_eq!(request_id, "req-q");
                assert_eq!(questions[0].id, "Which database?");
                assert_eq!(questions[0].options.len(), 2);
                assert!(!questions[0].multi_select);
            }
            other => panic!("expected QuestionRequest, got {other:?}"),
        }

        let mut answers = std::collections::HashMap::new();
        answers.insert("Which database?".to_string(), vec!["SQLite".to_string()]);
        let step = m.on_command(AgentCommand::Answer {
            request_id: "req-q".into(),
            answers,
        });
        let response = &step.outbound[0]["response"]["response"];
        assert_eq!(response["behavior"], "allow");
        assert_eq!(
            response["updatedInput"]["answers"]["Which database?"],
            "SQLite"
        );
        assert!(response["updatedInput"]["questions"].is_array());
        match &step.events[0] {
            AgentEvent::QuestionResolved {
                request_id,
                answers,
            } => {
                assert_eq!(request_id, "req-q");
                assert_eq!(
                    answers.get("Which database?"),
                    Some(&vec!["SQLite".to_string()]),
                    "the chosen labels ride the resolution for history/replay"
                );
            }
            other => panic!("expected QuestionResolved, got {other:?}"),
        }
    }

    #[test]
    fn ask_user_question_tool_use_emits_no_tool_row() {
        let mut m = mapper();
        m.turn_active = true;
        let step = m.on_frame(&json!({
            "type": "assistant",
            "message": { "id": "m1", "content": [
                { "type": "tool_use", "id": "tu-q", "name": "AskUserQuestion",
                  "input": { "questions": [{ "question": "Q?" }] } },
            ]},
        }));
        assert!(
            !step
                .events
                .iter()
                .any(|e| matches!(e, AgentEvent::ToolCall { .. })),
            "the question card is the surface, not a bare tool row: {:?}",
            step.events
        );
    }

    #[test]
    fn stale_answer_and_permission_resolve_definitively() {
        // A reply whose request_id no pending map knows (the ask predates
        // this driver process) must produce a journaled resolution + notice,
        // never a silent drop — the reconnect-stranding bug.
        let mut m = mapper();
        let mut answers = std::collections::HashMap::new();
        answers.insert("q".to_string(), vec!["a".to_string()]);
        let step = m.on_command(AgentCommand::Answer {
            request_id: "gone-q".into(),
            answers,
        });
        assert!(step.outbound.is_empty(), "no live request to answer");
        assert!(matches!(
            &step.events[0],
            AgentEvent::QuestionResolved { request_id, answers } if request_id == "gone-q" && answers.is_empty()
        ));
        assert!(matches!(
            &step.events[1],
            AgentEvent::Notice { text } if text.contains("no longer active")
        ));

        let step = m.on_command(AgentCommand::Permission {
            request_id: "gone-p".into(),
            option_id: "allow_once".into(),
            destination: None,
            feedback: None,
        });
        assert!(step.outbound.is_empty());
        assert!(matches!(
            &step.events[0],
            AgentEvent::PermissionResolved { request_id, option_id }
                if request_id == "gone-p" && option_id == "expired"
        ));
        assert!(matches!(
            &step.events[1],
            AgentEvent::Notice { text } if text.contains("no longer active")
        ));
    }

    #[test]
    fn drain_pending_resolves_every_outstanding_ask() {
        let mut m = mapper();
        m.on_frame(&json!({
            "type": "control_request",
            "request_id": "req-q",
            "request": {
                "subtype": "can_use_tool",
                "tool_name": "AskUserQuestion",
                "input": { "questions": [{ "question": "Q?", "options": [{ "label": "A" }] }] },
            },
        }));
        m.on_frame(&json!({
            "type": "control_request",
            "request_id": "req-p",
            "request": {
                "subtype": "can_use_tool",
                "tool_name": "Bash",
                "input": { "command": "make" },
            },
        }));
        let events = Mapper::drain_pending(&mut m);
        assert!(events.iter().any(|e| matches!(
            e,
            AgentEvent::QuestionResolved { request_id, answers } if request_id == "req-q" && answers.is_empty()
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            AgentEvent::PermissionResolved { request_id, option_id }
                if request_id == "req-p" && option_id == "expired"
        )));
        assert!(
            Mapper::drain_pending(&mut m).is_empty(),
            "drain is exhaustive"
        );
    }

    #[test]
    fn unknown_control_subtype_notices_once() {
        let mut m = mapper();
        let frame = json!({
            "type": "control_request",
            "request_id": "req-m",
            "request": { "subtype": "mcp_message" },
        });
        let step = m.on_frame(&frame);
        assert!(
            step.outbound.is_empty(),
            "unknown subtypes park (the CLI's own deadline settles them)"
        );
        assert!(matches!(
            &step.events[0],
            AgentEvent::Notice { text } if text.contains("mcp_message")
        ));
        let step = m.on_frame(&frame);
        assert!(
            step.events.is_empty(),
            "one notice per subtype, not per frame"
        );
    }

    /// The subtype is agent-influenced: its name is capped in the notice and
    /// the once-per-subtype set is bounded (the codex driver shares both caps
    /// for its unhandled server requests).
    #[test]
    fn unknown_control_subtype_notices_are_bounded() {
        let mut m = mapper();
        let long = "x".repeat(UNHANDLED_REQUEST_NAME_MAX * 4);
        let step = m.on_frame(&json!({
            "type": "control_request",
            "request_id": "req-long",
            "request": { "subtype": long },
        }));
        match &step.events[..] {
            [AgentEvent::Notice { text }] => assert!(
                !text.contains(&long) && text.len() < UNHANDLED_REQUEST_NAME_MAX * 3,
                "the subtype is capped in the notice: {} bytes",
                text.len()
            ),
            other => panic!("expected one Notice, got {other:?}"),
        }
        for i in 0..UNHANDLED_REQUESTS_CAP * 2 {
            let step = m.on_frame(&json!({
                "type": "control_request",
                "request_id": format!("req-{i}"),
                "request": { "subtype": format!("future_{i}") },
            }));
            assert!(step.outbound.is_empty(), "unknown subtypes still park");
        }
        assert_eq!(m.noticed_controls.len(), UNHANDLED_REQUESTS_CAP);
    }

    #[test]
    fn user_dialog_roundtrips_completed_and_cancelled() {
        let mut m = mapper();
        let step = m.on_frame(&json!({
            "type": "control_request",
            "request_id": "req-d",
            "request": {
                "subtype": "request_user_dialog",
                "dialog_kind": "refusal_fallback_prompt",
                "payload": { "originalModel": "claude-fable-5", "fallbackModel": "claude-opus-4-8" },
            },
        }));
        match &step.events[0] {
            AgentEvent::PermissionRequest { options, .. } => {
                assert!(options.iter().any(|o| o.id == "retry_fallback"));
                assert!(options.iter().any(|o| o.label.contains("claude-opus-4-8")));
            }
            other => panic!("expected PermissionRequest, got {other:?}"),
        }
        let step = m.on_command(AgentCommand::Permission {
            request_id: "req-d".into(),
            option_id: "retry_fallback".into(),
            destination: None,
            feedback: None,
        });
        let response = &step.outbound[0]["response"]["response"];
        assert_eq!(response["behavior"], "completed");
        assert_eq!(response["result"], "retry_fallback");

        // Unknown kinds must answer cancelled immediately (never park) AND
        // say so — a silent cancel leaves the agent's "I'm blocked" prose as
        // the only trace the ask existed.
        let step = m.on_frame(&json!({
            "type": "control_request",
            "request_id": "req-x",
            "request": { "subtype": "request_user_dialog", "dialog_kind": "mystery" },
        }));
        assert_eq!(
            step.outbound[0]["response"]["response"]["behavior"],
            "cancelled"
        );
        assert!(matches!(
            &step.events[0],
            AgentEvent::Notice { text } if text.contains("mystery")
        ));
    }

    #[test]
    fn background_tool_acks_with_notice() {
        let mut m = mapper();
        let step = m.on_command(AgentCommand::BackgroundTool {
            tool_call_id: "tu-1".into(),
            for_message: false,
        });
        assert_eq!(step.outbound[0]["request"]["subtype"], "background_tasks");
        assert_eq!(step.outbound[0]["request"]["tool_use_id"], "tu-1");
        let ctl = step.outbound[0]["request_id"].as_str().unwrap().to_string();
        let step = m.on_frame(&json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": ctl, "response": { "backgrounded": true } },
        }));
        assert!(matches!(
            &step.events[0],
            AgentEvent::Notice { text } if text.contains("background")
        ));
    }

    /// Pass 44: the daemon frees a turn blocked on a foreground subagent so
    /// a message from another agent is read now. Its notice says why; a
    /// subagent that returned first (`backgrounded: false`) says nothing.
    #[test]
    fn background_for_a_message_says_why_and_stays_quiet_when_raced() {
        let mut m = mapper();
        let ack = |m: &mut ClaudeMapper, backgrounded: bool| {
            let step = m.on_command(AgentCommand::BackgroundTool {
                tool_call_id: "tu-agent".into(),
                for_message: true,
            });
            assert_eq!(step.outbound[0]["request"]["subtype"], "background_tasks");
            assert_eq!(step.outbound[0]["request"]["tool_use_id"], "tu-agent");
            let ctl = step.outbound[0]["request_id"].as_str().unwrap().to_string();
            m.on_frame(&json!({
                "type": "control_response",
                "response": { "subtype": "success", "request_id": ctl,
                              "response": { "backgrounded": backgrounded } },
            }))
        };
        let moved = ack(&mut m, true);
        assert!(matches!(
            &moved.events[..],
            [AgentEvent::Notice { text }] if text.contains("message from another agent")
        ));
        let raced = ack(&mut m, false);
        assert!(raced.events.is_empty(), "{:?}", raced.events);
    }

    #[test]
    fn stop_task_resolves_transcript_row_ids_to_native_task_keys() {
        let mut m = mapper();
        // A subagent with no matching Task card synthesizes a "task:{id}" row.
        m.on_frame(&json!({
            "type": "system", "subtype": "task_started",
            "task_type": "local_agent", "task_id": "tk-9",
            "description": "summarize the docs",
        }));
        // The client stops by the ROW id it sees; the wire carries the key.
        let step = m.on_command(AgentCommand::StopTask {
            task_id: "task:tk-9".into(),
        });
        assert_eq!(step.outbound[0]["request"]["subtype"], "stop_task");
        assert_eq!(step.outbound[0]["request"]["task_id"], "tk-9");

        // A subagent that landed on its Task tool card: the row id is the
        // tool_use_id, reverse-mapped through task_rows.
        m.on_frame(&json!({
            "type": "assistant",
            "message": { "id": "m1", "content": [{
                "type": "tool_use", "id": "tu-7", "name": "Task",
                "input": { "description": "audit the tests", "prompt": "…" },
            }]},
        }));
        m.on_frame(&json!({
            "type": "system", "subtype": "task_started",
            "task_type": "local_agent", "task_id": "tk-10",
            "description": "audit the tests",
        }));
        let step = m.on_command(AgentCommand::StopTask {
            task_id: "tu-7".into(),
        });
        assert_eq!(step.outbound[0]["request"]["task_id"], "tk-10");
    }

    #[test]
    fn stop_task_unresolvable_row_notices_instead_of_guessing() {
        // A bound-card row whose map entry is gone (turn ended) CANNOT be
        // resolved — the tool_use id is unrelated to the native task key, so
        // firing a stop at a made-up key would be a lie. Say so instead.
        let mut m = mapper();
        let step = m.on_command(AgentCommand::StopTask {
            task_id: "tu-gone".into(),
        });
        assert!(step.outbound.is_empty(), "no stop fired at a wrong key");
        assert!(matches!(
            &step.events[0],
            AgentEvent::Notice { text } if text.contains("already finished")
        ));
    }

    /// One `SubagentInfo` as (row, agent_id, model, type).
    type InfoRow = (String, Option<String>, Option<String>, Option<String>);

    /// The `SubagentInfo` events of a step.
    fn subagent_infos(step: &DriverStep) -> Vec<InfoRow> {
        step.events
            .iter()
            .filter_map(|ev| match ev {
                AgentEvent::SubagentInfo {
                    id,
                    agent_id,
                    model,
                    agent_type,
                } => Some((
                    id.clone(),
                    agent_id.clone(),
                    model.clone(),
                    agent_type.clone(),
                )),
                _ => None,
            })
            .collect()
    }

    fn agent_tool_use(id: &str, description: &str) -> Value {
        json!({
            "type": "assistant",
            "message": { "id": format!("m-{id}"), "content": [{
                "type": "tool_use", "id": id, "name": "Agent",
                "input": { "description": description, "prompt": "…" },
            }]},
        })
    }

    #[test]
    fn subagent_info_names_the_task_then_the_served_model() {
        // Live order (2.1.289): the Agent tool_use, `task_started` (the task
        // id — also its transcript's file name), then the subagent's own
        // hidden frames, each naming the model serving it.
        let mut m = mapper();
        m.on_frame(&agent_tool_use("tu-a", "audit the tests"));
        let started = m.on_frame(&json!({
            "type": "system", "subtype": "task_started", "task_type": "local_agent",
            "task_id": "a0dd2a5017a275850", "tool_use_id": "tu-a",
            "description": "audit the tests", "subagent_type": "general-purpose",
        }));
        assert_eq!(
            subagent_infos(&started),
            vec![(
                "tu-a".into(),
                Some("a0dd2a5017a275850".into()),
                None,
                Some("general-purpose".into())
            )]
        );
        let hidden = json!({
            "type": "assistant", "parent_tool_use_id": "tu-a",
            "subagent_type": "general-purpose",
            "message": { "id": "sub-1", "model": "claude-opus-5-5", "content": [{
                "type": "tool_use", "id": "tu-inner", "name": "Read", "input": {},
            }]},
        });
        let first = m.on_frame(&hidden);
        assert_eq!(
            subagent_infos(&first),
            vec![(
                "tu-a".into(),
                Some("a0dd2a5017a275850".into()),
                Some("claude-opus-5-5".into()),
                Some("general-purpose".into())
            )]
        );
        assert_eq!(first.events.len(), 1, "the frame itself stays hidden");
        // Every later frame repeats the model: nothing new, nothing emitted.
        assert!(m.on_frame(&hidden).events.is_empty());
        // The CLI's placeholder on error frames is not a model.
        let mut synthetic = hidden.clone();
        synthetic["message"]["model"] = json!("<synthetic>");
        assert!(m.on_frame(&synthetic).events.is_empty());
    }

    #[test]
    fn nested_subagent_frames_have_no_row_to_describe() {
        // A subagent's own subagent names a tool call inside the hidden
        // transcript; there is no row here for it.
        let mut m = mapper();
        let step = m.on_frame(&json!({
            "type": "assistant", "parent_tool_use_id": "tu-inner-agent",
            "message": { "id": "x", "model": "claude-haiku-4-5", "content": [] },
        }));
        assert!(step.events.is_empty());
    }

    #[test]
    fn background_agent_lane_carries_its_resolved_model() {
        // Live order for a background launch: the set adopts the lane,
        // `task_started` binds it to the card, and the launch tool_result
        // carries `resolvedModel` before the subagent's first frame.
        let mut m = mapper();
        m.on_frame(&agent_tool_use("tu-b", "bg read"));
        m.on_frame(&json!({
            "type": "system", "subtype": "background_tasks_changed",
            "tasks": [{ "task_id": "ae12", "task_type": "local_agent", "description": "bg read" }],
        }));
        m.on_frame(&json!({
            "type": "system", "subtype": "task_started", "task_type": "local_agent",
            "task_id": "ae12", "tool_use_id": "tu-b", "description": "bg read",
            "is_backgrounded": true,
        }));
        let launched = m.on_frame(&json!({
            "type": "user",
            "message": { "role": "user", "content": [{
                "type": "tool_result", "tool_use_id": "tu-b",
                "content": [{ "type": "text", "text": "Async agent launched successfully." }],
            }]},
            "tool_use_result": {
                "isAsync": true, "status": "async_launched", "agentId": "ae12",
                "resolvedModel": "claude-haiku-4-5-20251001",
            },
        }));
        assert_eq!(
            subagent_infos(&launched),
            vec![(
                "tu-b".into(),
                Some("ae12".into()),
                Some("claude-haiku-4-5-20251001".into()),
                None
            )]
        );
        let (tasks, _) = background_event(&launched);
        assert_eq!(tasks[0].id, "ae12");
        assert_eq!(tasks[0].model.as_deref(), Some("claude-haiku-4-5-20251001"));
        // The close forgets the facts: a recycled row id starts clean.
        m.on_frame(&json!({
            "type": "system", "subtype": "task_notification", "task_id": "ae12",
            "tool_use_id": "tu-b", "status": "completed", "summary": "done",
        }));
        assert!(m.subagents.is_empty());
    }

    /// The one BackgroundTasks event a step should carry, destructured.
    fn background_event(step: &DriverStep) -> (&Vec<BackgroundTask>, &Vec<BackgroundTaskClose>) {
        let mut found = None;
        for ev in &step.events {
            if let AgentEvent::BackgroundTasks { tasks, closed } = ev {
                assert!(found.is_none(), "one BackgroundTasks event per step");
                found = Some((tasks, closed));
            }
        }
        found.expect("a BackgroundTasks event")
    }

    /// Announce the authoritative background set — the ONLY frame that adopts
    /// a task. Live order at spawn puts this immediately before the task's
    /// `task_started` (which merely enriches), so every test that wants a task
    /// in the set announces it here first, exactly as the wire does. The frame
    /// is a REPLACE, so callers pass the WHOLE set they want to exist.
    fn announce(m: &mut ClaudeMapper, tasks: &[(&str, &str, &str)]) -> DriverStep {
        let wire: Vec<Value> = tasks
            .iter()
            .map(|(id, task_type, description)| {
                json!({ "task_id": id, "task_type": task_type, "description": description })
            })
            .collect();
        m.on_frame(&json!({
            "type": "system", "subtype": "background_tasks_changed", "tasks": wire,
        }))
    }

    /// Live 2.1.341 (Pass 85): set entries carry `start_time`, epoch ms,
    /// equal to the frame's own `written_at` at spawn. It anchors the age; a
    /// stamp from the future is clamped to first sight, and an entry without
    /// one is stamped at first sight as before.
    #[test]
    fn background_task_takes_the_wire_start_time() {
        let mut m = mapper();
        let before = crate::now_ms();
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "background_tasks_changed",
            "tasks": [
                {"task_id": "b099papcr", "run_id": "0mxi1dgvb-8605e8cf",
                 "task_type": "local_bash", "description": "Sleep 40 seconds in background",
                 "start_time": 1_796_936_126_375_u64},
                {"task_id": "a429ba9083cd72cba", "run_id": "0mxi1ami6-3a2c83e3",
                 "task_type": "local_agent", "subagent_type": "general-purpose",
                 "description": "pong check", "start_time": u64::MAX},
                {"task_id": "b-old", "task_type": "local_bash", "description": "no stamp"},
                {"task_id": "b-zero", "task_type": "local_bash", "description": "zero",
                 "start_time": 0},
            ],
            "uuid": "a31d0152-791c-4e5b-8b40-2d9f85708bf6",
            "written_at": "2026-12-10T20:55:26.375Z",
        }));
        let after = crate::now_ms();
        let (tasks, _) = background_event(&step);
        let wire_start = 1_796_936_126_375_u64;
        if wire_start <= before {
            assert_eq!(tasks[0].started_at_ms, wire_start);
        } else {
            assert!((before..=after).contains(&tasks[0].started_at_ms));
        }
        for task in &tasks[1..] {
            assert!(
                (before..=after).contains(&task.started_at_ms),
                "{} stamped at first sight",
                task.id
            );
        }
        let entry = |start: Value| {
            background_task_from_wire(
                &json!({"task_id": "t", "task_type": "local_bash", "start_time": start}),
                5_000,
            )
            .unwrap()
            .started_at_ms
        };
        assert_eq!(entry(json!(1_000)), 1_000);
        assert_eq!(entry(json!(9_000)), 5_000, "never after first sight");
        assert_eq!(entry(json!("1000")), 5_000, "only a number is a time");
        assert_eq!(entry(json!(-1)), 5_000);
        // A re-listed task keeps the stamp it was adopted with.
        let stamp = tasks[0].started_at_ms;
        m.on_frame(&json!({
            "type": "system", "subtype": "background_tasks_changed",
            "tasks": [{"task_id": "b099papcr", "task_type": "local_bash",
                       "description": "Sleep 40 seconds in background", "start_time": 5}],
        }));
        assert_eq!(m.background_tasks[0].started_at_ms, stamp);
    }

    #[test]
    fn background_task_started_feeds_the_set_not_agent_rows() {
        let mut m = mapper();
        let step = announce(&mut m, &[("bg-1", "local_bash", "sleep 30")]);
        let (tasks, closed) = background_event(&step);
        assert!(closed.is_empty());
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].id, "bg-1");
        assert_eq!(tasks[0].task_type, "local_bash");
        assert_eq!(tasks[0].description, "sleep 30");
        assert_eq!(tasks[0].status, "running");
        assert!(tasks[0].started_at_ms > 0, "driver stamps the start");

        // The `task_started` that follows only enriches: no Agent row for a
        // background lane, and no second copy of an already-adopted task.
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_started",
            "task_type": "local_bash", "task_id": "bg-1",
            "tool_use_id": "tu-b1", "description": "sleep 30",
        }));
        assert!(
            step.events.is_empty(),
            "an already-adopted task's start is a pure no-op — no second copy, \
             and never an Agent row for a background lane"
        );
    }

    #[test]
    fn foreground_bash_task_started_never_enters_the_background_set() {
        // A long-running FOREGROUND Bash emits a `task_started` that is
        // identical in shape to a backgrounded one — same
        // `task_type: "local_bash"`, same fields, no discriminator
        // (live-probed 2.1.212). The ONLY thing that separates them is the
        // `background_tasks_changed` announcing the backgrounded one. While
        // this frame could adopt, every slow foreground command sat in the
        // background tray ("background task running") for as long as it ran.
        let mut m = mapper();
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_started",
            "task_type": "local_bash", "task_id": "fg-1", "tool_use_id": "tu-f1",
            "description": "Run compute-bound awk summation loop",
        }));
        assert!(
            step.events.is_empty(),
            "a foreground command is not background work"
        );
        // Its verdict is equally silent — nothing was adopted, nothing closes.
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_notification",
            "task_id": "fg-1", "tool_use_id": "tu-f1", "status": "completed",
            "summary": "done",
        }));
        assert!(step.events.is_empty());
    }

    #[test]
    fn background_description_is_capped_at_construction() {
        let mut m = mapper();
        let long = "x".repeat(10_000);
        let step = announce(&mut m, &[("bg-big", "local_workflow", &long)]);
        let (tasks, _) = background_event(&step);
        assert!(tasks[0].description.len() <= BG_LABEL_MAX + '…'.len_utf8());
    }

    #[test]
    fn task_updated_patches_status_and_terminal_status_removes() {
        let mut m = mapper();
        announce(&mut m, &[("bg-2", "local_bash", "make -j")]);
        // A non-terminal patch updates the row in place.
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_updated",
            "task_id": "bg-2", "patch": { "status": "pending_input" },
        }));
        let (tasks, closed) = background_event(&step);
        assert!(closed.is_empty());
        assert_eq!(tasks[0].status, "pending_input");
        // The same patch again changes nothing — no event.
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_updated",
            "task_id": "bg-2", "patch": { "status": "pending_input" },
        }));
        assert!(step.events.is_empty());
        // A terminal patch removes the task from the live set, but the
        // verdict notice waits for the notification that follows (which
        // carries the summary this patch lacks).
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_updated",
            "task_id": "bg-2", "patch": { "status": "failed", "end_time": 1 },
        }));
        let (tasks, closed) = background_event(&step);
        assert!(tasks.is_empty());
        assert!(closed.is_empty(), "the verdict rides the notification");
        // The richer notification folds the verdict exactly once.
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_notification",
            "task_id": "bg-2", "status": "failed", "summary": "exit 2",
        }));
        let (tasks, closed) = background_event(&step);
        assert!(tasks.is_empty());
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].status, "failed");
        assert_eq!(closed[0].description, "make -j");
        assert_eq!(closed[0].summary.as_deref(), Some("exit 2"));
    }

    #[test]
    fn live_settle_order_still_folds_the_verdict() {
        // The wire order at settle, live-verified at 2.1.207: the set-change
        // REMOVAL arrives first, the verdict frames ~ms later. The removed
        // task parks in departed so the notification still folds its close —
        // this exact sequence dropped the verdict in the first live run.
        let mut m = mapper();
        announce(
            &mut m,
            &[("bg-8", "local_bash", "Sleep 8 seconds then echo done")],
        );
        m.on_frame(&json!({
            "type": "system", "subtype": "task_started",
            "task_type": "local_bash", "task_id": "bg-8",
            "tool_use_id": "tu-b8", "description": "Sleep 8 seconds then echo done",
        }));
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "background_tasks_changed", "tasks": [],
        }));
        let (tasks, closed) = background_event(&step);
        assert!(tasks.is_empty());
        assert!(closed.is_empty());
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_updated",
            "task_id": "bg-8", "patch": { "status": "completed", "end_time": 1 },
        }));
        assert!(step.events.is_empty(), "already departed — nothing changes");
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_notification",
            "task_id": "bg-8", "tool_use_id": "tu-b8", "status": "completed",
            "output_file": "/tmp/tasks/bg-8.output",
            "summary": "Background command \"Sleep 8 seconds then echo done\" completed (exit code 0)",
        }));
        let (tasks, closed) = background_event(&step);
        assert!(tasks.is_empty());
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].status, "completed");
        assert_eq!(closed[0].description, "Sleep 8 seconds then echo done");
        assert!(closed[0]
            .summary
            .as_deref()
            .unwrap()
            .contains("exit code 0"));
        // A duplicate notification is silent — the verdict folded once.
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_notification",
            "task_id": "bg-8", "status": "completed",
        }));
        assert!(step.events.is_empty());
    }

    /// One workflow_agent entry in the wire's `workflow_progress` shape
    /// (live-probed 2.1.207 — PROTOCOL.md Pass 15).
    fn wf_agent(index: u64, state: &str) -> Value {
        json!({
            "type": "workflow_agent", "index": index,
            "label": format!("agent {index}"), "agentId": format!("a{index}"),
            "model": "claude-haiku-4-5-20251001", "state": state,
            "startedAt": 1_784_239_037_359u64, "queuedAt": 1_784_239_037_357u64,
            "attempt": 1, "promptPreview": format!("agent {index}"),
            "lastProgressAt": 1_784_239_037_359u64,
        })
    }

    #[test]
    fn workflow_started_enriches_the_set_adopted_entry_with_its_name() {
        // Live order at spawn: background_tasks_changed (id/type/description
        // only) PRECEDES task_started (which alone carries workflow_name +
        // tool_use_id) — the started fold must patch the adopted entry.
        let mut m = mapper();
        m.on_frame(&json!({
            "type": "system", "subtype": "background_tasks_changed",
            "tasks": [{ "task_id": "wf-1", "task_type": "local_workflow",
                        "description": "sweep the repo" }],
        }));
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_started",
            "task_type": "local_workflow", "task_id": "wf-1",
            "tool_use_id": "tu-w1", "workflow_name": "probe",
            "description": "sweep the repo", "prompt": "export const meta = …",
        }));
        let (tasks, _) = background_event(&step);
        assert_eq!(tasks[0].workflow_name.as_deref(), Some("probe"));
        // The same started again changes nothing — no event spam.
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_started",
            "task_type": "local_workflow", "task_id": "wf-1",
            "tool_use_id": "tu-w1", "workflow_name": "probe",
            "description": "sweep the repo",
        }));
        assert!(step.events.is_empty());
    }

    #[test]
    fn workflow_progress_folds_agents_and_emits_on_transitions_only() {
        let mut m = mapper();
        announce(&mut m, &[("wf-2", "local_workflow", "two agents")]);
        m.on_frame(&json!({
            "type": "system", "subtype": "task_started",
            "task_type": "local_workflow", "task_id": "wf-2",
            "tool_use_id": "tu-w2", "workflow_name": "probe",
            "description": "two agents",
        }));
        let progress = |agents: Vec<Value>, tokens: u64| {
            json!({
                "type": "system", "subtype": "task_progress", "task_id": "wf-2",
                "tool_use_id": "tu-w2", "description": "two agents",
                "usage": { "total_tokens": tokens, "tool_uses": 0, "duration_ms": tokens },
                "workflow_progress": agents,
            })
        };
        let step = m.on_frame(&progress(
            vec![wf_agent(1, "start"), wf_agent(2, "start")],
            10,
        ));
        let (tasks, _) = background_event(&step);
        assert_eq!(tasks[0].agents.len(), 2);
        assert_eq!(tasks[0].agents_total, 2);
        assert_eq!(tasks[0].agents_done, 0);
        assert_eq!(tasks[0].agents[0].index, 1);
        assert_eq!(tasks[0].agents[0].label, "agent 1");
        assert_eq!(tasks[0].agents[0].state, "start");
        // The card gets the count line; the client's status guard keeps the
        // completed launch card completed (content still applies).
        assert!(step.events.iter().any(|e| matches!(e,
            AgentEvent::ToolCallUpdate { id, status: ToolStatus::InProgress,
                content: Some(ToolContent::Output { text, .. }) }
                if id == "tu-w2" && text == "0/2 agents done")));
        // A per-tick re-send (same states, new token/duration counters) is
        // silent — the stored fields exclude the wire's churn.
        let step = m.on_frame(&progress(
            vec![wf_agent(1, "start"), wf_agent(2, "start")],
            999,
        ));
        assert!(step.events.is_empty());
        // A state transition emits: agent 1 finished with a result preview.
        let mut a1 = wf_agent(1, "done");
        a1["resultPreview"] = json!("ok");
        a1["tokens"] = json!(11_488);
        a1["durationMs"] = json!(1_243);
        let step = m.on_frame(&progress(vec![a1, wf_agent(2, "start")], 11_500));
        let (tasks, _) = background_event(&step);
        assert_eq!(tasks[0].agents_done, 1);
        assert_eq!(tasks[0].agents[0].state, "done");
        assert_eq!(tasks[0].agents[0].result_preview.as_deref(), Some("ok"));
        assert!(step.events.iter().any(|e| matches!(e,
            AgentEvent::ToolCallUpdate { content: Some(ToolContent::Output { text, .. }), .. }
                if text == "1/2 agents done")));
    }

    #[test]
    fn workflow_agents_cap_keeps_newest_and_totals_stay_honest() {
        let mut m = mapper();
        announce(&mut m, &[("wf-3", "local_workflow", "big fan-out")]);
        let wire: Vec<Value> = (1..=(WF_AGENTS_CAP as u64 + 10))
            .map(|i| wf_agent(i, if i <= 5 { "done" } else { "start" }))
            .collect();
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_progress", "task_id": "wf-3",
            "workflow_progress": wire,
        }));
        let (tasks, _) = background_event(&step);
        assert_eq!(tasks[0].agents.len(), WF_AGENTS_CAP);
        assert_eq!(tasks[0].agents_total, WF_AGENTS_CAP as u64 + 10);
        assert_eq!(tasks[0].agents_done, 5, "totals count the WHOLE list");
        assert_eq!(
            tasks[0].agents[0].index, 11,
            "the cap keeps the newest entries"
        );
    }

    #[test]
    fn workflow_progress_dedupes_repeated_indexes_newest_wins() {
        let mut m = mapper();
        announce(&mut m, &[("wf-6", "local_workflow", "d")]);
        // Index 1 appears twice — the tail (newest) occurrence wins, and the
        // dupe inflates neither the dot row nor the totals.
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_progress", "task_id": "wf-6",
            "workflow_progress": [wf_agent(1, "start"), wf_agent(2, "start"), wf_agent(1, "done")],
        }));
        let (tasks, _) = background_event(&step);
        assert_eq!(tasks[0].agents.len(), 2);
        assert_eq!(tasks[0].agents_total, 2);
        assert_eq!(tasks[0].agents_done, 1);
        assert_eq!(tasks[0].agents[0].index, 2);
        assert_eq!(tasks[0].agents[1].index, 1);
        assert_eq!(
            tasks[0].agents[1].state, "done",
            "the newest occurrence wins"
        );
    }

    #[test]
    fn workflow_progress_empty_frame_never_wipes_folded_state() {
        // The wire OMITS the array on aggregate ticks today; an explicit []
        // (unversioned wire) must not wipe a live dot row back to 0/0.
        let mut m = mapper();
        announce(&mut m, &[("wf-7", "local_workflow", "d")]);
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_progress", "task_id": "wf-7",
            "workflow_progress": [wf_agent(1, "start")],
        }));
        assert_eq!(background_event(&step).0[0].agents.len(), 1);
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_progress", "task_id": "wf-7",
            "workflow_progress": [],
        }));
        assert!(step.events.is_empty(), "an empty frame is not a wipe");
    }

    #[test]
    fn workflow_progress_after_settle_removal_patches_the_parked_counts() {
        // The live settle order removes the task ms before the verdict — a
        // trailing all-done progress frame in that window must still correct
        // the counts the close line prints (silently: no level-set emit, no
        // card tick for a task that already left the set).
        let mut m = mapper();
        announce(&mut m, &[("wf-8", "local_workflow", "d")]);
        m.on_frame(&json!({
            "type": "system", "subtype": "task_started",
            "task_type": "local_workflow", "task_id": "wf-8",
            "tool_use_id": "tu-w8", "workflow_name": "probe", "description": "d",
        }));
        m.on_frame(&json!({
            "type": "system", "subtype": "task_progress", "task_id": "wf-8",
            "workflow_progress": [wf_agent(1, "done"), wf_agent(2, "start")],
        }));
        m.on_frame(&json!({
            "type": "system", "subtype": "background_tasks_changed", "tasks": [],
        }));
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_progress", "task_id": "wf-8",
            "workflow_progress": [wf_agent(1, "done"), wf_agent(2, "done")],
        }));
        assert!(step.events.is_empty(), "a parked patch is silent");
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_notification",
            "task_id": "wf-8", "status": "completed",
            "usage": { "duration_ms": 5_000 },
        }));
        assert!(step.events.iter().any(|e| matches!(e,
            AgentEvent::ToolCallUpdate { content: Some(ToolContent::Output { text, .. }), .. }
                if text == "workflow “probe” completed · 2/2 agents · 5s")));
    }

    #[test]
    fn workflow_set_budget_sheds_oldest_dot_rows_keeping_totals() {
        // The level-set event carries EVERY task — the set-wide agent budget
        // keeps its serialized size far under the journal's entry cap by
        // shedding the OLDEST tasks' dot rows (their aggregates stay).
        let mut m = mapper();
        let over = WF_AGENTS_SET_BUDGET / WF_AGENTS_CAP + 1;
        let spawned: Vec<(String, String)> = (0..over)
            .map(|i| (format!("wf-b{i}"), format!("wf {i}")))
            .collect();
        for i in 0..over {
            // The set change is a REPLACE — announce everything spawned so far.
            let set: Vec<(&str, &str, &str)> = spawned[..=i]
                .iter()
                .map(|(id, desc)| (id.as_str(), "local_workflow", desc.as_str()))
                .collect();
            announce(&mut m, &set);
            let wire: Vec<Value> = (1..=(WF_AGENTS_CAP as u64))
                .map(|n| wf_agent(n, "start"))
                .collect();
            m.on_frame(&json!({
                "type": "system", "subtype": "task_progress",
                "task_id": format!("wf-b{i}"), "workflow_progress": wire,
            }));
        }
        let stored: usize = m.background_tasks.iter().map(|t| t.agents.len()).sum();
        assert!(stored <= WF_AGENTS_SET_BUDGET, "budget enforced ({stored})");
        assert!(
            m.background_tasks[0].agents.is_empty(),
            "the oldest task shed its dot row"
        );
        assert_eq!(
            m.background_tasks[0].agents_total, WF_AGENTS_CAP as u64,
            "aggregates survive the shed"
        );
        assert_eq!(
            m.background_tasks[over - 1].agents.len(),
            WF_AGENTS_CAP,
            "the newest keeps its dots"
        );
    }

    #[test]
    fn whitespace_workflow_name_counts_as_absent() {
        let mut m = mapper();
        announce(&mut m, &[("wf-9", "local_workflow", "real description")]);
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_started",
            "task_type": "local_workflow", "task_id": "wf-9",
            "workflow_name": "  ", "description": "real description",
        }));
        assert!(step.events.is_empty(), "a blank name is not a transition");
        assert_eq!(
            m.background_tasks[0].workflow_name, None,
            "blank name never beats the description fallback"
        );
    }

    #[test]
    fn elapsed_spelling_matches_the_client_ladder() {
        assert_eq!(fmt_elapsed_secs(59), "59s");
        assert_eq!(fmt_elapsed_secs(93), "1m 33s");
        assert_eq!(fmt_elapsed_secs(4800), "1h 20m 00s");
    }

    #[test]
    fn workflow_close_lands_the_final_line_on_the_launching_card() {
        let mut m = mapper();
        announce(&mut m, &[("wf-4", "local_workflow", "two agents")]);
        m.on_frame(&json!({
            "type": "system", "subtype": "task_started",
            "task_type": "local_workflow", "task_id": "wf-4",
            "tool_use_id": "tu-w4", "workflow_name": "probe",
            "description": "two agents",
        }));
        m.on_frame(&json!({
            "type": "system", "subtype": "task_progress", "task_id": "wf-4",
            "workflow_progress": [wf_agent(1, "done"), wf_agent(2, "done")],
        }));
        // The live settle order: removal first, verdict after — the card
        // binding and the folded counts must survive the departed buffer.
        m.on_frame(&json!({
            "type": "system", "subtype": "background_tasks_changed", "tasks": [],
        }));
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_notification",
            "task_id": "wf-4", "tool_use_id": "tu-w4", "status": "completed",
            "summary": "Dynamic workflow \"two agents\" completed",
            "usage": { "total_tokens": 22_978, "tool_uses": 0, "duration_ms": 435_000 },
        }));
        let (_, closed) = background_event(&step);
        assert_eq!(closed.len(), 1);
        let card = step
            .events
            .iter()
            .find_map(|e| match e {
                AgentEvent::ToolCallUpdate {
                    id,
                    status,
                    content: Some(ToolContent::Output { text, .. }),
                } if id == "tu-w4" => Some((status, text)),
                _ => None,
            })
            .expect("the launching card gets the final line");
        assert_eq!(*card.0, ToolStatus::Completed);
        assert_eq!(card.1, "workflow “probe” completed · 2/2 agents · 7m 15s");
    }

    #[test]
    fn workflow_failed_close_flips_the_card_and_bash_closes_leave_cards_alone() {
        let mut m = mapper();
        announce(&mut m, &[("wf-5", "local_workflow", "d")]);
        m.on_frame(&json!({
            "type": "system", "subtype": "task_started",
            "task_type": "local_workflow", "task_id": "wf-5",
            "tool_use_id": "tu-w5", "workflow_name": "probe", "description": "d",
        }));
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_notification",
            "task_id": "wf-5", "status": "failed", "summary": "script threw",
        }));
        assert!(step.events.iter().any(|e| matches!(e,
            AgentEvent::ToolCallUpdate { id, status: ToolStatus::Failed, .. } if id == "tu-w5")));
        // A backgrounded Bash close never touches its Bash card — the card's
        // own tool_result already told that story.
        announce(&mut m, &[("bg-9", "local_bash", "sleep 30")]);
        m.on_frame(&json!({
            "type": "system", "subtype": "task_started",
            "task_type": "local_bash", "task_id": "bg-9",
            "tool_use_id": "tu-b9", "description": "sleep 30",
        }));
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_notification",
            "task_id": "bg-9", "status": "completed",
        }));
        assert!(!step
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolCallUpdate { .. })));
    }

    #[test]
    fn background_tasks_changed_is_the_authoritative_level_set() {
        let mut m = mapper();
        let step = announce(&mut m, &[("bg-3", "local_bash", "sleep 5")]);
        let (tasks, _) = background_event(&step);
        let stamp = tasks[0].started_at_ms;
        // The level-set: bg-3 stays (keeping its stamp), bg-4 is adopted
        // (a start we never saw), and anything else is gone.
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "background_tasks_changed",
            "tasks": [
                { "task_id": "bg-3", "task_type": "local_bash", "description": "sleep 5" },
                { "task_id": "bg-4", "task_type": "local_workflow", "description": "audit" },
            ],
        }));
        let (tasks, closed) = background_event(&step);
        assert!(closed.is_empty(), "a set change alone carries no verdicts");
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[0].id, "bg-3");
        assert_eq!(
            tasks[0].started_at_ms, stamp,
            "known entries keep their stamp"
        );
        assert_eq!(tasks[1].id, "bg-4");
        // An identical set is a no-op — no event spam on the CLI's re-sends.
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "background_tasks_changed",
            "tasks": [
                { "task_id": "bg-3", "task_type": "local_bash", "description": "sleep 5" },
                { "task_id": "bg-4", "task_type": "local_workflow", "description": "audit" },
            ],
        }));
        assert!(step.events.is_empty());
        // Empty array = none left.
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "background_tasks_changed", "tasks": [],
        }));
        let (tasks, _) = background_event(&step);
        assert!(tasks.is_empty());
    }

    #[test]
    fn task_notification_closes_background_with_verdict_summary_and_output_file() {
        let mut m = mapper();
        announce(&mut m, &[("bg-5", "local_bash", "sleep 30")]);
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_notification",
            "task_id": "bg-5", "tool_use_id": "tu-b5", "status": "completed",
            "summary": "exit 0", "output_file": "/tmp/task-bg-5.out",
        }));
        let (tasks, closed) = background_event(&step);
        assert!(tasks.is_empty());
        assert_eq!(closed[0].status, "completed");
        assert_eq!(closed[0].summary.as_deref(), Some("exit 0"));
        assert_eq!(closed[0].output_file.as_deref(), Some("/tmp/task-bg-5.out"));
        assert!(
            !step
                .events
                .iter()
                .any(|e| matches!(e, AgentEvent::ToolCallUpdate { .. })),
            "a background close must not touch subagent rows"
        );
    }

    #[test]
    fn background_set_survives_turn_end() {
        // Background work is cross-turn by definition: the per-turn task-map
        // wipe on `result` must not clear it, and a notification landing in
        // a LATER turn still closes it.
        let mut m = mapper();
        announce(&mut m, &[("bg-6", "local_bash", "sleep 60")]);
        m.on_frame(&json!({
            "type": "assistant",
            "message": { "id": "m1", "content": [{ "type": "text", "text": "started" }] },
        }));
        let step = m.on_frame(&json!({
            "type": "result", "subtype": "success", "is_error": false, "usage": {},
        }));
        assert!(
            !step
                .events
                .iter()
                .any(|e| matches!(e, AgentEvent::BackgroundTasks { .. })),
            "a turn end does not touch the background set"
        );
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_notification",
            "task_id": "bg-6", "status": "stopped",
        }));
        let (tasks, closed) = background_event(&step);
        assert!(tasks.is_empty());
        assert_eq!(closed[0].status, "stopped");
    }

    #[test]
    fn stop_task_passes_background_keys_through() {
        let mut m = mapper();
        announce(&mut m, &[("bg-7", "local_bash", "sleep 600")]);
        let step = m.on_command(AgentCommand::StopTask {
            task_id: "bg-7".into(),
        });
        assert_eq!(step.outbound[0]["request"]["subtype"], "stop_task");
        assert_eq!(step.outbound[0]["request"]["task_id"], "bg-7");

        // The removed-but-unverdicted (departed) window is the same
        // stop-vs-finish race — still a pass-through, never the misleading
        // "subagent already finished" notice.
        m.on_frame(&json!({
            "type": "system", "subtype": "background_tasks_changed", "tasks": [],
        }));
        let step = m.on_command(AgentCommand::StopTask {
            task_id: "bg-7".into(),
        });
        assert_eq!(step.outbound[0]["request"]["task_id"], "bg-7");
    }

    #[test]
    fn duplicate_and_relisted_ids_never_hold_dual_residency() {
        let mut m = mapper();
        // A frame repeating one id must journal it once (the client's keyed
        // render chokes on duplicates).
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "background_tasks_changed",
            "tasks": [
                { "task_id": "bg-d", "task_type": "local_bash", "description": "dup" },
                { "task_id": "bg-d", "task_type": "local_bash", "description": "dup" },
            ],
        }));
        let (tasks, _) = background_event(&step);
        assert_eq!(tasks.len(), 1);
        let stamp = tasks[0].started_at_ms;

        // Departs (parked), then a straggler snapshot re-lists it: the
        // identity REVIVES — original stamp, no copy left in departed.
        m.on_frame(&json!({
            "type": "system", "subtype": "background_tasks_changed", "tasks": [],
        }));
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "background_tasks_changed",
            "tasks": [{ "task_id": "bg-d", "task_type": "local_bash", "description": "dup" }],
        }));
        let (tasks, _) = background_event(&step);
        assert_eq!(tasks[0].started_at_ms, stamp, "revived, not re-stamped");
        // One close, exactly once — a duplicate notification stays silent
        // (single residency: nothing is left in departed to double-fold).
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_notification",
            "task_id": "bg-d", "status": "completed",
        }));
        let (tasks, closed) = background_event(&step);
        assert!(tasks.is_empty());
        assert_eq!(closed.len(), 1);
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_notification",
            "task_id": "bg-d", "status": "completed",
        }));
        assert!(step.events.is_empty());
    }

    #[test]
    fn backgrounded_subagent_close_lands_on_both_lanes() {
        // A backgrounded subagent is tracked in BOTH lanes: task_rows maps
        // its Agent row and background_tasks_changed reports it in the set.
        // Its close must fold the tray verdict AND land the row verdict —
        // a stopped agent must never render green.
        let mut m = mapper();
        m.on_frame(&json!({
            "type": "system", "subtype": "task_started",
            "task_type": "local_agent", "task_id": "tk-bg",
            "description": "backgrounded agent",
        }));
        m.on_frame(&json!({
            "type": "system", "subtype": "background_tasks_changed",
            "tasks": [{ "task_id": "tk-bg", "task_type": "local_agent",
                        "description": "backgrounded agent" }],
        }));
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_notification",
            "task_id": "tk-bg", "status": "stopped",
        }));
        let (tasks, closed) = background_event(&step);
        assert!(tasks.is_empty());
        // A subagent's close is its own finished line, never a generic
        // "background … stopped" notice as well.
        assert!(closed.is_empty(), "no background-close notice for an agent");
        assert!(
            step.events
                .iter()
                .any(|e| matches!(e, AgentEvent::ToolCallUpdate { .. })),
            "the Agent row still gets its close (the tray must not starve it)"
        );
        let finished: Vec<_> = step
            .events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::SubagentFinished { label, status, .. } => Some((label, status)),
                _ => None,
            })
            .collect();
        assert_eq!(finished.len(), 1);
        assert_eq!(finished[0].0, "backgrounded agent");
        assert_eq!(finished[0].1, "stopped");
    }

    #[test]
    fn close_summary_echo_and_oversized_output_file_are_dropped() {
        let mut m = mapper();
        announce(&mut m, &[("bg-e", "local_bash", "sleep 90")]);
        // A stop's summary is the description verbatim (live-verified) —
        // an echo carries nothing; and output_file is a PATH, so an
        // oversized one is dropped whole rather than ellipsized into a
        // nonexistent file.
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_notification",
            "task_id": "bg-e", "status": "stopped", "summary": "sleep 90",
            "output_file": "/tmp/".to_string() + &"x".repeat(BG_PATH_MAX),
        }));
        let (_, closed) = background_event(&step);
        assert_eq!(closed[0].summary, None, "echo summary dropped");
        assert_eq!(closed[0].output_file, None, "oversized path dropped whole");
    }

    #[test]
    fn drain_pending_journals_the_background_set_ending() {
        // The tasks die with the process: teardown journals the empty
        // level-set so every journal consumer sees them end, not just a
        // client that special-cases exit events.
        let mut m = mapper();
        // A card-bound workflow gets an honest interrupted line before its
        // identity is dropped — the card must not strand at "N/M agents done".
        announce(
            &mut m,
            &[
                ("bg-t", "local_bash", "sleep 600"),
                ("wf-t", "local_workflow", "d"),
            ],
        );
        m.on_frame(&json!({
            "type": "system", "subtype": "task_started",
            "task_type": "local_workflow", "task_id": "wf-t",
            "tool_use_id": "tu-wt", "workflow_name": "probe", "description": "d",
        }));
        m.on_frame(&json!({
            "type": "system", "subtype": "task_progress", "task_id": "wf-t",
            "workflow_progress": [wf_agent(1, "done"), wf_agent(2, "start")],
        }));
        let events = Mapper::drain_pending(&mut m);
        assert!(events.iter().any(|e| matches!(
            e,
            AgentEvent::BackgroundTasks { tasks, closed } if tasks.is_empty() && closed.is_empty()
        )));
        assert!(events.iter().any(|e| matches!(e,
            AgentEvent::ToolCallUpdate { id, status: ToolStatus::Completed,
                content: Some(ToolContent::Output { text, .. }) }
                if id == "tu-wt" && text == "workflow “probe” interrupted · 1/2 agents")));
        assert!(
            Mapper::drain_pending(&mut m)
                .iter()
                .all(|e| !matches!(e, AgentEvent::BackgroundTasks { .. })),
            "drain is exhaustive — no repeat emission"
        );
    }

    #[test]
    fn task_started_binds_by_tool_use_id_over_description() {
        let mut m = mapper();
        // Two parallel Task cards with the SAME description — the classic
        // description-heuristic ambiguity.
        m.on_frame(&json!({
            "type": "assistant",
            "message": { "id": "m1", "content": [
                { "type": "tool_use", "id": "tu-a", "name": "Task",
                  "input": { "description": "explore", "prompt": "…" } },
                { "type": "tool_use", "id": "tu-b", "name": "Task",
                  "input": { "description": "explore", "prompt": "…" } },
            ]},
        }));
        // 2.1.207 names the spawning card exactly: bind tu-b even though the
        // description heuristic would have picked tu-a first.
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_started",
            "task_type": "local_agent", "task_id": "tk-b",
            "tool_use_id": "tu-b", "description": "explore",
        }));
        assert!(
            !step
                .events
                .iter()
                .any(|e| matches!(e, AgentEvent::ToolCall { .. })),
            "bound to the card, no synthetic row"
        );
        assert_eq!(subagent_infos(&step)[0].0, "tu-b");
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_progress",
            "task_id": "tk-b", "usage": { "tool_uses": 3 },
        }));
        match &step.events[0] {
            AgentEvent::ToolCallUpdate { id, .. } => assert_eq!(id, "tu-b"),
            other => panic!("expected ToolCallUpdate, got {other:?}"),
        }
    }

    #[test]
    fn renamed_agent_tool_binds_like_task() {
        // 2.1.207 renamed the subagent tool "Task" → "Agent" (live-verified):
        // it must still make an Agent-kind card and claim its task_started —
        // the rename regression rendered every subagent TWICE (a bare "Agent"
        // card plus a synthesized row).
        let mut m = mapper();
        let step = m.on_frame(&json!({
            "type": "assistant",
            "message": { "id": "m1", "content": [{
                "type": "tool_use", "id": "tu-r", "name": "Agent",
                "input": { "description": "scan crates", "prompt": "…" },
            }]},
        }));
        let call = step
            .events
            .iter()
            .find_map(|e| match e {
                AgentEvent::ToolCall { kind, title, .. } => Some((kind, title)),
                _ => None,
            })
            .expect("a ToolCall for the Agent tool_use");
        assert_eq!(*call.0, ToolKind::Agent);
        assert_eq!(call.1, "Agent: scan crates");
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_started",
            "task_type": "local_agent", "task_id": "tk-r",
            "tool_use_id": "tu-r", "description": "scan crates",
        }));
        assert!(
            !step
                .events
                .iter()
                .any(|e| matches!(e, AgentEvent::ToolCall { .. })),
            "claims the card, no duplicate row"
        );
    }

    #[test]
    fn task_started_tolerates_absent_task_type_and_routes_background_lanes() {
        let mut m = mapper();
        // Absent task_type = older wire shape, still a subagent.
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_started",
            "task_id": "tk-1", "description": "old-style agent",
        }));
        assert!(matches!(
            &step.events[0],
            AgentEvent::ToolCall {
                kind: ToolKind::Agent,
                ..
            }
        ));
        // local_bash is a different surface — it belongs to the
        // background-tasks set (adopted by the set change that announced it),
        // and never synthesizes an Agent row.
        announce(
            &mut m,
            &[("tk-2", "local_bash", "Sleep 8 seconds then echo")],
        );
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_started",
            "task_type": "local_bash", "task_id": "tk-2",
            "description": "Sleep 8 seconds then echo",
        }));
        assert!(!step
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolCall { .. })));
        assert_eq!(m.background_tasks[0].id, "tk-2");
    }

    #[test]
    fn task_notification_verdict_closes_rows_honestly() {
        // Synthesized row + failed verdict → a red row carrying the summary,
        // never a silent green.
        let mut m = mapper();
        m.on_frame(&json!({
            "type": "system", "subtype": "task_started",
            "task_type": "local_agent", "task_id": "tk-f",
            "description": "doomed agent",
        }));
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_notification",
            "task_id": "tk-f", "status": "failed", "summary": "hit an error",
            "usage": { "total_tokens": 500, "tool_uses": 2 },
        }));
        match &step.events[0] {
            AgentEvent::ToolCallUpdate {
                id,
                status,
                content,
            } => {
                assert_eq!(id, "task:tk-f");
                assert_eq!(*status, ToolStatus::Failed);
                match content {
                    Some(ToolContent::Output { text, .. }) => {
                        assert!(text.contains("hit an error") && text.contains("2 tools"));
                    }
                    other => panic!("expected output content, got {other:?}"),
                }
            }
            other => panic!("expected ToolCallUpdate, got {other:?}"),
        }

        // A BOUND card with a completed verdict stays silent — the
        // tool_result is authoritative; a failed verdict overrides early.
        m.on_frame(&json!({
            "type": "assistant",
            "message": { "id": "m1", "content": [{
                "type": "tool_use", "id": "tu-c", "name": "Task",
                "input": { "description": "bound agent", "prompt": "…" },
            }]},
        }));
        m.on_frame(&json!({
            "type": "system", "subtype": "task_started",
            "task_type": "local_agent", "task_id": "tk-c",
            "tool_use_id": "tu-c", "description": "bound agent",
        }));
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "task_notification",
            "task_id": "tk-c", "status": "completed", "summary": "ok",
            "usage": { "total_tokens": 46787, "tool_uses": 1, "duration_ms": 6875 },
        }));
        // The row itself defers to the tool_result; the transcript still
        // gets the one finished line, with the report and footprint.
        match step.events.as_slice() {
            [AgentEvent::SubagentFinished {
                id,
                label,
                status,
                result,
                stats,
            }] => {
                assert_eq!(id.as_deref(), Some("tu-c"));
                assert_eq!(label, "bound agent");
                assert_eq!(status, "completed");
                assert_eq!(result.as_deref(), Some("ok"));
                assert_eq!(stats.as_deref(), Some("1 tool · 46.8k tokens · 6s"));
            }
            other => panic!("bound completed must only announce the finish: {other:?}"),
        }
    }

    #[test]
    fn errored_turn_fails_dangling_subagent_rows() {
        let mut m = mapper();
        // Open a turn, spawn a subagent that never gets its notification.
        m.on_frame(&json!({
            "type": "assistant",
            "message": { "id": "m1", "content": [{ "type": "text", "text": "working" }] },
        }));
        m.on_frame(&json!({
            "type": "system", "subtype": "task_started",
            "task_type": "local_agent", "task_id": "tk-d",
            "description": "orphaned agent",
        }));
        // The turn dies — the row must close FAILED (its notification will
        // never arrive; the UI reconcile would otherwise flip it green).
        let step = m.on_frame(&json!({
            "type": "result", "is_error": true, "result": "boom",
        }));
        assert!(
            step.events.iter().any(|e| matches!(
                e,
                AgentEvent::ToolCallUpdate { id, status: ToolStatus::Failed, .. } if id == "task:tk-d"
            )),
            "dangling row closes failed: {:?}",
            step.events
        );
    }

    #[test]
    fn interrupted_turn_stops_dangling_subagent_without_a_failed_badge() {
        let mut m = mapper();
        m.on_frame(&json!({
            "type": "assistant",
            "message": { "id": "m1", "content": [{ "type": "text", "text": "working" }] },
        }));
        m.on_frame(&json!({
            "type": "system", "subtype": "task_started",
            "task_type": "local_agent", "task_id": "tk-stop",
            "description": "stopped agent",
        }));
        m.on_command(AgentCommand::Interrupt);

        let step = m.on_frame(&json!({ "type": "result", "is_error": true }));
        assert!(step.events.iter().any(|event| matches!(
            event,
            AgentEvent::ToolCallUpdate {
                id,
                status: ToolStatus::Completed,
                content: Some(ToolContent::Output { text, .. }),
            } if id == "task:tk-stop" && text.contains("stopped")
        )));
        assert!(step.events.iter().any(|event| matches!(
            event,
            AgentEvent::TurnAborted {
                interrupted: true,
                ..
            }
        )));
    }

    #[test]
    fn quota_error_preserves_model_and_observations_are_not_preferences() {
        let mut m = mapper();
        m.model = Some("fable".into());
        let error = m.on_frame(&json!({"type": "assistant", "message": {
            "id": "error-1", "model": "<synthetic>",
            "content": [{"type": "text", "text": "Out of usage credits. Switch to another model."}]
        }}));
        assert_eq!(m.model.as_deref(), Some("fable"));
        assert!(!error
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::ModelSwitched { .. })));
        let served = m.on_frame(&json!({"type": "assistant", "message": {
            "id": "real-1", "model": "claude-sonnet-4-6", "content": []
        }}));
        assert!(served.events.iter().any(|e| matches!(e,
            AgentEvent::ModelSwitched { to, reason: Some(reason), .. }
            if to == "claude-sonnet-4-6" && reason == "reported"
        )));
        let request = m.on_command(AgentCommand::SetModel {
            model_id: "opus[1m]".into(),
        });
        let id = request.outbound[0]["request_id"].as_str().unwrap();
        let ack = m.on_frame(&json!({"type":"control_response", "response": {
            "subtype":"success", "request_id":id, "response":{}
        }}));
        assert!(ack.events.iter().any(|e| matches!(e,
            AgentEvent::ModelSwitched { to, reason: None, .. } if to == "opus[1m]"
        )));
    }

    #[test]
    fn accepted_model_change_refreshes_native_effort_without_remembering_a_new_pick() {
        let mut m = mapper();
        m.model = Some("opus".into());
        let request = m.on_command(AgentCommand::SetModel {
            model_id: "haiku".into(),
        });
        let ack = m.on_frame(&json!({"type":"control_response", "response": {
            "subtype":"success", "request_id":request.outbound[0]["request_id"], "response":{}
        }}));
        assert_eq!(ack.outbound[0]["request"]["subtype"], "get_settings");
        assert!(ack.events.iter().any(|event| matches!(event, AgentEvent::ModelSwitched { to, reason: None, .. } if to == "haiku")));
        let settings = m.on_frame(&json!({"type":"control_response", "response": {
            "subtype":"success", "request_id":ack.outbound[0]["request_id"], "response":{"applied":{"model":"claude-haiku-4-5-20251001","effort":null,"ultracode":false}}
        }}));
        assert!(matches!(
            settings.events.as_slice(),
            [AgentEvent::EffortState {
                effort: None,
                ultracode: false,
                chosen: false
            }]
        ));
        assert_eq!(m.model.as_deref(), Some("haiku"));
    }

    #[test]
    fn rejected_custom_model_keeps_the_model_and_reports_only_the_native_message() {
        let mut m = mapper();
        m.model = Some("opus[1m]".into());
        let request = m.on_command(AgentCommand::SetModel {
            model_id: "provider/typo".into(),
        });
        let id = &request.outbound[0]["request_id"];
        let rejected = m.on_frame(&json!({"type":"control_response", "response": {
            "subtype":"error", "request_id":id, "error":"Unknown model"
        }}));
        assert_eq!(m.model.as_deref(), Some("opus[1m]"));
        assert!(
            matches!(rejected.events.as_slice(), [AgentEvent::Error { message, fatal: false, .. }] if message == "model change failed: Unknown model")
        );
    }

    #[test]
    fn refusal_fallback_switches_model_and_retracts() {
        let mut m = mapper();
        let step = m.on_frame(&json!({
            "type": "system",
            "subtype": "model_refusal_fallback",
            "direction": "retry",
            "original_model": "claude-fable-5",
            "fallback_model": "claude-opus-4-8",
            "content": "Safety systems flagged this; retrying on Opus.",
            "api_refusal_category": "bio",
            "retracted_message_uuids": ["u-1", "u-2"],
            "uuid": "f-1",
            "session_id": "s",
        }));
        match &step.events[0] {
            AgentEvent::ModelSwitched {
                from,
                to,
                reason,
                retract_current_turn,
            } => {
                assert_eq!(from.as_deref(), Some("claude-fable-5"));
                assert_eq!(to, "claude-opus-4-8");
                assert_eq!(reason.as_deref(), Some("bio"));
                assert!(retract_current_turn);
            }
            other => panic!("expected ModelSwitched, got {other:?}"),
        }
        assert!(matches!(
            &step.events[1],
            AgentEvent::Notice { text } if text.contains("retrying on Opus")
        ));
        assert_eq!(
            step.events.len(),
            2,
            "model changes never masquerade as a new driver"
        );
        assert_eq!(m.model.as_deref(), Some("claude-opus-4-8"));
    }

    #[test]
    fn consent_fallback_and_status_mode_change_map() {
        let mut m = mapper();
        let step = m.on_frame(&json!({
            "type": "system",
            "subtype": "model_consent_fallback",
            "choice": "switch_default",
            "fallback_model": "default",
            "persisted_as_default": false,
        }));
        assert!(matches!(
            &step.events[0],
            AgentEvent::ModelSwitched { to, retract_current_turn: false, .. } if to == "default"
        ));

        let step = m.on_frame(&json!({
            "type": "system",
            "subtype": "status",
            "status": null,
            "permissionMode": "acceptEdits",
        }));
        assert_eq!(
            step.events[0],
            AgentEvent::ModeChanged {
                mode_id: "acceptEdits".into(),
                chosen: false
            }
        );
        // Unchanged mode re-announcements stay silent.
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "status", "permissionMode": "acceptEdits",
        }));
        assert!(step.events.is_empty());
    }

    #[test]
    fn superseding_assistant_message_retracts_before_appending() {
        let mut m = mapper();
        m.turn_active = true;
        let step = m.on_frame(&json!({
            "type": "assistant",
            "uuid": "a-2",
            "supersedes": ["a-1"],
            "message": { "id": "m2", "content": [{ "type": "text", "text": "replacement" }] },
        }));
        assert!(matches!(step.events[0], AgentEvent::MessagesSuperseded));
    }

    #[test]
    fn orphan_frame_opens_a_defensive_turn() {
        // A stream/assistant frame arriving with no active turn (a wrong queue
        // assumption or a parked-prompt replay) must open a TurnStarted rather
        // than stream into a phantom turn.
        let mut m = mapper();
        assert!(!m.turn_active);
        let step = m.on_frame(&json!({
            "type": "assistant",
            "message": { "id": "m1", "content": [{ "type": "tool_use", "id": "tu1",
                "name": "Bash", "input": { "command": "ls" } }] },
        }));
        assert!(
            matches!(&step.events[0], AgentEvent::TurnStarted { turn_id } if turn_id == "t1"),
            "orphan frame opens a turn first: {:?}",
            step.events
        );
        assert!(m.turn_active);
    }

    #[test]
    fn compaction_status_and_boundary_map_to_one_lifecycle() {
        let mut m = mapper();
        let start = m.on_frame(&json!({
            "type": "system",
            "subtype": "status",
            "status": "compacting",
        }));
        assert!(matches!(
            &start.events[..],
            [
                AgentEvent::TurnStarted { .. },
                AgentEvent::ContextCompaction {
                    phase: CompactionPhase::Started,
                    ..
                }
            ]
        ));
        let step = m.on_frame(&json!({
            "type": "system",
            "subtype": "compact_boundary",
            "compact_metadata": { "trigger": "auto", "pre_tokens": 168000 },
        }));
        assert!(matches!(
            &step.events[0],
            AgentEvent::ContextCompaction {
                phase: CompactionPhase::Completed,
                pre_tokens: Some(168000),
                ..
            }
        ));
        // The overlapping compact_result success frame must not duplicate the
        // completion notice after the richer boundary already supplied it.
        let duplicate = m.on_frame(&json!({
            "type": "system",
            "subtype": "status",
            "status": null,
            "compact_result": "success",
        }));
        assert!(duplicate.events.is_empty());
    }

    #[test]
    fn failed_compaction_settles_the_progress_lane() {
        let mut m = mapper();
        m.on_frame(&json!({
            "type": "system",
            "subtype": "status",
            "status": "compacting",
        }));
        let step = m.on_frame(&json!({
            "type": "system",
            "subtype": "status",
            "status": null,
            "compact_result": "failed",
            "compact_error": "Not enough messages to compact.",
        }));
        assert!(matches!(
            &step.events[0],
            AgentEvent::ContextCompaction {
                phase: CompactionPhase::Failed,
                ..
            }
        ));
    }

    /// Live 2.1.310 (Pass 53): `set_model claude-haiku-4-5` (200k) on a
    /// 368k-token Haiku 5.5 (1M) conversation. The ack comes with a replayed
    /// `/model` stdout frame; the next message's turn compacts first, with the
    /// previous model (`modelUsage` billed the summary to claude-haiku-5-5),
    /// then answers on the new one. One turn, with the compaction in it.
    #[test]
    fn a_switch_to_a_smaller_window_compacts_inside_the_next_turn() {
        let mut m = mapper();
        m.on_frame(
            &json!({"type": "system", "subtype": "init", "session_id": "native-1",
            "model": "claude-haiku-5-5", "capabilities": ["msg_lifecycle_v1"]}),
        );
        let step = m.on_command(AgentCommand::SetModel {
            model_id: "claude-haiku-4-5".into(),
        });
        let ctl = step.outbound[0]["request_id"].clone();
        let mut events = Vec::new();
        events.extend(m.on_frame(&json!({"type": "user", "message": {"role": "user",
            "content": "<local-command-stdout>Set model to `claude-haiku-4-5`</local-command-stdout>"},
            "parent_tool_use_id": null, "uuid": "e496eb9c", "isReplay": true})).events);
        events.extend(
            m.on_frame(&json!({"type": "control_response", "response": {
            "subtype": "success", "request_id": ctl,
            "response": {"model": "claude-haiku-4-5"}}}))
                .events,
        );
        let (ours, step) = send_text(&mut m, "Reply with just: ok", false);
        events.extend(step.events);
        for frame in [
            lifecycle(&ours, "queued"),
            lifecycle(&ours, "started"),
            json!({"type": "system", "subtype": "init", "session_id": "native-1",
                "model": "claude-haiku-4-5", "capabilities": ["msg_lifecycle_v1"]}),
            json!({"type": "system", "subtype": "status", "status": "requesting",
                "user_message_uuids": [ours]}),
            json!({"type": "system", "subtype": "status", "status": "compacting",
                "compact_output_chars": 0}),
            json!({"type": "system", "subtype": "status", "status": null,
                "compact_result": "success"}),
            json!({"type": "system", "subtype": "compact_boundary", "compact_metadata": {
                "trigger": "auto", "pre_tokens": 368181, "post_tokens": 3537}}),
            json!({"type": "user", "parent_tool_use_id": null, "isSynthetic": true,
                "uuid": "u-summary", "message": {"role": "user", "content": [{"type": "text",
                "text": "This session is being continued from a previous conversation that \
                    ran out of context. The summary below covers the earlier portion of the \
                    conversation.\n\nSummary:\n1. Primary Request and Intent: ..."}]}}),
            text_frame("msg_011CgLDB", "claude-haiku-4-5-20251001", "ok"),
            result_frame(),
            lifecycle(&ours, "completed"),
        ] {
            events.extend(m.on_frame(&frame).events);
        }
        let kinds: Vec<&str> = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::TurnStarted { .. } => Some("turn"),
                AgentEvent::ContextCompaction {
                    phase: CompactionPhase::Started,
                    ..
                } => Some("compacting"),
                AgentEvent::ContextCompaction {
                    phase: CompactionPhase::Completed,
                    ..
                } => Some("compacted"),
                AgentEvent::ModelSwitched { reason: None, .. } => Some("switched"),
                AgentEvent::UserMessage { .. } => Some("user"),
                AgentEvent::TurnCompleted { .. } => Some("done"),
                _ => None,
            })
            .collect();
        assert_eq!(
            kinds,
            [
                "switched",
                "user",
                "turn",
                "compacting",
                "compacted",
                "done"
            ],
            "{events:?}"
        );
        assert!(events.iter().any(|e| matches!(
            e,
            AgentEvent::ContextCompaction {
                pre_tokens: Some(368181),
                ..
            }
        )));
    }

    #[test]
    fn interrupted_compaction_does_not_suppress_the_next_lifecycle() {
        let mut m = mapper();
        m.on_frame(&json!({
            "type": "system",
            "subtype": "status",
            "status": "compacting",
        }));

        // A user stop can end the turn without a compact_result frame. The
        // UI settles from TurnAborted, and the mapper guard must settle too.
        let aborted = m.on_frame(&json!({ "type": "result", "is_error": true }));
        assert!(aborted
            .events
            .iter()
            .any(|event| matches!(event, AgentEvent::TurnAborted { .. })));
        assert!(!m.compaction_active);
        assert!(m.compaction_completed);

        let restarted = m.on_frame(&json!({
            "type": "system",
            "subtype": "status",
            "status": "compacting",
        }));
        assert!(matches!(
            &restarted.events[..],
            [
                AgentEvent::TurnStarted { .. },
                AgentEvent::ContextCompaction {
                    phase: CompactionPhase::Started,
                    ..
                }
            ]
        ));

        m.on_frame(&json!({
            "type": "system",
            "subtype": "compact_boundary",
            "compact_metadata": { "pre_tokens": 84000 },
        }));
        m.on_frame(&json!({ "type": "result", "is_error": false }));
        m.on_command(AgentCommand::Send {
            blocks: vec![ContentBlock::Text {
                text: "next turn".into(),
            }],
        });
        let standalone = m.on_frame(&json!({
            "type": "system",
            "subtype": "compact_boundary",
            "compact_metadata": { "pre_tokens": 42000 },
        }));
        assert!(matches!(
            &standalone.events[0],
            AgentEvent::ContextCompaction {
                phase: CompactionPhase::Completed,
                pre_tokens: Some(42000),
                ..
            }
        ));
    }

    /// Live 2.1.302 order: the success status lands BEFORE the boundary, and
    /// only the boundary says who started it and how much it summarized.
    #[test]
    fn success_status_waits_for_the_boundary_that_carries_the_trigger() {
        let mut m = mapper();
        m.on_frame(&json!({
            "type": "system", "subtype": "status", "status": "compacting",
            "compact_output_chars": 0,
        }));
        let success = m.on_frame(&json!({
            "type": "system", "subtype": "status", "status": null,
            "compact_result": "success",
        }));
        assert!(success.events.is_empty(), "{:?}", success.events);
        let boundary = m.on_frame(&json!({
            "type": "system", "subtype": "compact_boundary",
            "compact_metadata": { "trigger": "auto", "pre_tokens": 27506,
                "post_tokens": 2499, "duration_ms": 4650 },
        }));
        assert_eq!(
            boundary.events,
            vec![AgentEvent::ContextCompaction {
                phase: CompactionPhase::Completed,
                pre_tokens: Some(27506),
                trigger: Some(CompactionTrigger::Auto),
            }]
        );
        let end = m.on_frame(&json!({ "type": "result", "is_error": false }));
        assert!(!end
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::ContextCompaction { .. })));
    }

    #[test]
    fn a_success_without_a_boundary_completes_at_the_turn_end() {
        let mut m = mapper();
        m.on_frame(&json!({ "type": "system", "subtype": "status", "status": "compacting" }));
        m.on_frame(&json!({
            "type": "system", "subtype": "status", "status": null,
            "compact_result": "success",
        }));
        let end = m.on_frame(&json!({ "type": "result", "is_error": false }));
        assert!(end.events.contains(&AgentEvent::ContextCompaction {
            phase: CompactionPhase::Completed,
            pre_tokens: None,
            trigger: None,
        }));
    }

    /// An auto compaction mid-turn whose boundary never comes must not read
    /// "compacting" for the rest of the turn: the model's next output ends it.
    #[test]
    fn a_success_without_a_boundary_completes_when_output_resumes() {
        let mut m = mapper();
        m.on_frame(&json!({ "type": "system", "subtype": "status", "status": "compacting" }));
        m.on_frame(&json!({
            "type": "system", "subtype": "status", "status": null,
            "compact_result": "success",
        }));
        let resumed = m.on_frame(&json!({
            "type": "stream_event",
            "event": { "type": "message_start", "message": { "id": "msg-1" } },
        }));
        assert!(resumed.events.contains(&AgentEvent::ContextCompaction {
            phase: CompactionPhase::Completed,
            pre_tokens: None,
            trigger: None,
        }));
        let end = m.on_frame(&json!({ "type": "result", "is_error": false }));
        assert!(!end
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::ContextCompaction { .. })));
    }

    #[test]
    fn manual_boundary_is_tagged_manual() {
        let mut m = mapper();
        m.on_frame(&json!({ "type": "system", "subtype": "status", "status": "compacting" }));
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "compact_boundary",
            "compact_metadata": { "trigger": "manual", "pre_tokens": 27477 },
        }));
        assert!(matches!(
            &step.events[0],
            AgentEvent::ContextCompaction {
                trigger: Some(CompactionTrigger::Manual),
                ..
            }
        ));
    }

    /// Answer the control request `request` sent (its first outbound frame).
    fn answer(m: &mut ClaudeMapper, request: &DriverStep, response: Value) -> DriverStep {
        m.on_frame(&json!({"type":"control_response", "response": {
            "subtype":"success", "request_id":request.outbound[0]["request_id"],
            "response": response,
        }}))
    }

    fn auto_compact_events(step: &DriverStep) -> Vec<&AgentEvent> {
        step.events
            .iter()
            .filter(|e| matches!(e, AgentEvent::AutoCompact { .. }))
            .collect()
    }

    /// The per-chat switch rides the session flag layer and reads back from
    /// get_settings `effective` (live 2.1.302); the read that follows the
    /// user's own apply carries their pick, and it is not an effort pick.
    #[test]
    fn auto_compact_applies_to_the_flag_layer_and_reads_back() {
        let mut m = mapper();
        let apply = m.on_command(AgentCommand::SetAutoCompact { enabled: false });
        assert_eq!(
            apply.outbound[0]["request"]["subtype"],
            "apply_flag_settings"
        );
        assert_eq!(
            apply.outbound[0]["request"]["settings"],
            json!({ "autoCompactEnabled": false })
        );
        let ack = answer(&mut m, &apply, Value::Null);
        assert_eq!(ack.outbound[0]["request"]["subtype"], "get_settings");
        let read = answer(
            &mut m,
            &ack,
            json!({
                "applied":{"effort":"medium","ultracode":false},
                "effective":{"autoCompactEnabled":false},
                "sources":[{"source":"flagSettings","settings":{"autoCompactEnabled":false}}]
            }),
        );
        assert_eq!(
            read.events,
            vec![
                AgentEvent::EffortState {
                    effort: Some("medium".into()),
                    ultracode: false,
                    chosen: false,
                },
                AgentEvent::AutoCompact {
                    enabled: false,
                    disabled_by: None,
                    picked: Some(false),
                },
            ]
        );
    }

    /// `CLAUDE_AUTOCOMPACT_PCT_OVERRIDE` as the CLI reads it (`parseFloat`,
    /// then used only above 0 and at most 100).
    #[test]
    fn autocompact_pct_reads_like_the_cli() {
        assert_eq!(autocompact_pct(&json!("80")), Some(80.0));
        assert_eq!(autocompact_pct(&json!(" 7.5")), Some(7.5));
        assert_eq!(autocompact_pct(&json!("80%")), Some(80.0));
        assert_eq!(autocompact_pct(&json!("8e1")), Some(80.0));
        assert_eq!(autocompact_pct(&json!("75e")), Some(75.0));
        assert_eq!(autocompact_pct(&json!("1.5.2")), Some(1.5));
        assert_eq!(autocompact_pct(&json!("inf")), None);
        assert_eq!(autocompact_pct(&json!("5.")), Some(5.0));
        assert_eq!(autocompact_pct(&json!(".5x")), Some(0.5));
        assert_eq!(autocompact_pct(&json!("8e+1%")), Some(80.0));
        assert_eq!(autocompact_pct(&json!("\u{feff}80")), Some(80.0));
        assert_eq!(autocompact_pct(&json!("\u{85}80")), None);
        // No length cap: a long spelling still reads as the CLI reads it.
        let padded = format!("{}80", "0".repeat(40));
        assert_eq!(autocompact_pct(&json!(padded)), Some(80.0));
        assert_eq!(autocompact_pct(&json!(42)), Some(42.0));
        assert_eq!(autocompact_pct(&json!("100")), Some(100.0));
        assert_eq!(autocompact_pct(&json!("0")), None);
        assert_eq!(autocompact_pct(&json!("150")), None);
        assert_eq!(autocompact_pct(&json!("-5")), None);
        assert_eq!(autocompact_pct(&json!("abc")), None);
        assert_eq!(autocompact_pct(&json!(true)), None);
    }

    /// The merged settings' threshold lands on the turn-end meter where the
    /// CLI compacts: `min(floor((threshold + 13k) × pct / 100), threshold)`
    /// from its own `get_context_usage` (live 2.1.310: 967,000 reported for
    /// a 1M window; 80% compacts at 784,000). Nothing at the CLI's default,
    /// while it compacts only on "prompt is too long", or with it off.
    #[test]
    fn auto_compact_at_follows_the_merged_settings_env() {
        fn meter(m: &mut ClaudeMapper, usage: Value) -> Option<Option<u64>> {
            let mut step = DriverStep::default();
            m.refresh_context_usage(&mut step);
            let answered = answer(m, &step, usage);
            answered.events.iter().find_map(|e| match e {
                AgentEvent::ContextUsage {
                    auto_compact_at, ..
                } => Some(*auto_compact_at),
                _ => None,
            })
        }
        let usage = |source: &str, enabled: bool| {
            json!({
                "totalTokens": 32_052, "rawMaxTokens": 1_000_000, "percentage": 3,
                "autoCompactThreshold": 967_000, "autocompactSource": source,
                "isAutoCompactEnabled": enabled,
            })
        };
        let mut m = mapper();
        assert_eq!(meter(&mut m, usage("model-default", true)), Some(None));
        let mut settings = DriverStep::default();
        m.request_settings(&mut settings);
        answer(
            &mut m,
            &settings,
            json!({"applied":{}, "effective":{"env":{"CLAUDE_AUTOCOMPACT_PCT_OVERRIDE":"80"}}}),
        );
        assert_eq!(
            meter(&mut m, usage("model-default", true)),
            Some(Some(784_000))
        );
        // A window from settings (`autoCompactWindow` 800k: threshold 767k).
        let mut small = usage("settings", true);
        small["autoCompactThreshold"] = json!(767_000);
        assert_eq!(meter(&mut m, small), Some(Some(624_000)));
        // Above the CLI's own threshold the percentage changes nothing.
        let mut m99 = mapper();
        let mut settings = DriverStep::default();
        m99.request_settings(&mut settings);
        answer(
            &mut m99,
            &settings,
            json!({"applied":{}, "effective":{"env":{"CLAUDE_AUTOCOMPACT_PCT_OVERRIDE":"99.5"}}}),
        );
        assert_eq!(
            meter(&mut m99, usage("model-default", true)),
            Some(Some(967_000))
        );
        assert_eq!(meter(&mut m, usage("auto", true)), Some(None));
        assert_eq!(meter(&mut m, usage("model-default", false)), Some(None));
        let mut unnamed = usage("model-default", true);
        unnamed.as_object_mut().unwrap().remove("autocompactSource");
        assert_eq!(meter(&mut m, unnamed), Some(None));
    }

    /// A setting that reads on is confirmed with get_context_usage before
    /// anything is journaled (no On that then flips); the answer is learned
    /// once, later reads dedupe, and a CLI without the merged view offers
    /// no switch at all.
    #[test]
    fn auto_compact_on_waits_for_the_cli_then_dedupes() {
        let mut m = mapper();
        let mut settings = DriverStep::default();
        m.request_settings(&mut settings);
        // Absent key in the merged view = the CLI's default (on).
        let read = answer(&mut m, &settings, json!({"applied":{}, "effective":{}}));
        assert!(auto_compact_events(&read).is_empty());
        assert_eq!(read.outbound[0]["request"]["subtype"], "get_context_usage");
        let check = answer(
            &mut m,
            &read,
            json!({"totalTokens": 1, "rawMaxTokens": 10, "isAutoCompactEnabled": true}),
        );
        assert_eq!(
            check.events,
            vec![AgentEvent::AutoCompact {
                enabled: true,
                disabled_by: None,
                picked: None,
            }],
            "the check feeds no context meter"
        );
        let mut again = DriverStep::default();
        m.request_settings(&mut again);
        let again = answer(&mut m, &again, json!({"applied":{}, "effective":{}}));
        assert!(again.outbound.is_empty(), "the environment is learned once");
        assert!(auto_compact_events(&again).is_empty());

        let mut old = mapper();
        let mut legacy = DriverStep::default();
        old.request_settings(&mut legacy);
        let legacy = answer(&mut old, &legacy, json!({"applied":{}}));
        assert!(legacy.outbound.is_empty());
        assert!(auto_compact_events(&legacy).is_empty());
    }

    /// `DISABLE_AUTO_COMPACT` / `DISABLE_COMPACT` hold it off whatever the
    /// setting says, and only get_context_usage says so (live 2.1.302):
    /// `isAutoCompactEnabled: false` while the flag layer reads on. Without
    /// `/compact` in the catalog the variable is `DISABLE_COMPACT`.
    #[test]
    fn the_environment_holding_auto_compact_off_is_named() {
        for (catalog, var) in [
            (
                json!({ "commands": [{ "name": "compact" }] }),
                "DISABLE_AUTO_COMPACT",
            ),
            (
                json!({ "commands": [{ "name": "review" }] }),
                "DISABLE_COMPACT",
            ),
        ] {
            let mut m = ClaudeMapper::new(Some("native-1".into()), None, &catalog);
            let mut settings = DriverStep::default();
            m.request_settings(&mut settings);
            let read = answer(&mut m, &settings, json!({"applied":{}, "effective":{}}));
            let check = answer(&mut m, &read, json!({"isAutoCompactEnabled": false}));
            assert_eq!(
                check.events,
                vec![AgentEvent::AutoCompact {
                    enabled: false,
                    disabled_by: Some(var.into()),
                    picked: None,
                }]
            );
            // A pick still settles (and is remembered), held off all the same.
            let apply = m.on_command(AgentCommand::SetAutoCompact { enabled: true });
            let ack = answer(&mut m, &apply, Value::Null);
            let read = answer(
                &mut m,
                &ack,
                json!({"applied":{}, "effective":{"autoCompactEnabled":true}}),
            );
            assert_eq!(
                auto_compact_events(&read),
                vec![&AgentEvent::AutoCompact {
                    enabled: false,
                    disabled_by: Some(var.into()),
                    picked: Some(true),
                }]
            );
        }
    }

    /// Off at spawn says nothing about the environment; switching it on
    /// asks, and a turn-end meter read that was asked while it was off
    /// never blames the environment.
    #[test]
    fn auto_compact_off_learns_the_environment_when_switched_on() {
        let mut m = mapper();
        let mut settings = DriverStep::default();
        m.request_settings(&mut settings);
        let read = answer(
            &mut m,
            &settings,
            json!({"applied":{}, "effective":{"autoCompactEnabled":false}}),
        );
        assert_eq!(
            auto_compact_events(&read),
            vec![&AgentEvent::AutoCompact {
                enabled: false,
                disabled_by: None,
                picked: None,
            }]
        );
        assert!(read.outbound.is_empty());
        // A meter refresh asked while off; it lands after the switch on.
        let mut meter = DriverStep::default();
        m.refresh_context_usage(&mut meter);
        let apply = m.on_command(AgentCommand::SetAutoCompact { enabled: true });
        let ack = answer(&mut m, &apply, Value::Null);
        let read = answer(
            &mut m,
            &ack,
            json!({"applied":{}, "effective":{"autoCompactEnabled":true}}),
        );
        assert!(auto_compact_events(&read).is_empty());
        let stale = answer(
            &mut m,
            &meter,
            json!({"totalTokens": 5, "rawMaxTokens": 10, "isAutoCompactEnabled": false}),
        );
        assert!(auto_compact_events(&stale).is_empty());
        assert!(stale
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::ContextUsage { .. })));
        let check = answer(&mut m, &read, json!({"isAutoCompactEnabled": true}));
        assert_eq!(
            check.events,
            vec![AgentEvent::AutoCompact {
                enabled: true,
                disabled_by: None,
                picked: Some(true),
            }]
        );
    }

    /// Switched on, then off before the CLI answered the check: the stale
    /// answer settles nothing, so the conversation keeps the last pick.
    #[test]
    fn an_overtaken_auto_compact_check_keeps_the_last_pick() {
        let mut m = mapper();
        let on = m.on_command(AgentCommand::SetAutoCompact { enabled: true });
        let ack = answer(&mut m, &on, Value::Null);
        let check = answer(
            &mut m,
            &ack,
            json!({"applied":{}, "effective":{"autoCompactEnabled":true}}),
        );
        assert_eq!(check.outbound[0]["request"]["subtype"], "get_context_usage");
        let off = m.on_command(AgentCommand::SetAutoCompact { enabled: false });
        let ack = answer(&mut m, &off, Value::Null);
        let read = answer(
            &mut m,
            &ack,
            json!({"applied":{}, "effective":{"autoCompactEnabled":false}}),
        );
        assert_eq!(
            auto_compact_events(&read),
            vec![&AgentEvent::AutoCompact {
                enabled: false,
                disabled_by: None,
                picked: Some(false),
            }]
        );
        let stale = answer(&mut m, &check, json!({"isAutoCompactEnabled": false}));
        assert!(auto_compact_events(&stale).is_empty(), "{:?}", stale.events);
    }

    /// Switched on, then off before the on read-back landed: the check that
    /// read asks is answered with the off already applied, which is the
    /// switch, not the environment.
    #[test]
    fn a_check_behind_an_unread_switch_never_blames_the_environment() {
        let mut m = mapper();
        let mut settings = DriverStep::default();
        m.request_settings(&mut settings);
        answer(
            &mut m,
            &settings,
            json!({"applied":{}, "effective":{"autoCompactEnabled":false}}),
        );
        let on = m.on_command(AgentCommand::SetAutoCompact { enabled: true });
        let on_ack = answer(&mut m, &on, Value::Null);
        let off = m.on_command(AgentCommand::SetAutoCompact { enabled: false });
        let on_read = answer(
            &mut m,
            &on_ack,
            json!({"applied":{}, "effective":{"autoCompactEnabled":true}}),
        );
        assert_eq!(
            on_read.outbound[0]["request"]["subtype"],
            "get_context_usage"
        );
        let off_ack = answer(&mut m, &off, Value::Null);
        let check = answer(&mut m, &on_read, json!({"isAutoCompactEnabled": false}));
        assert!(auto_compact_events(&check).is_empty(), "{:?}", check.events);
        let off_read = answer(
            &mut m,
            &off_ack,
            json!({"applied":{}, "effective":{"autoCompactEnabled":false}}),
        );
        assert_eq!(
            auto_compact_events(&off_read),
            vec![&AgentEvent::AutoCompact {
                enabled: false,
                disabled_by: None,
                picked: Some(false),
            }]
        );
    }

    /// Switched off while the on check was out: the CLI can answer with the
    /// off applied before its read-back lands, which is the switch, not the
    /// environment.
    #[test]
    fn a_switch_after_the_check_never_blames_the_environment() {
        let mut m = mapper();
        let mut settings = DriverStep::default();
        m.request_settings(&mut settings);
        let read = answer(&mut m, &settings, json!({"applied":{}, "effective":{}}));
        assert_eq!(read.outbound[0]["request"]["subtype"], "get_context_usage");
        let off = m.on_command(AgentCommand::SetAutoCompact { enabled: false });
        let off_ack = answer(&mut m, &off, Value::Null);
        let check = answer(&mut m, &read, json!({"isAutoCompactEnabled": false}));
        assert!(auto_compact_events(&check).is_empty(), "{:?}", check.events);
        let off_read = answer(
            &mut m,
            &off_ack,
            json!({"applied":{}, "effective":{"autoCompactEnabled":false}}),
        );
        assert_eq!(
            auto_compact_events(&off_read),
            vec![&AgentEvent::AutoCompact {
                enabled: false,
                disabled_by: None,
                picked: Some(false),
            }]
        );
    }

    /// A refused switch is re-read, so the checks after it are not left
    /// waiting on a read-back that never comes.
    #[test]
    fn a_refused_switch_is_re_read() {
        let mut m = mapper();
        let on = m.on_command(AgentCommand::SetAutoCompact { enabled: true });
        let refused = m.on_frame(&json!({"type":"control_response", "response": {
            "subtype":"error", "request_id":on.outbound[0]["request_id"], "error":"nope",
        }}));
        assert_eq!(refused.outbound[0]["request"]["subtype"], "get_settings");
        let read = answer(&mut m, &refused, json!({"applied":{}, "effective":{}}));
        let check = answer(&mut m, &read, json!({"isAutoCompactEnabled": false}));
        assert_eq!(
            auto_compact_events(&check),
            vec![&AgentEvent::AutoCompact {
                enabled: false,
                disabled_by: Some("DISABLE_AUTO_COMPACT".into()),
                picked: None,
            }]
        );
    }

    /// A refused check leaves the setting in charge, with no error row.
    #[test]
    fn a_refused_auto_compact_check_is_silent() {
        let mut m = mapper();
        let mut settings = DriverStep::default();
        m.request_settings(&mut settings);
        let read = answer(&mut m, &settings, json!({"applied":{}, "effective":{}}));
        let refused = m.on_frame(&json!({"type":"control_response", "response": {
            "subtype":"error", "request_id":read.outbound[0]["request_id"], "error":"nope",
        }}));
        assert_eq!(
            refused.events,
            vec![AgentEvent::AutoCompact {
                enabled: true,
                disabled_by: None,
                picked: None,
            }]
        );
    }

    /// Auto-compact off and a full window: the CLI ends the turn without a
    /// request (live 2.1.302, `terminal_reason: "blocking_limit"`).
    #[test]
    fn blocking_limit_says_how_to_continue() {
        let mut m = mapper();
        m.turn_active = true;
        let step = m.on_frame(&json!({
            "type": "result", "subtype": "success", "is_error": true,
            "result": "Prompt is too long", "terminal_reason": "blocking_limit",
        }));
        assert!(step.events.iter().any(|e| matches!(
            e,
            AgentEvent::TurnAborted { reason, .. } if reason == "Prompt is too long"
        )));
        assert!(step.events.iter().any(|e| matches!(
            e,
            AgentEvent::Notice { text } if text.contains("/compact")
        )));
    }

    #[test]
    fn watchdog_abort_also_resets_the_compaction_guard() {
        let mut m = mapper();
        m.on_frame(&json!({
            "type": "system",
            "subtype": "status",
            "status": "compacting",
        }));
        m.on_command(AgentCommand::Interrupt);
        for _ in 0..INTERRUPT_GRACE_TICKS {
            m.tick();
        }
        assert!(!m.turn_active);
        assert!(!m.compaction_active);
        assert!(m.compaction_completed);

        let restarted = m.on_frame(&json!({
            "type": "system",
            "subtype": "status",
            "status": "compacting",
        }));
        assert!(restarted.events.iter().any(|event| matches!(
            event,
            AgentEvent::ContextCompaction {
                phase: CompactionPhase::Started,
                ..
            }
        )));
    }

    #[test]
    fn subagent_frames_are_skipped() {
        let mut m = mapper();
        let step = m.on_frame(&json!({
            "type": "assistant",
            "parent_tool_use_id": "tu-parent",
            "message": { "id": "m9", "content": [{ "type": "text", "text": "sub" }] },
        }));
        assert!(step.events.is_empty());
    }

    /// 2.1.300's `initialize` names its own version: it fills in for a
    /// failed launcher probe and never overrides one that worked.
    #[test]
    fn initialize_version_backs_up_a_failed_probe() {
        let catalog = json!({ "commands": [], "claude_code_version": "2.1.300" });
        let version = |m: ClaudeMapper| match m.init_event() {
            AgentEvent::Init { agent_version, .. } => agent_version,
            other => panic!("expected Init, got {other:?}"),
        };
        assert_eq!(
            version(ClaudeMapper::new(None, None, &catalog)).as_deref(),
            Some("2.1.300")
        );
        assert_eq!(
            version(ClaudeMapper::new(
                None,
                Some("2.1.300 (Claude Code)".into()),
                &catalog
            ))
            .as_deref(),
            Some("2.1.300 (Claude Code)")
        );
        assert_eq!(
            version(ClaudeMapper::new(None, None, &json!({ "commands": [] }))),
            None
        );
    }

    // --- 2.1.259 surface: initialize extras, Remote Control, new frames --

    #[test]
    fn initialize_extras_seed_mode_and_remote_control_offer() {
        let m = ClaudeMapper::new(
            None,
            None,
            &json!({
                "commands": [],
                "remote_control_available": true,
                "remote_control_auto_enable": true,
                "current_permission_mode": "plan",
            }),
        );
        match m.init_event() {
            AgentEvent::Init {
                current_mode,
                remote_control_available,
                remote_control_auto_enable,
                ..
            } => {
                assert_eq!(current_mode.as_deref(), Some("plan"));
                assert!(remote_control_available);
                assert!(remote_control_auto_enable);
            }
            other => panic!("expected Init, got {other:?}"),
        }
        // Older CLIs: no offer keys → available (the CLI's own docstring),
        // no auto-on verdict, mode unknown until a status frame.
        let m = ClaudeMapper::new(None, None, &json!({ "commands": [] }));
        match m.init_event() {
            AgentEvent::Init {
                current_mode,
                remote_control_available,
                remote_control_auto_enable,
                ..
            } => {
                assert_eq!(current_mode, None);
                assert!(remote_control_available);
                assert!(!remote_control_auto_enable);
            }
            other => panic!("expected Init, got {other:?}"),
        }
    }

    /// The live 2.1.259 order: enable → `bridge_state ready` (before the ack)
    /// → the ack with the session link → `bridge_state connected`; disable
    /// acks null. Every hop journals one RemoteControl level-set.
    #[test]
    fn remote_control_roundtrip_tracks_bridge_state() {
        let mut m = mapper();
        let step = m.on_command(AgentCommand::SetRemoteControl {
            enabled: true,
            name: Some("chimaera probe".into()),
        });
        assert_eq!(
            step.events[0],
            AgentEvent::RemoteControl {
                state: RemoteControlState::Connecting,
                session_url: None,
                name: Some("chimaera · chimaera probe".into()),
                detail: None,
            }
        );
        let request = &step.outbound[0]["request"];
        assert_eq!(request["subtype"], "remote_control");
        assert_eq!(request["enabled"], true);
        assert_eq!(request["name"], "chimaera · chimaera probe");
        assert_eq!(request["keep_session_on_exit"], false);
        let ctl_id = step.outbound[0]["request_id"].as_str().unwrap().to_string();

        // `ready` re-announces Connecting with nothing new → silent.
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "bridge_state", "state": "ready",
        }));
        assert!(
            step.events.is_empty(),
            "duplicate state, no detail: {:?}",
            step.events
        );

        let step = m.on_frame(&json!({
            "type": "control_response",
            "response": {
                "subtype": "success", "request_id": ctl_id,
                "response": {
                    "session_url": "https://claude.ai/code/session_01X",
                    "connect_url": "https://claude.ai/code?environment=",
                    "environment_id": "", "bridge_epoch": 1,
                    "bridge_session_id": "cse_01X",
                },
            },
        }));
        assert_eq!(
            step.events[0],
            AgentEvent::RemoteControl {
                state: RemoteControlState::Connecting,
                session_url: Some("https://claude.ai/code/session_01X".into()),
                name: Some("chimaera · chimaera probe".into()),
                detail: None,
            }
        );
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "bridge_state", "state": "connected", "bridge_epoch": 1,
        }));
        assert_eq!(
            step.events[0],
            AgentEvent::RemoteControl {
                state: RemoteControlState::Connected,
                session_url: Some("https://claude.ai/code/session_01X".into()),
                name: Some("chimaera · chimaera probe".into()),
                detail: None,
            }
        );
        // An unknown bridge word is surfaced verbatim, never swallowed.
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "bridge_state", "state": "degraded",
            "detail": "backend slow",
        }));
        assert_eq!(
            step.events[0],
            AgentEvent::Notice {
                text: "Remote Control: degraded — backend slow".into()
            }
        );

        let step = m.on_command(AgentCommand::SetRemoteControl {
            enabled: false,
            name: None,
        });
        assert!(
            step.events.is_empty(),
            "disable journals on the ack, not optimistically"
        );
        assert_eq!(step.outbound[0]["request"]["enabled"], false);
        let ctl_id = step.outbound[0]["request_id"].as_str().unwrap().to_string();
        let step = m.on_frame(&json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": ctl_id, "response": null },
        }));
        assert_eq!(
            step.events[0],
            AgentEvent::RemoteControl {
                state: RemoteControlState::Off,
                session_url: None,
                name: None,
                detail: None,
            }
        );
        // Off twice stays one line.
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "bridge_state", "state": "disconnected",
        }));
        assert!(step.events.is_empty());
    }

    #[test]
    fn refused_remote_control_enable_is_an_error_state_with_the_clis_words() {
        let mut m = mapper();
        let step = m.on_command(AgentCommand::SetRemoteControl {
            enabled: true,
            name: None,
        });
        let ctl_id = step.outbound[0]["request_id"].as_str().unwrap().to_string();
        let step = m.on_frame(&json!({
            "type": "control_response",
            "response": {
                "subtype": "error", "request_id": ctl_id,
                "error": "Remote Control is only available with claude.ai subscriptions.",
            },
        }));
        // The CLI's sentence is journaled as a Notice (replay-visible), then
        // the Error state the chip shows.
        assert!(matches!(
            &step.events[0],
            AgentEvent::Notice { text } if text.contains("claude.ai subscriptions")
        ));
        assert_eq!(
            step.events[1],
            AgentEvent::RemoteControl {
                state: RemoteControlState::Error,
                session_url: None,
                name: None,
                detail: Some(
                    "Remote Control is only available with claude.ai subscriptions.".into()
                ),
            }
        );
        // Teardown after a refusal has nothing live to switch off.
        assert!(m
            .drain_pending()
            .iter()
            .all(|e| !matches!(e, AgentEvent::RemoteControl { .. })));
    }

    #[test]
    fn live_bridge_is_switched_off_at_teardown() {
        let mut m = mapper();
        m.on_command(AgentCommand::SetRemoteControl {
            enabled: true,
            name: Some("probe".into()),
        });
        m.on_frame(&json!({ "type": "system", "subtype": "bridge_state", "state": "connected" }));
        let events = m.drain_pending();
        assert!(events.iter().any(|e| matches!(
            e,
            AgentEvent::RemoteControl { state: RemoteControlState::Off, detail: Some(d), .. }
                if d.contains("process ended")
        )));
    }

    /// A text `user` frame we never wrote is a Remote Control injection —
    /// but ONLY while the bridge is connected, never for replays, tool
    /// results, subagent frames, or our own uuids.
    #[test]
    fn remote_origin_user_frames_render_only_while_connected() {
        let mut m = mapper();
        let foreign = |uuid: &str| {
            json!({
                "type": "user", "uuid": uuid, "session_id": "native-1",
                "parent_tool_use_id": null,
                "message": { "role": "user", "content": [
                    { "type": "text", "text": "from my phone" },
                    { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AA==" } },
                ]},
            })
        };
        // Bridge off: nothing.
        assert!(m.on_frame(&foreign("u-off")).events.is_empty());

        m.on_command(AgentCommand::SetRemoteControl {
            enabled: true,
            name: None,
        });
        m.on_frame(&json!({ "type": "system", "subtype": "bridge_state", "state": "connected" }));
        let step = m.on_frame(&foreign("u-phone"));
        assert_eq!(
            step.events[0],
            AgentEvent::UserMessage {
                text: "from my phone".into(),
                attachments: 1,
                attachment_paths: Vec::new(),
                id: None,
                queued: false,
                after_turn: false,
                origin: Some("remote".into()),
            }
        );
        // A `--replay-user-messages` echo of a message is not a new one.
        let mut replay = foreign("u-replay");
        replay["isReplay"] = json!(true);
        assert!(m.on_frame(&replay).events.is_empty());
        // Our own send, echoed back with our uuid: not remote.
        let step = m.on_command(AgentCommand::Send {
            blocks: vec![ContentBlock::Text {
                text: "mine".into(),
            }],
        });
        let mine = match &step.events[0] {
            AgentEvent::UserMessage { id: Some(id), .. } => id.clone(),
            other => panic!("expected UserMessage, got {other:?}"),
        };
        assert!(m.on_frame(&foreign(&mine)).events.is_empty());
        // A subagent-tagged frame is the subagent's transcript, not ours.
        let mut sub = foreign("u-sub");
        sub["parent_tool_use_id"] = json!("tu-agent");
        assert!(m.on_frame(&sub).events.is_empty());
        // A tool_result carrier renders through on_tool_results only.
        let step = m.on_frame(&json!({
            "type": "user", "uuid": "u-tr", "parent_tool_use_id": null,
            "message": { "role": "user", "content": [
                { "type": "tool_result", "tool_use_id": "tu-x", "content": "ok" },
            ]},
        }));
        assert!(step
            .events
            .iter()
            .all(|e| !matches!(e, AgentEvent::UserMessage { .. })));
    }

    #[test]
    fn informational_and_local_command_output_become_notices() {
        let mut m = mapper();
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "informational",
            "content": "SessionStart:startup says: hello", "level": "notice",
        }));
        assert_eq!(
            step.events[0],
            AgentEvent::Notice {
                text: "SessionStart:startup says: hello".into()
            }
        );
        // `info` is transcript-mode only in the official client.
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "informational", "content": "quiet", "level": "info",
        }));
        assert!(step.events.is_empty());
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "local_command_output",
            "content": "<local-command-stdout>Context: 12%</local-command-stdout><local-command-stderr>warn</local-command-stderr>",
        }));
        assert_eq!(
            step.events[0],
            AgentEvent::Notice {
                text: "Context: 12%\nwarn".into()
            }
        );
    }

    #[test]
    fn init_frame_mcp_server_errors_surface_once() {
        let mut m = mapper();
        let step = m.on_frame(&json!({
            "type": "system", "subtype": "init", "session_id": "native-9",
            "model": "claude-opus-5", "permissionMode": "default",
            "mcp_server_errors": [
                { "name": "broken", "type": "url_missing_type", "message": "a `url` entry with no `type`" },
                { "name": "nameless" },
            ],
        }));
        assert!(matches!(&step.events[0], AgentEvent::Init { .. }));
        assert_eq!(
            step.events[1],
            AgentEvent::Notice {
                text: "MCP server config skipped: broken (a `url` entry with no `type`), nameless"
                    .into()
            }
        );
    }

    /// `init` comes again at every turn start with the same lists: each
    /// line is said once, and again only when it changes.
    #[test]
    fn init_error_lists_are_not_repeated_every_turn() {
        let mut m = mapper();
        // Live 2.1.332 (`--plugin-dir` naming a missing folder).
        let init = |errors: Value| {
            json!({
                "type": "system", "subtype": "init", "session_id": "native-9",
                "model": "claude-haiku-5-5", "permissionMode": "default",
                "mcp_server_errors": [{ "name": "broken", "message": "no type" }],
                "plugin_errors": errors,
            })
        };
        let missing = json!([{
            "plugin": "inline[0]", "type": "path-not-found",
            "message": "Path not found: /nonexistent/chimaera-probe-plugin",
            "path": "/nonexistent/chimaera-probe-plugin",
        }]);
        let notices = |step: &DriverStep| -> Vec<String> {
            step.events
                .iter()
                .filter_map(|e| match e {
                    AgentEvent::Notice { text } => Some(text.clone()),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(
            notices(&m.on_frame(&init(missing.clone()))),
            [
                "MCP server config skipped: broken (no type)",
                "Plugin not loaded: /nonexistent/chimaera-probe-plugin \
                 (Path not found: /nonexistent/chimaera-probe-plugin)",
            ]
        );
        assert!(notices(&m.on_frame(&init(missing))).is_empty());
        // A managed-settings plugin (2.1.323) has no path: its name is shown.
        let step = m.on_frame(&init(json!([
            { "plugin": "linter@corp", "type": "not-cached", "message": "not installed" },
            { "type": "nameless" },
        ])));
        assert_eq!(
            notices(&step),
            ["Plugin not loaded: linter@corp (not installed)"]
        );
        // Gone, then back with the same words: said again.
        let clean = json!({
            "type": "system", "subtype": "init", "session_id": "native-9",
            "model": "claude-haiku-5-5", "permissionMode": "default",
        });
        assert!(notices(&m.on_frame(&clean)).is_empty());
        assert_eq!(
            notices(&m.on_frame(&init(
                json!([{ "plugin": "linter@corp", "message": "not installed" }])
            ))),
            [
                "MCP server config skipped: broken (no type)",
                "Plugin not loaded: linter@corp (not installed)",
            ]
        );
        assert!(plugin_errors_notice(&json!([])).is_none());
        assert!(plugin_errors_notice(&Value::Null).is_none());
    }

    /// `system/commands_changed` (live 2.1.332: 1.4 s after spawn, once the
    /// MCP servers had connected) replaces the catalog `initialize` gave.
    #[test]
    fn commands_changed_replaces_the_catalog() {
        let mut m = ClaudeMapper::new(
            None,
            None,
            &json!({ "commands": [{ "name": "goal", "description": "Set a goal" }] }),
        );
        let pushed = json!({
            "type": "system", "subtype": "commands_changed",
            "commands": [
                { "name": "goal", "description": "Set a goal", "argumentHint": "" },
                { "name": "claude.ai Example:summarize_paper (MCP)",
                  "description": "Generate a prompt to summarize a paper", "argumentHint": "" },
                { "name": "notes:summarize", "description": "A skill an MCP server serves" },
            ],
            "uuid": "u-1", "session_id": "native-9",
        });
        let step = m.on_frame(&pushed);
        let [AgentEvent::Catalog {
            slash_commands,
            modes,
            ..
        }] = step.events.as_slice()
        else {
            panic!("one Catalog, got {:?}", step.events);
        };
        assert_eq!(
            slash_commands
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            [
                "goal",
                "claude.ai Example:summarize_paper (MCP)",
                "notes:summarize"
            ]
        );
        assert_eq!(modes, &claude_modes());
        assert!(!m.turn_active, "a catalog push opens no turn");
        // The same list again says nothing; the next `init` carries it.
        assert!(m.on_frame(&pushed).events.is_empty());
        // A frame without the list, or with a name that is not one, leaves
        // the catalog as it was.
        for frame in [
            json!({ "type": "system", "subtype": "commands_changed" }),
            json!({ "type": "system", "subtype": "commands_changed", "commands": null }),
        ] {
            assert!(m.on_frame(&frame).events.is_empty());
        }
        assert_eq!(m.slash_commands.len(), 3);
        assert!(
            claude_slash_commands(&json!([{ "name": "two\nlines" }, { "name": "ok" }]))
                .iter()
                .map(|c| c.name.as_str())
                .eq(["ok"])
        );
        let init = m.on_frame(&json!({
            "type": "system", "subtype": "init", "session_id": "native-9",
            "model": "claude-haiku-5-5", "permissionMode": "default",
        }));
        assert!(matches!(
            &init.events[0],
            AgentEvent::Init { slash_commands, .. } if slash_commands.len() == 3
        ));
    }

    /// Rows as live 2.1.341 lists them (Pass 85): the two built-ins only a
    /// server-launched session runs are left out (a user command of the same
    /// name is not), and a row's `menuDescription` wins over the long
    /// model-facing `description`; a blank one falls back.
    #[test]
    fn slash_catalog_hides_server_launch_rows_and_takes_menu_lines() {
        let rows = claude_slash_commands(&json!([
            {"name": "verify", "description": "Verify that a code change actually does what \
              it's supposed to by exercising it end-to-end and observing behavior",
             "argumentHint": "", "builtin": true,
             "menuDescription": "Try your change and report if it works"},
            {"name": "__remote-workflow", "description": "Run the workflow script delivered \
              in this session environment (server-launched sessions only)",
             "argumentHint": "", "builtin": true},
            {"name": "workflow-launch-exec", "description": "Execute a server-launched \
              workflow handoff (workflow_launch event sessions only)",
             "argumentHint": "", "builtin": true},
            {"name": "workflow-launch-exec", "description": "mine", "builtin": false},
            {"name": "debug", "description": "Enable debug logging", "menuDescription": "  "},
            {"name": "compact", "description": "Clear history but keep a summary",
             "hostLineRunsOwn": true, "descriptionEnding": " (user)"},
        ]));
        let got: Vec<(&str, &str)> = rows
            .iter()
            .map(|c| (c.name.as_str(), c.description.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("verify", "Try your change and report if it works"),
                ("workflow-launch-exec", "mine"),
                ("debug", "Enable debug logging"),
                ("compact", "Clear history but keep a summary"),
            ]
        );
        // The menu line is bounded like any description.
        let long = "m".repeat(SLASH_DESCRIPTION_MAX * 2);
        let row = &claude_slash_commands(&json!([{"name": "x", "menuDescription": long}]))[0];
        assert!(row.description.len() <= SLASH_DESCRIPTION_MAX);
    }

    /// The 30-second progress heartbeat while a hook runs (2.1.323; live
    /// 2.1.332 with a 7 s PreToolUse hook and a 5 s Stop hook) is a
    /// `tool_progress` frame attributed to the tool call, or for Stop to an
    /// id no row has. It draws nothing and names no subagent.
    #[test]
    fn hook_heartbeats_are_silent() {
        let mut m = mapper();
        m.turn_active = true;
        for frame in [
            json!({
                "type": "tool_progress",
                "tool_use_id": "hook-PreToolUse-toolu_01CYVEPdsPHeYZF5U4nMLBEd-heartbeat-0",
                "tool_name": "PreToolUse",
                "parent_tool_use_id": "toolu_01CYVEPdsPHeYZF5U4nMLBEd",
                "elapsed_time_seconds": 2, "heartbeat": true,
                "uuid": "54797476-e15f-4a87-8a18-588107152a9e", "session_id": "native-9",
            }),
            json!({
                "type": "tool_progress",
                "tool_use_id": "hook-Stop-c6ee3b2b-8243-4e03-b7ac-35a66aa251f8-heartbeat-0",
                "tool_name": "Stop",
                "parent_tool_use_id": "c6ee3b2b-8243-4e03-b7ac-35a66aa251f8",
                "elapsed_time_seconds": 2, "heartbeat": true,
                "uuid": "0d0e2f3a-0000-4000-8000-000000000001", "session_id": "native-9",
            }),
            // A tool's own heartbeat carries no parent.
            json!({
                "type": "tool_progress", "tool_use_id": "toolu_02-heartbeat-0",
                "tool_name": "Bash", "parent_tool_use_id": null,
                "elapsed_time_seconds": 30, "heartbeat": true,
            }),
        ] {
            let step = m.on_frame(&frame);
            assert!(step.events.is_empty(), "{frame}: {:?}", step.events);
            assert!(step.outbound.is_empty());
        }
        assert!(m.turn_active);
    }

    #[test]
    fn new_tool_family_gets_kinds_titles_and_locations() {
        assert_eq!(tool_kind("PowerShell"), ToolKind::Execute);
        assert_eq!(tool_kind("ToolSearch"), ToolKind::Search);
        assert_eq!(tool_kind("ReadMcpResourceTool"), ToolKind::Read);
        assert_eq!(tool_kind("SendUserFile"), ToolKind::Other);

        assert_eq!(
            tool_title("Skill", &json!({ "skill": "chat-mode", "args": "verify" })),
            "Skill: /chat-mode verify"
        );
        assert_eq!(
            tool_title(
                "Workflow",
                &json!({ "script": "export const meta = {\n  name: 'review-changes',\n  description: 'x' }" })
            ),
            "Workflow: review-changes"
        );
        assert_eq!(
            tool_title(
                "ScheduleWakeup",
                &json!({ "delaySeconds": 1200, "reason": "watching CI" })
            ),
            "ScheduleWakeup: in 20m 00s · watching CI"
        );
        assert_eq!(
            tool_title(
                "mcp__chimaera__message_agent",
                &json!({ "to": "everyone", "text": "heads-up" })
            ),
            "message_agent (chimaera) → everyone"
        );
        assert_eq!(
            tool_title("mcp__chimaera__read_messages", &json!({})),
            "read_messages (chimaera)"
        );
        assert_eq!(
            tool_title(
                "SendUserFile",
                &json!({ "files": ["/tmp/a.png", "/tmp/b.png", "/tmp/c.png"] })
            ),
            "SendUserFile: /tmp/a.png (+2 more)"
        );
        assert_eq!(
            tool_title("mcp__goldfish__search_memory", &json!({ "query": "x" })),
            "search_memory (goldfish)"
        );
        assert_eq!(
            tool_title("ReportFindings", &json!({ "findings": [{}, {}] })),
            "ReportFindings: 2 findings"
        );
        assert_eq!(tool_title("ListAgents", &json!({})), "ListAgents");
        // SendUserFile's files are the card's open/preview affordance.
        assert_eq!(
            tool_locations(&json!({ "files": ["/tmp/a.png", "/tmp/b.pdf"], "caption": "c" })),
            vec!["/tmp/a.png".to_string(), "/tmp/b.pdf".to_string()]
        );
    }

    #[test]
    fn set_remote_control_at_start_rides_the_handshake_only_when_offered() {
        let mut spec =
            crate::driver::SpawnSpec::new("s", vec!["x".into()], std::path::PathBuf::from("/tmp"));
        spec.remote_control = Some("chimaera dev".into());
        // Offered: the handshake queues the enable request.
        let mut m = ClaudeMapper::new(
            None,
            None,
            &json!({ "commands": [], "remote_control_available": true }),
        );
        let step = m.on_command(AgentCommand::SetRemoteControl {
            enabled: true,
            name: spec.remote_control.clone(),
        });
        assert_eq!(
            step.outbound[0]["request"]["name"],
            "chimaera · chimaera dev"
        );
        // Not offered: the mapper still knows, and the handshake says so.
        let m = ClaudeMapper::new(
            None,
            None,
            &json!({ "commands": [], "remote_control_available": false }),
        );
        assert!(!m.remote_control_available);
    }

    // ---- Narration (Pass 31): the prose between tool calls, as thinking ----

    /// A REAL narration signature off the 2.1.280 wire (Opus 5.5 probe,
    /// 2026-09-24) — pins the envelope layout the classifier walks.
    pub(crate) const LIVE_NARRATION_SIGNATURE: &str = "CAQS4wYKEQgSGAI4AUIJbmFycmF0aW9uEgzxS+Y41uiR0/KWW6gaDLX+LRq+CxPRkO1/7iIwrKWL2I65YOED5NUZoTqu4NwFcx2lUrfHavcXD9m4zrS5+X9dr/phfmNc16pRKOG6Kv8F5bZJYbyROAftRYgfQMccjCJ1YpzOVYiNMHRIrJ640mp2T5gbDwGKg1lxTbCPATzKLwBJOnwI105XBaRWkaLFPfcx0x7qCUF83DnS4TMd6JtKpaKJO7HW2soyF3TnY5pPbjywS5G9tKvsC3LRzhQmCeMhJrCNA15ZPOFW6eCqeOi7PWzDJxG2DIZnQ9IjahMywJ1N/ubqlVouhanXxbEieENpSwpNyTDuBTIxhXGt9zVy3r3KSelcZHxAEGebKcOqALAR0cvOKiSr9QOFCwilYXj0cM2Yc/t4T20YZwjm5lJZdbEjnuZ8EzgZvrAsvsbq57QY/DlSeD95UPxe+bwi4J2NJT1HWw0ycNq5RjJ7tuQ3zC1Z8Wb9xcxPXf8IF8dNuHH5f1HYwhZd1k1loKwm3sNSHIShPIX4jfMiV8PBGyiDHeRCL1cb8++X7eBvd02gzWxTzMwXROEEJDZZF5cGcFpyZ/eTYFYMZ4OGXP/BMx7eQX50wMhayQWrW/sdVNuojO7Dst7ROEilZ/zgRfcy/prd2vL0K90pdiGI6v/vzc/Q5/tV0C7RvJfhIZ5LZHvbB5ZTijEeb0S7vvOm/4j7ZB89ReUpxYpB90TOuM53L1Sitcyq+kvuuZssRJdA//1yx0r5Zo3JlK3t6QTeTz2Sw40nD8lCK7BpiNm13ulnNjWYOUFkJcgGNtrd5Rfpds407M6/l5GIDte0I+xxusdJl9LszpvaSUPvAcKloCyA0vChD3fxdAipOWz75EOtt4k/UjTUCLPS3EbtQjLsfA+KbXoOUNN1Z4QmhPq/DYZ3SJ6AxId+dNIPLIMw8xqSxsHHQ26lR4eNgBFTON1Brjh20Kqz88iqz7kxAf7gfZJnXOrPMF2NFLx++/KkZQR0U0tc72LEilMBhPN15S8p3KD2NaOoIj9QvPgT+ZPwz1TkTOoCK1XdJ+HdwXSH0QtheK7MAb1WiPd31xbTCVSXQZVh7TrA2f2QBblTLQqzUhNr5i3I8FGkH319wyHFiDv771YYAQ==";

    /// A synthetic signature envelope carrying `kind` at field 2 → 1 → 8, the
    /// way the server nests it (varint noise around it, like the live one).
    fn signature_with_kind(kind: &str) -> String {
        fn len_field(tag: u8, body: &[u8]) -> Vec<u8> {
            let mut out = vec![tag, body.len() as u8];
            out.extend_from_slice(body);
            out
        }
        let mut header = vec![0x08, 0x12, 0x18, 0x02, 0x38, 0x01];
        header.extend(len_field(0x42, kind.as_bytes()));
        let mut envelope = len_field(0x0a, &header);
        envelope.extend(len_field(0x12, b"nonce-bytes"));
        let mut outer = vec![0x08, 0x04];
        outer.extend(len_field(0x12, &envelope));
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut b64 = String::new();
        for chunk in outer.chunks(3) {
            let n = chunk.iter().fold(0u32, |acc, b| (acc << 8) | u32::from(*b))
                << (8 * (3 - chunk.len()));
            for i in 0..=chunk.len() {
                b64.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
            }
        }
        while !b64.len().is_multiple_of(4) {
            b64.push('=');
        }
        b64
    }

    #[test]
    fn signature_classifier_matches_the_cli() {
        assert!(signature_is_narration(LIVE_NARRATION_SIGNATURE));
        assert!(signature_is_narration(&signature_with_kind("narration")));
        assert!(!signature_is_narration(&signature_with_kind("thinking")));
        // Fail-closed on anything unparseable.
        assert!(!signature_is_narration(""));
        assert!(!signature_is_narration("not base64 at all!"));
        let torn = &LIVE_NARRATION_SIGNATURE[..40];
        assert!(
            !signature_is_narration(torn),
            "a torn envelope never classifies"
        );
        // Empty narration is ordinary thinking (the CLI renders it so too).
        let empty = json!({ "type": "thinking", "thinking": " ",
                            "signature": LIVE_NARRATION_SIGNATURE });
        assert!(!block_is_narration(&empty));
    }

    fn thinking_delta(text: &str) -> Value {
        json!({ "type": "stream_event",
                "event": { "type": "content_block_delta",
                           "delta": { "type": "thinking_delta", "thinking": text } } })
    }

    fn signature_delta(signature: &str) -> Value {
        json!({ "type": "stream_event",
                "event": { "type": "content_block_delta",
                           "delta": { "type": "signature_delta", "signature": signature } } })
    }

    fn block_stop() -> Value {
        json!({ "type": "stream_event", "event": { "type": "content_block_stop" } })
    }

    fn thought_text(steps: &[DriverStep]) -> String {
        steps
            .iter()
            .flat_map(|s| &s.events)
            .filter_map(|e| match e {
                AgentEvent::ThoughtChunk { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    /// The live 2.1.280 shape (Opus 5.5): prose → tool → a narration block
    /// streamed as thinking (burst + narration signature) → tool. The
    /// narration must land as PROSE, continuing the message stream with its
    /// paragraph break — never inside the thought block.
    #[test]
    fn streamed_narration_is_prose_and_reasoning_stays_thought() {
        let mut m = mapper();
        let mut steps = Vec::new();
        for frame in [
            block_start("text"),
            text_delta("Found two files."),
            block_stop(),
            block_start("thinking"),
            thinking_delta("I should check the sizes"),
            thinking_delta(" next."),
            signature_delta(&signature_with_kind("thinking")),
            block_stop(),
            block_start("thinking"),
            thinking_delta("Both files hold one word; "),
            thinking_delta("I'm counting lines to confirm."),
            signature_delta(LIVE_NARRATION_SIGNATURE),
            block_stop(),
        ] {
            steps.push(m.on_frame(&frame));
        }
        steps.push(DriverStep {
            events: m.flush().into_iter().collect(),
            outbound: Vec::new(),
            native_ui: Vec::new(),
        });
        assert_eq!(
            message_text(&steps, ""),
            "Found two files.\n\nBoth files hold one word; I'm counting lines to confirm."
        );
        assert_eq!(thought_text(&steps), "I should check the sizes next.");
    }

    /// Genuine reasoning that keeps streaming is not held hostage to its
    /// signature: after the hold it flows as thought, and later deltas follow.
    #[test]
    fn a_long_thinking_block_streams_as_thought_after_the_hold() {
        let mut m = mapper();
        m.on_frame(&block_start("thinking"));
        let mut steps = vec![m.on_frame(&thinking_delta("Considering the options"))];
        for _ in 0..THINKING_HOLD_TICKS {
            steps.push(m.tick());
        }
        steps.push(m.on_frame(&thinking_delta(" carefully.")));
        steps.push(DriverStep {
            events: m.flush().into_iter().collect(),
            outbound: Vec::new(),
            native_ui: Vec::new(),
        });
        assert_eq!(thought_text(&steps), "Considering the options carefully.");
        assert!(message_text(&steps, "").is_empty());
    }

    /// Narration that outlasted the hold streamed as thought; its signature
    /// then names it narration. The thought is retracted by its exact UTF-16
    /// length (non-ASCII included) and the whole block, later deltas too,
    /// becomes prose.
    #[test]
    fn narration_released_by_the_hold_is_retracted_into_prose() {
        let mut m = mapper();
        let mut steps = vec![m.on_frame(&block_start("thinking"))];
        steps.push(m.on_frame(&thinking_delta("Earlier reasoning.")));
        steps.push(m.on_frame(&signature_delta(&signature_with_kind("thinking"))));
        steps.push(m.on_frame(&block_stop()));
        steps.push(m.on_frame(&block_start("thinking")));
        steps.push(m.on_frame(&thinking_delta("Run `login` → then ")));
        for _ in 0..THINKING_HOLD_TICKS {
            steps.push(m.tick());
        }
        steps.push(m.on_frame(&thinking_delta("upload 🚀.")));
        steps.push(m.on_frame(&signature_delta(LIVE_NARRATION_SIGNATURE)));
        steps.push(m.on_frame(&thinking_delta(" Done.")));
        steps.push(m.on_frame(&block_stop()));
        steps.push(DriverStep {
            events: m.flush().into_iter().collect(),
            outbound: Vec::new(),
            native_ui: Vec::new(),
        });
        let block = "Run `login` → then upload 🚀.";
        let retracted: Vec<usize> = steps
            .iter()
            .flat_map(|s| &s.events)
            .filter_map(|e| match e {
                AgentEvent::ThoughtRetracted { utf16_len, .. } => Some(*utf16_len),
                _ => None,
            })
            .collect();
        assert_eq!(retracted, [block.encode_utf16().count()]);
        assert_eq!(message_text(&steps, ""), format!("{block} Done."));
        let thought = thought_text(&steps);
        assert!(
            thought.ends_with(block),
            "streamed as thought first: {thought:?}"
        );
    }

    fn narration_frame(msg: &str, text: &str) -> Value {
        json!({
            "type": "assistant", "narration_block_indexes": [0],
            "message": { "id": msg, "content": [{
                "type": "thinking", "thinking": text, "signature": "",
            }]},
        })
    }

    fn retractions(steps: &[DriverStep]) -> usize {
        steps
            .iter()
            .flat_map(|s| &s.events)
            .filter(|e| matches!(e, AgentEvent::ThoughtRetracted { .. }))
            .count()
    }

    /// Only an undecided release keeps a copy to retract: a signature that
    /// says "thinking" is final.
    #[test]
    fn a_signature_decided_thought_keeps_no_copy() {
        let mut m = mapper();
        m.on_frame(&block_start("thinking"));
        m.on_frame(&thinking_delta("Weighing the two options."));
        m.on_frame(&signature_delta(&signature_with_kind("thinking")));
        assert!(m.released_thought.is_none());
        m.on_frame(&block_stop());
        assert!(m.released_thought.is_none());
    }

    /// A narration frame that lands after the NEXT thinking block started:
    /// the kept copy belongs to the new block, so nothing is retracted, but
    /// the late block's text still reaches the prose stream (its thought copy
    /// stays) — and the new block's own copy is left alone.
    #[test]
    fn a_frame_after_the_next_block_started_still_emits_its_narration() {
        let mut m = mapper();
        m.on_frame(&json!({ "type": "stream_event",
            "event": { "type": "message_start", "message": { "id": "msg-l" } } }));
        let mut steps = vec![m.on_frame(&block_start("thinking"))];
        steps.push(m.on_frame(&thinking_delta("Sign in with `login` first.")));
        for _ in 0..THINKING_HOLD_TICKS {
            steps.push(m.tick());
        }
        steps.push(m.on_frame(&block_stop()));
        steps.push(m.on_frame(&block_start("thinking")));
        steps.push(m.on_frame(&thinking_delta("Next, the upload.")));
        for _ in 0..THINKING_HOLD_TICKS {
            steps.push(m.tick());
        }
        steps.push(m.on_frame(&narration_frame("msg-l", "Sign in with `login` first.")));
        steps.push(m.on_frame(&block_stop()));
        steps.push(DriverStep {
            events: m.flush().into_iter().collect(),
            outbound: Vec::new(),
            native_ui: Vec::new(),
        });
        assert_eq!(retractions(&steps), 0);
        assert_eq!(message_text(&steps, ""), "Sign in with `login` first.");
        assert!(
            m.released_thought
                .as_ref()
                .is_some_and(|r| r.text == "Next, the upload."),
            "the open block's copy is untouched"
        );
    }

    /// Narration the signature already routed to prose is not repeated by a
    /// frame that arrives after its stop — the streamed hash matches the
    /// frame's whole text even though it arrived in pieces.
    #[test]
    fn a_late_frame_never_repeats_narration_already_prose() {
        let mut m = mapper();
        m.on_frame(&json!({ "type": "stream_event",
            "event": { "type": "message_start", "message": { "id": "msg-p" } } }));
        let mut steps = vec![m.on_frame(&block_start("thinking"))];
        steps.push(m.on_frame(&thinking_delta("Checking ")));
        steps.push(m.on_frame(&thinking_delta("the config → next.")));
        steps.push(m.on_frame(&signature_delta(LIVE_NARRATION_SIGNATURE)));
        steps.push(m.on_frame(&block_stop()));
        steps.push(m.on_frame(&narration_frame("msg-p", "Checking the config → next.")));
        steps.push(DriverStep {
            events: m.flush().into_iter().collect(),
            outbound: Vec::new(),
            native_ui: Vec::new(),
        });
        assert_eq!(message_text(&steps, ""), "Checking the config → next.");
        assert!(thought_text(&steps).is_empty());
    }

    /// The per-block assistant frame (it precedes content_block_stop) decides
    /// a block whose signature_delta never came, via narration_block_indexes.
    #[test]
    fn the_assistant_frame_decides_an_undecided_block() {
        let mut m = mapper();
        m.on_frame(&json!({ "type": "stream_event",
            "event": { "type": "message_start", "message": { "id": "msg-n" } } }));
        m.on_frame(&block_start("thinking"));
        m.on_frame(&thinking_delta("Checking the config next."));
        let mut steps = vec![m.on_frame(&json!({
            "type": "assistant", "narration_block_indexes": [0],
            "message": { "id": "msg-n", "content": [{
                "type": "thinking", "thinking": "Checking the config next.",
                "signature": "",
            }]},
        }))];
        steps.push(m.on_frame(&block_stop()));
        steps.push(DriverStep {
            events: m.flush().into_iter().collect(),
            outbound: Vec::new(),
            native_ui: Vec::new(),
        });
        assert_eq!(message_text(&steps, ""), "Checking the config next.");
        assert!(thought_text(&steps).is_empty());
    }

    /// Without partial messages (no stream events), the complete frame is the
    /// only carrier: narration by index or by signature is prose.
    #[test]
    fn unstreamed_narration_blocks_are_prose() {
        let mut m = mapper();
        let steps = vec![
            m.on_frame(&json!({
                "type": "assistant",
                "message": { "id": "m1", "content": [
                    { "type": "thinking", "thinking": "private reasoning",
                      "signature": signature_with_kind("thinking") },
                    { "type": "thinking", "thinking": "Reading the log now.",
                      "signature": LIVE_NARRATION_SIGNATURE },
                ]},
            })),
            DriverStep {
                events: m.flush().into_iter().collect(),
                outbound: Vec::new(),
                native_ui: Vec::new(),
            },
        ];
        assert_eq!(message_text(&steps, ""), "Reading the log now.");
        assert_eq!(thought_text(&steps), "private reasoning");
    }

    /// A process that dies mid-block still journals what it said.
    #[test]
    fn teardown_releases_held_thinking() {
        let mut m = mapper();
        m.on_frame(&block_start("thinking"));
        m.on_frame(&thinking_delta("half a thought"));
        let events = m.drain_pending();
        assert!(events.iter().any(
            |e| matches!(e, AgentEvent::ThoughtChunk { text, .. } if text == "half a thought")
        ));
    }

    #[test]
    fn tool_use_summary_labels_its_batch() {
        let mut m = mapper();
        let step = m.on_frame(&json!({
            "type": "tool_use_summary", "summary": "Listed files in directory",
            "preceding_tool_use_ids": ["toolu_1", "", "toolu_2"],
        }));
        match step.events.as_slice() {
            [AgentEvent::ToolSummary { summary, tool_ids }] => {
                assert_eq!(summary, "Listed files in directory");
                assert_eq!(tool_ids, &["toolu_1", "toolu_2"]);
            }
            other => panic!("expected one ToolSummary, got {other:?}"),
        }
        // Nothing to label, or no label: nothing to journal.
        let empty = m.on_frame(&json!({ "type": "tool_use_summary", "summary": "x",
                                         "preceding_tool_use_ids": [] }));
        assert!(empty.events.is_empty());
    }

    /// The status line's counter: each API call reports its OWN output count
    /// (the result's total is their sum), and a running thinking block adds
    /// its estimate on top until its call ends.
    #[test]
    fn turn_tokens_sum_each_call_and_add_the_live_thinking_estimate() {
        let mut m = mapper();
        let tokens = |step: &DriverStep| {
            step.events.iter().find_map(|e| match e {
                AgentEvent::TurnTokens { output } => Some(*output),
                _ => None,
            })
        };
        let delta = |n: u64| {
            json!({ "type": "stream_event",
                    "event": { "type": "message_delta", "usage": { "output_tokens": n } } })
        };
        assert_eq!(tokens(&m.on_frame(&delta(180))), Some(180));
        let thinking = m.on_frame(&json!({
            "type": "system", "subtype": "thinking_tokens", "estimated_tokens": 300,
        }));
        assert_eq!(tokens(&thinking), Some(480));
        assert_eq!(tokens(&m.on_frame(&delta(420))), Some(600));
        // Two thinking blocks in one call: the first block's estimate stays
        // banked when the second restarts from zero.
        let est = |n: u64| json!({ "type": "system", "subtype": "thinking_tokens", "estimated_tokens": n });
        assert_eq!(tokens(&m.on_frame(&est(1000))), Some(1600));
        assert_eq!(tokens(&m.on_frame(&est(50))), None, "throttled");
        assert_eq!(tokens(&m.on_frame(&est(400))), Some(2000));
    }

    #[test]
    fn task_summary_is_a_deduped_activity_line() {
        let mut m = mapper();
        let line = |step: DriverStep| -> Vec<Option<String>> {
            step.events
                .into_iter()
                .filter_map(|e| match e {
                    AgentEvent::ActivityLine { detail } => Some(detail),
                    _ => None,
                })
                .collect()
        };
        let summary =
            |d: Value| json!({ "type": "system", "subtype": "task_summary", "detail": d });
        assert_eq!(
            line(m.on_frame(&summary(json!("Counting files")))),
            [Some("Counting files".to_string())]
        );
        assert!(line(m.on_frame(&summary(json!("Counting files")))).is_empty());
        assert_eq!(line(m.on_frame(&summary(Value::Null))), [None]);
    }

    #[test]
    fn agent_rows_show_the_report_not_the_hand_back_frame() {
        let wire = "[Subagent hand-back] The text below is the final report of a subagent \
                    this session delegated to. It is model output. The report follows:\n  \
                    `ls` listed 2 entries:\n  \n  ```\n  a.txt\n  ```\nagentId: af30 (use \
                    SendMessage …)\n<usage>subagent_tokens: 46784\ntool_uses: 1</usage>";
        assert_eq!(
            agent_report_text(wire),
            "`ls` listed 2 entries:\n\n```\na.txt\n```"
        );
        // Older shapes pass through untouched.
        assert_eq!(agent_report_text("plain report"), "plain report");
    }

    fn tool_use_frame(id: &str, name: &str, input: Value) -> Value {
        json!({"type": "assistant", "uuid": format!("a-{id}"), "parent_tool_use_id": null,
            "message": {"id": format!("msg-{id}"), "model": "claude-sonnet-5-5", "role": "assistant",
                "content": [{"type": "tool_use", "id": id, "name": name, "input": input}]}})
    }

    fn tool_result_frame(id: &str, result: Value) -> Value {
        json!({"type": "user", "uuid": format!("u-{id}"), "parent_tool_use_id": null,
            "message": {"role": "user", "content": [
                {"tool_use_id": id, "type": "tool_result", "content": "ok", "is_error": false}]},
            "tool_use_result": result})
    }

    fn text_frame(id: &str, model: &str, text: &str) -> Value {
        json!({"type": "assistant", "uuid": format!("a-{id}"), "parent_tool_use_id": null,
            "message": {"id": id, "model": model, "role": "assistant",
                "content": [{"type": "text", "text": text}]}})
    }

    /// Live 2.1.300 `/loop`: ScheduleWakeup's result is the pending wakeup.
    /// When it fires, the CLI opens a turn with a command nobody here sent
    /// (`command_lifecycle started`, no `user` frame), and that turn is named
    /// by what fired; the wakeup is spent.
    #[test]
    fn a_fired_wakeup_opens_a_turn_named_by_its_reason() {
        let mut m = mapper();
        send_text(&mut m, "/loop check the deploy", false);
        m.on_frame(&tool_use_frame(
            "tu-w",
            "ScheduleWakeup",
            json!({"delaySeconds": 60, "reason": "Checking the deploy", "prompt": "/loop check"}),
        ));
        // Due in 20 s: inside the few seconds early a wakeup fires.
        let at = crate::now_ms() + 20_000;
        let step = m.on_frame(&tool_result_frame(
            "tu-w",
            json!({"scheduledFor": at, "clampedDelaySeconds": 60, "wasClamped": false}),
        ));
        let scheduled = step.events.iter().find_map(|e| match e {
            AgentEvent::Schedule {
                wakeup: Some(w), ..
            } => Some(w.clone()),
            _ => None,
        });
        assert_eq!(
            scheduled.map(|w| (w.at_ms, w.reason)),
            Some((at, "Checking the deploy".into()))
        );
        m.on_frame(&result_frame());
        assert!(!m.turn_active);

        assert!(m
            .on_frame(&lifecycle("cli-wake-1", "started"))
            .events
            .is_empty());
        let step = m.on_frame(&text_frame("msg-tick", "claude-sonnet-5-5", "tick"));
        let kinds: Vec<_> = step
            .events
            .iter()
            .map(|e| match e {
                AgentEvent::TurnStarted { .. } => "started",
                AgentEvent::TurnCause { .. } => "cause",
                AgentEvent::Schedule { .. } => "schedule",
                _ => "other",
            })
            .collect();
        assert_eq!(&kinds[..3], ["started", "cause", "schedule"]);
        assert!(
            matches!(&step.events[1], AgentEvent::TurnCause { kind, detail: Some(d), .. }
            if kind == "wakeup" && d == "Checking the deploy")
        );
        assert!(
            matches!(&step.events[2], AgentEvent::Schedule { wakeup: None, jobs } if jobs.is_empty())
        );
    }

    /// A CLI command that never opened a turn leaves no stale mark: the
    /// next turn — here one our queued message opens — is not a wake, and
    /// does not spend a wakeup that is due.
    #[test]
    fn a_stale_cli_command_never_names_a_later_turn() {
        let mut m = native_mapper_mid_turn();
        m.on_frame(&tool_use_frame(
            "tu-w",
            "ScheduleWakeup",
            json!({"delaySeconds": 60, "reason": "r"}),
        ));
        m.on_frame(&tool_result_frame(
            "tu-w",
            json!({"scheduledFor": crate::now_ms() + 10_000}),
        ));
        m.on_frame(&lifecycle("cli-x", "started"));
        let (queued, _) = send_text(&mut m, "next", false);
        m.on_frame(&result_frame());
        m.on_frame(&lifecycle(&queued, "started"));
        let step = m.on_frame(&text_frame("msg-q", "claude-sonnet-5-5", "hi"));
        assert!(!step
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::TurnCause { .. })));
        assert!(!m.schedule.is_empty(), "the wakeup is still pending");
    }

    /// A turn the CLI opens with nothing due (a monitor event, the hidden
    /// keepalive) gets no cause; one our own send opens is never a wake.
    #[test]
    fn only_an_unsent_command_with_something_due_is_a_wake() {
        let mut m = mapper();
        let (ours, _) = send_text(&mut m, "hi", false);
        assert!(m.on_frame(&lifecycle(&ours, "started")).events.is_empty());
        assert!(m.cli_turn.is_none(), "our own send");
        m.on_frame(&result_frame());
        m.on_frame(&lifecycle("cli-x", "started"));
        let step = m.on_frame(&text_frame("msg-x", "claude-sonnet-5-5", "woke"));
        assert!(matches!(step.events[0], AgentEvent::TurnStarted { .. }));
        assert!(!step
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::TurnCause { .. })));
    }

    /// Live 2.1.310 (`lifecycle_wakeup_source_v1`): the fire's own `started`
    /// says what fired. A started frame with no source on such a CLI is not
    /// a scheduler fire, even with the wakeup due (a monitor event): nothing
    /// is spent and the turn gets no cause. The `loop_wakeup` frame then
    /// names the wakeup it was set for.
    #[test]
    fn a_cli_that_names_its_fires_is_believed() {
        let mut m = mapper();
        m.on_frame(
            &json!({"type": "system", "subtype": "init", "session_id": "native-1",
            "capabilities": ["msg_lifecycle_v1", "lifecycle_wakeup_source_v1"]}),
        );
        send_text(&mut m, "/loop say tock", false);
        m.on_frame(&tool_use_frame(
            "tu-w",
            "ScheduleWakeup",
            json!({"delaySeconds": 60, "reason": "probe tick", "prompt": "Reply with just: tock"}),
        ));
        let at = crate::now_ms() + 10_000;
        m.on_frame(&tool_result_frame(
            "tu-w",
            json!({"scheduledFor": at, "clampedDelaySeconds": 60, "wasClamped": false}),
        ));
        m.on_frame(&result_frame());

        m.on_frame(&lifecycle("cli-monitor", "started"));
        let step = m.on_frame(&text_frame("msg-m", "claude-sonnet-5-5", "a monitor line"));
        assert!(!step.events.iter().any(|e| matches!(
            e,
            AgentEvent::TurnCause { .. } | AgentEvent::Schedule { .. }
        )));
        assert!(!m.schedule.is_empty(), "the wakeup still waits");
        m.on_frame(&result_frame());

        let fire = json!({"type": "command_lifecycle", "command_uuid": "8aaad282",
            "state": "started", "wakeup_source": "loop_wakeup", "scheduled_for": at,
            "uuid": "5c863634", "session_id": "native-1"});
        assert!(m.on_frame(&fire).events.is_empty());
        let step = m.on_frame(&text_frame("msg-t", "claude-sonnet-5-5", "tock"));
        assert!(step.events.iter().any(|e| matches!(e,
            AgentEvent::TurnCause { kind, detail: Some(d), .. }
            if kind == "wakeup" && d == "probe tick")));
        assert!(m.schedule.is_empty(), "spent");
    }

    /// Live 2.1.300 `/goal`: the reply is a synthetic frame naming the local
    /// command; a failed check is a synthetic user frame; `/goal clear`
    /// answers locally. Set and cleared become goal events, not prose, and a
    /// check never reads as a (remote) user message.
    #[test]
    fn goal_set_check_and_clear_map_from_the_cli_frames() {
        let mut m = mapper();
        let cond = "the file n.txt contains the number 3";
        send_text(&mut m, &format!("/goal {cond}"), false);
        let mut set = text_frame("g-1", "<synthetic>", &format!("Goal set: {cond}"));
        set["local_command_run"] = json!({"command": "goal", "args": cond});
        let step = m.on_frame(&set);
        assert!(
            matches!(&step.events[..], [AgentEvent::Goal { goal: Some(g), ended: None }]
            if g.objective == cond && g.status == "active")
        );
        let check = json!({"type": "user", "isSynthetic": true, "parent_tool_use_id": null,
            "uuid": "u-check", "message": {"role": "user", "content": [{"type": "text",
            "text": format!("Stop hook feedback:\n[{cond}]: n.txt holds 1, not 3.")}]}});
        let step = m.on_frame(&check);
        assert!(
            matches!(&step.events[..], [AgentEvent::Goal { goal: Some(g), .. }]
            if g.turns == Some(1) && g.last_check.as_deref() == Some("n.txt holds 1, not 3."))
        );
        m.on_frame(&result_frame());

        send_text(&mut m, "/goal clear", false);
        let mut clear = text_frame("g-2", "<synthetic>", &format!("Goal cleared: {cond}"));
        clear["local_command_run"] = json!({"command": "goal", "args": "clear"});
        let step = m.on_frame(&clear);
        assert!(
            matches!(&step.events[..], [AgentEvent::Goal { goal: None, ended: Some(e) }]
            if e.outcome == "cleared" && e.objective == cond)
        );
    }
}

#[cfg(test)]
mod effort_applies_tests {
    use super::*;

    #[test]
    fn spawn_effort_requires_advertised_support_for_an_explicit_model() {
        let models = vec![
            crate::model::ModelInfo {
                id: "opus[1m]".into(),
                label: "Opus".into(),
                description: None,
                resolved: Some("claude-opus-5[1m]".into()),
                efforts: vec!["low".into(), "xhigh".into()],
                default_effort: None,
            },
            crate::model::ModelInfo {
                id: "haiku".into(),
                label: "Haiku".into(),
                description: None,
                resolved: Some("claude-haiku-4-5-20251001".into()),
                efforts: Vec::new(),
                default_effort: None,
            },
        ];
        assert!(effort_applies(&models, None, "xhigh"));
        assert!(effort_applies(&models, Some("opus[1m]"), "xhigh"));
        assert!(effort_applies(&models, Some("claude-opus-5[1m]"), "low"));
        assert!(!effort_applies(&models, Some("opus[1m]"), "unsupported"));
        assert!(!effort_applies(&models, Some("haiku"), "xhigh"));
        assert!(!effort_applies(
            &models,
            Some("provider/something-new:latest"),
            "xhigh"
        ));
        assert!(!effort_applies(&[], Some("haiku"), "xhigh"));
    }
}
