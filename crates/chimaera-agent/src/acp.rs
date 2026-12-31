//! ACP v1 over stdio. Protocol translation stays here; executable discovery,
//! installation and argv belong to the daemon's harness registry/launcher.
use crate::capabilities::ChatCapabilities;
use crate::driver::{
    run_driver, AgentAdapter, Driver, DriverExit, DriverIo, DriverStep, Handshake, Mapper,
    SpawnSpec,
};
use crate::model::*;
use crate::ndjson::{JsonlSink, JsonlStream};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use tokio::task::JoinHandle;

mod schedule;
use schedule::Schedules;

/// Grok Build's stable channel, verified by chat-smoke-acp (PROTOCOL.md
/// Pass 85).
pub const TESTED_GROK_VERSION: &str = "1.0.106";
/// The standalone `agy-acp-server` release the installer fetches beside the
/// agy CLI (`runtimes.rs`), verified by chat-smoke-acp (Pass 59). Not the
/// CLI's built-in `agy acp`, a different server.
pub const TESTED_AGY_VERSION: &str = "1.4.5";
/// The agy CLI whose own `agy acp` server was probed (PROTOCOL.md Pass 62
/// on 1.5.12, Pass 64 on 1.5.18, Pass 73 on 1.5.26, Pass 78 on the
/// earlier 1.5.25 on native Windows, Pass 85 on 1.5.28, Pass 88 on 1.5.29). Chat
/// prefers it from [`AGY_CLI_CHAT_MIN`] (the daemon's launcher).
pub const TESTED_AGY_CLI_VERSION: &str = "1.5.29";
/// The first agy CLI whose `agy acp` keeps a turn open while a subagent it
/// started still runs: 1.5.12 ended the turn first, and 1.5.15 fixed it per
/// agy's changelog. Verified live on 1.5.18 (Pass 64: `end_turn` came after
/// the child reported); 1.5.15–1.5.17 were not run.
pub const AGY_CLI_CHAT_MIN: (u64, u64, u64) = (1, 5, 15);
/// `cursor-agent --version` of the build whose `acp` server was probed
/// (PROTOCOL.md, ACP › Cursor; pinned in Pass 77, and Passes 79, 82 and 83
/// ran on it).
pub const TESTED_CURSOR_VERSION: &str = "2026.12.04-3564be9";
const MAX_PENDING: usize = 64;
/// The option Chimaera adds to an MCP tool ask that offers no lasting
/// allow of its own (`agy acp` 1.5.26 sends only Allow and Deny): the
/// driver remembers the server and tool and answers their later asks with
/// the offered `allow_once` until this process ends.
pub const SESSION_ALLOW_OPTION: &str = "chimaera-session-allow";
/// Distinct (server, tool) pairs a session may allow this way.
const MAX_SESSION_ALLOWED: usize = 64;
const MAX_CHOICES: usize = 64;
/// How long an answered model call stays quiet before the turn is shown as
/// waiting: a tool the call asked for follows its `usage_update` by up to
/// 100 ms (Pass 92). Only the display waits on it: the turn ends when a new
/// model call proves the last one was its answer.
const REST_SHOWN_AFTER: std::time::Duration = std::time::Duration::from_millis(500);
/// Interjections Grok has taken and not yet read (`AcpMapper::grok_held`).
const MAX_HELD: usize = 16;

/// A distribution supplies identity/auth policy; the protocol engine is shared.
#[derive(Clone, Copy)]
pub struct AcpAdapter {
    pub kind: &'static str,
    pub tested_version: &'static str,
    pub auth_method: &'static str,
    /// The command a user runs to check this agent by hand.
    pub executable: &'static str,
    /// The product name, for the words a signed-out `authenticate` gets.
    pub name: &'static str,
    /// Whether a failed `authenticate` reads as "not signed in" (Cursor's
    /// method reuses an existing `agent login` and otherwise starts a
    /// browser login whose challenge dies with this process, so its raw
    /// error — "Invalid params" plus a one-time URL — is not actionable).
    /// Only an auth-shaped failure gets the words (`needs_sign_in`); a crash
    /// or transport error keeps its own message.
    pub sign_in: bool,
    /// Advertise `clientCapabilities.elicitation.form`: `agy acp` asks its
    /// questions as `elicitation/create` only when the client says it can
    /// show a form, and otherwise prints them as chat text (Pass 62). Off
    /// for every server whose reaction to it is unprobed.
    pub elicitation: bool,
    /// A `session/prompt` sent while a turn runs joins that turn (`agy acp`,
    /// Pass 62): the running prompt answers `end_turn` and the work goes on
    /// under the new request.
    pub steers: bool,
    /// A message sent while a turn runs goes to `_x.ai/interject {sessionId,
    /// text}` (Grok, Pass 85): a later model call of the running turn reads
    /// it. Text only — Grok refuses content blocks (`-32602 missing field
    /// text`) — so a message with an image keeps the queue.
    pub interjects: bool,
    /// The server supports a launch-gated no-prompt flag (`agy acp
    /// --dangerously-skip-permissions`, `cursor-agent --force acp`, #527):
    /// advertised as [`ACP_BYPASS_MODE`] / [`NO_PROMPT_MODE_LABEL`] and
    /// toggled by relaunching the session in place.
    pub launch_bypass: bool,
    /// The most bytes of prompt text the agent reads: it cuts the rest off
    /// the end, unannounced to the client. `agy acp` 1.5.x keeps 192,000
    /// bytes of a `session/prompt`'s text (live, 2026-12-10), so a fork's
    /// copied conversation is fitted beside the user's words rather than
    /// pushing them past the cut. `None`: no cap known.
    pub prompt_text_cap: Option<usize>,
}
/// See [`AcpAdapter::prompt_text_cap`].
const AGY_PROMPT_TEXT_CAP: usize = 192_000;
/// Room kept under a prompt cap for what the agent wraps around the text
/// (agy's `<USER_REQUEST>` tags, the joins between blocks).
const PROMPT_CAP_MARGIN: usize = 4 * 1024;
/// Grok's own name for the mode and for the slash command that toggles it.
const ALWAYS_APPROVE: &str = "always-approve";
pub const GROK: AcpAdapter = AcpAdapter {
    kind: "grok",
    tested_version: TESTED_GROK_VERSION,
    auth_method: "cached_token",
    executable: "grok",
    name: "Grok Build",
    sign_in: false,
    elicitation: false,
    steers: false,
    // Built, and off: an interjection taken while the final reply streams,
    // one taken and then stopped, and one Grok carries into the next turn
    // wait on a live run (Pass 85). Until then a mid-turn message waits for
    // the turn's end, as live-verified.
    interjects: false,
    launch_bypass: false,
    prompt_text_cap: None,
};
/// Google's standalone `agy-acp-server` (`agy_acp_server.par`). Deprecated: it serves a chat
/// only when the installed agy predates `agy acp` (`AGY_CLI_CHAT_MIN`) or
/// `agents.agy.chatPath` names it. It keeps working, but new Antigravity
/// features are built for [`ANTIGRAVITY_CLI`] alone.
pub const ANTIGRAVITY: AcpAdapter = AcpAdapter {
    kind: "agy",
    tested_version: TESTED_AGY_VERSION,
    auth_method: "oauth-personal",
    executable: "agy",
    name: "Antigravity",
    sign_in: false,
    elicitation: false,
    steers: false,
    interjects: false,
    launch_bypass: false,
    prompt_text_cap: Some(AGY_PROMPT_TEXT_CAP),
};
/// The agy CLI's own server, `agy acp`: the same agent kind and frames
/// family, its own version line, form questions and mid-turn prompts.
pub const ANTIGRAVITY_CLI: AcpAdapter = AcpAdapter {
    tested_version: TESTED_AGY_CLI_VERSION,
    elicitation: true,
    steers: true,
    launch_bypass: true,
    ..ANTIGRAVITY
};
pub const CURSOR: AcpAdapter = AcpAdapter {
    kind: "cursor",
    tested_version: TESTED_CURSOR_VERSION,
    auth_method: "cursor_login",
    executable: "cursor-agent",
    name: "Cursor CLI",
    sign_in: true,
    elicitation: false,
    steers: false,
    interjects: false,
    launch_bypass: true,
    prompt_text_cap: None,
};

/// Whether an Antigravity chat executable is Google's standalone ACP server
/// (`agy_acp_server.par`, or the managed `agy-acp` link to it) rather than the
/// agy CLI, whose server is its `acp` subcommand. Decided by file name: both
/// are opaque binaries, and probing one would spawn a process per launch. A
/// wrapper script around the `.par` must keep one of these names.
pub fn is_agy_standalone_server(bin: &std::path::Path) -> bool {
    let name = bin.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    name.ends_with(".par") || name.starts_with("agy-acp") || name.starts_with("agy_acp")
}

/// Whether an agy CLI `--version` line names a build at least `min`: the
/// first whole `x.y.z` token; anything unreadable, a pre-release
/// (`1.5.15-rc1`) included, is not.
pub fn agy_version_at_least(version: &str, min: (u64, u64, u64)) -> bool {
    fn triple(token: &str) -> Option<(u64, u64, u64)> {
        let mut parts = token.trim_start_matches('v').split('.');
        let mut next = || parts.next()?.parse::<u64>().ok();
        let version = (next()?, next()?, next()?);
        next().is_none().then_some(version)
    }
    version
        .split_whitespace()
        .find_map(triple)
        .is_some_and(|v| v >= min)
}

impl AgentAdapter for AcpAdapter {
    fn kind(&self) -> &'static str {
        self.kind
    }
    fn spawn(&self, spec: SpawnSpec, io: DriverIo) -> anyhow::Result<JoinHandle<DriverExit>> {
        anyhow::ensure!(!spec.argv.is_empty(), "empty argv");
        let driver = *self;
        Ok(tokio::spawn(run_driver(driver, spec, io)))
    }
}

/// A failed initialization request: the user-facing message, and the
/// JSON-RPC error object when the agent answered with one (`Null` for a
/// transport failure or an exit).
struct RpcError {
    message: String,
    error: Value,
}
impl From<RpcError> for String {
    fn from(e: RpcError) -> String {
        e.message
    }
}
fn transport(message: impl ToString) -> RpcError {
    RpcError {
        message: message.to_string(),
        error: Value::Null,
    }
}

async fn rpc(
    sink: &mut JsonlSink,
    stream: &mut JsonlStream,
    id: u64,
    method: &str,
    params: Value,
) -> Result<Value, RpcError> {
    sink.send(&json!({"jsonrpc":"2.0", "id":id, "method":method, "params":params}))
        .await
        .map_err(transport)?;
    loop {
        let frame = stream
            .next()
            .await
            .map_err(transport)?
            .ok_or_else(|| transport("ACP exited during initialization"))?;
        if frame.get("id") == Some(&json!(id)) && frame.get("method").is_none() {
            if let Some(error) = frame.get("error") {
                return Err(RpcError {
                    message: cap_output(error["message"].as_str().unwrap_or("ACP request failed"))
                        .0,
                    error: error.clone(),
                });
            }
            return Ok(frame["result"].clone());
        }
        // Clients advertise no filesystem/terminal callbacks. Refuse unknown
        // requests explicitly so an agent can never hang waiting for us.
        if frame.get("method").is_some() && frame.get("id").is_some() {
            sink.send(&json!({"jsonrpc":"2.0", "id":frame["id"], "error":{"code":-32601,"message":"Client method not supported during initialization"}})).await.map_err(transport)?;
        }
    }
}

/// The two signed-out answers probed from `cursor-agent acp` 2026.10.14
/// (PROTOCOL.md, ACP > Cursor): `-32000 Authentication required`, and the
/// `-32602` whose `data.message` carries the browser-login challenge.
fn needs_sign_in(error: &Value) -> bool {
    let lower = |v: &Value| v.as_str().unwrap_or_default().to_ascii_lowercase();
    match error["code"].as_i64() {
        Some(-32000) => lower(&error["message"]).contains("authentication required"),
        Some(-32602) => lower(&error["data"]["message"]).contains("login"),
        _ => false,
    }
}

/// Known registration errors from the session RPC itself. A timeout, denial
/// of an unrelated operation, or a generic invalid-params reply may have
/// already opened a conversation and must not be retried here.
fn rejects_mcp_registration(error: &Value) -> bool {
    match error["code"].as_i64() {
        Some(-32602) => error["data"].as_str().is_some_and(|data| {
            data.contains("did not match any variant of untagged enum McpServer")
        }),
        Some(-32603) => error["data"].as_array().is_some_and(|issues| {
            !issues.is_empty()
                && issues.iter().all(|issue| {
                    issue["code"] == "invalid_union" && issue["path"][0] == "mcpServers"
                })
        }),
        _ => false,
    }
}

fn without_chimaera_mcp(params: &mut Value) -> bool {
    params["mcpServers"].as_array_mut().is_some_and(|servers| {
        let before = servers.len();
        servers.retain(|server| server["name"] != CHIMAERA_SERVER);
        servers.len() != before
    })
}

impl AcpAdapter {
    /// The words the host and the UI act on (`model::sign_in_failure`): the
    /// chat shows this agent's sign-in card, never a terminal instruction.
    pub fn sign_in_hint(&self) -> String {
        format!(
            "{} is not signed in on this host. Sign in from this chat's card or in Settings → Agents.",
            self.name
        )
    }
    fn authenticate_error(&self, e: RpcError) -> String {
        if self.sign_in && needs_sign_in(&e.error) {
            self.sign_in_hint()
        } else {
            e.message
        }
    }
}
impl Driver for AcpAdapter {
    type Mapper = AcpMapper;
    fn kind(&self) -> &'static str {
        self.kind
    }
    fn tested_version(&self) -> &'static str {
        self.tested_version
    }
    fn executable(&self) -> &'static str {
        self.executable
    }
    async fn handshake(
        &self,
        sink: &mut JsonlSink,
        stream: &mut JsonlStream,
        spec: &SpawnSpec,
        progress: &tokio::sync::mpsc::Sender<AgentEvent>,
    ) -> Result<Handshake<AcpMapper>, String> {
        if spec.fork_at.is_some() || spec.rollback_turns.is_some() {
            return Err("This ACP adapter requires a conversation-copy fork".into());
        }
        let mut capabilities =
            json!({"fs":{"readTextFile":false,"writeTextFile":false},"terminal":false});
        if self.elicitation {
            capabilities["elicitation"] = json!({"form":{}});
        }
        let init = rpc(sink, stream, 1, "initialize", json!({"protocolVersion":1,"clientInfo":{"name":"chimaera","version":env!("CARGO_PKG_VERSION")},"clientCapabilities":capabilities})).await?;
        if init["protocolVersion"] != 1 {
            return Err("ACP protocol version 1 required".into());
        }
        crate::driver::startup_progress(progress, "Checking agent sign-in…").await;
        rpc(
            sink,
            stream,
            2,
            "authenticate",
            json!({"methodId":self.auth_method,"_meta":{"headless":true}}),
        )
        .await
        .map_err(|e| self.authenticate_error(e))?;
        let mut params = json!({"cwd":spec.cwd,"mcpServers":spec.mcp_servers});
        let method = if let Some(id) = &spec.pinned_native_id {
            if init["agentCapabilities"]["loadSession"] != true {
                return Err("Agent does not support resuming this chat".into());
            }
            params["sessionId"] = json!(id);
            // session/resume restores state without replaying vendor history;
            // Chimaera owns the durable transcript and replays it itself.
            if init["agentCapabilities"]["sessionCapabilities"]
                .get("resume")
                .is_some()
            {
                "session/resume"
            } else {
                "session/load"
            }
        } else {
            "session/new"
        };
        crate::driver::startup_progress(progress, "Opening conversation and loading tools…").await;
        // agy acp omits the capability even when it supports HTTP. An
        // explicit false is a refusal, but omission alone is inconclusive.
        let mut mcp_skipped = init["agentCapabilities"]["mcpCapabilities"]["http"] == false
            && without_chimaera_mcp(&mut params);
        let session = match rpc(sink, stream, 3, method, params.clone()).await {
            Err(err)
                if rejects_mcp_registration(&err.error) && without_chimaera_mcp(&mut params) =>
            {
                mcp_skipped = true;
                rpc(sink, stream, 4, method, params.clone()).await?
            }
            result => result?,
        };
        let native = session["sessionId"]
            .as_str()
            .or(spec.pinned_native_id.as_deref())
            .ok_or("ACP omitted sessionId")?;
        if native.is_empty() || native.len() > 512 {
            return Err("Invalid ACP sessionId".into());
        }
        let mut mapper = AcpMapper::new(native.to_owned(), &init, &session, self.kind);
        if !mcp_skipped {
            mapper.mcp_auto_approve = spec.mcp_auto_approve.clone();
            // "Allow for this session" answers given to an earlier process
            // of this session (it slept since) still hold.
            mapper.grants = spec.session_grants.clone();
            for grant in mapper.grants.all() {
                if let (Some(server), Some(tool)) =
                    (grant["server"].as_str(), grant["tool"].as_str())
                {
                    if mapper.session_allowed.len() < MAX_SESSION_ALLOWED {
                        mapper.session_allowed.insert((server.into(), tool.into()));
                    }
                }
            }
        }
        mapper.cwd = spec.cwd.clone();
        // What Grok's always-approve switch re-sends with `session/resume`:
        // the servers this session was opened with, so the switch never
        // changes them.
        mapper.mcp_servers = params["mcpServers"].clone();
        mapper.launch_bypass_active = spec.launch_bypass && self.launch_bypass;
        mapper.adopt(self);
        mapper.offer_grok_modes(self.kind);
        // ACP has no portable system-context field. Hold the bounded handoff
        // until a real user send: opening a fork must stay idle and unbilled.
        mapper.portable_context = spec.portable_context.clone();
        let mut initial = vec![mapper.config_state(false)];
        if mcp_skipped {
            initial.push(DriverStep {
                events: vec![AgentEvent::Notice {
                    text: format!(
                        "{} opened this chat without Chimaera MCP tools because it did not accept their configuration.",
                        self.name
                    ),
                }],
                ..Default::default()
            });
        }
        // Settings use the same acknowledged protocol path as user changes,
        // but restoring one is not a pick: its ack must not overwrite the
        // remembered preference with this conversation's own value.
        mapper.restoring = true;
        for command in [
            spec.initial_model.as_ref().map(|v| AgentCommand::SetModel {
                model_id: v.clone(),
            }),
            spec.initial_mode
                .as_ref()
                // Launch-gated bypass is already active from the launch flag;
                // the server rejects `bypass-permissions` over `session/set_mode`.
                .filter(|v| v.as_str() != ACP_BYPASS_MODE && !mapper.launch_bypass_active)
                .map(|v| AgentCommand::SetMode { mode_id: v.clone() }),
            spec.initial_effort
                .as_ref()
                .map(|v| AgentCommand::SetEffort {
                    effort_id: v.clone(),
                }),
        ]
        .into_iter()
        .flatten()
        {
            initial.push(mapper.on_command(command));
        }
        mapper.restoring = false;
        Ok(Handshake { mapper, initial })
    }
}

struct Ask {
    wire_id: Value,
    options: Vec<PermissionOption>,
    /// The MCP (server, tool) and the agent's `allow_once` id when the ask
    /// carries `SESSION_ALLOW_OPTION`.
    session_allow: Option<(String, String, String)>,
}
enum Pending {
    Prompt(String),
    /// A prompt sent into the running turn (`AcpAdapter::steers`), whose
    /// message is `AcpMapper::steer`.
    Steer(String),
    /// The trailing flag is `chosen`: false for a handshake restore.
    Config(String, String, bool),
    Mode(String, bool),
    /// Grok's `/always-approve on|off` prompt: (on, chosen).
    AlwaysApprove(bool, bool),
    /// Grok's `session/resume {_meta.yoloMode}` on the open session: (on,
    /// chosen).
    YoloResume(bool, bool),
    /// Grok's `_x.ai/interject`, whose message is `AcpMapper::steer`.
    Interject,
    Model(String),
    /// Grok's `_x.ai/session/info`: the context window after a turn.
    GrokSessionInfo,
    /// Grok's `_x.ai/billing`: the account's credit window after a turn.
    GrokBilling,
}
impl Pending {
    /// A model change, by config option or by `session/set_model`.
    fn changes_model(&self) -> bool {
        matches!(self, Pending::Model(_)) || matches!(self, Pending::Config(c, ..) if c == "model")
    }
}
struct Queued {
    id: String,
    blocks: Vec<ContentBlock>,
    /// Messages a Send now joined to this one: they go out in the same
    /// prompt, after its blocks, in the order they were sent, and each
    /// resolves `sent` with it.
    joined: Vec<(String, Vec<ContentBlock>)>,
    /// Typed in place of an answer the agent had no field for (see
    /// `QuestionReply::Choice`): it is the reply on the question card, so it
    /// goes to the agent with no bubble of its own.
    silent: bool,
}
impl Queued {
    fn new(id: String, blocks: Vec<ContentBlock>) -> Self {
        Self {
            id,
            blocks,
            joined: Vec::new(),
            silent: false,
        }
    }
}
/// A message sent into the running turn and not yet handed off. Once the
/// active `Pending::Prompt` answers `end_turn`, the steer's own pending
/// request (`wire_id`) is promoted to `Pending::Prompt` and `self.steer`
/// clears so another mid-turn steer can follow cleanly.
struct Steer {
    wire_id: u64,
    item: Queued,
    /// `SendIfRunning`: a refusal settles it `Dropped`, never a later turn.
    if_running: bool,
    /// Sent as Grok's `_x.ai/interject`: never promoted to the turn's
    /// prompt, as no prompt of its own carries it. Once Grok has taken it
    /// (its echo, or a `queued` answer) it moves to `AcpMapper::grok_held`.
    interject: bool,
}
/// Silence after which an answered turn is shown as waiting although a
/// subagent has not been seen to report back (40 s of thinking seen live).
const SUBAGENT_QUIET: std::time::Duration = std::time::Duration::from_secs(300);
/// How soon the agent speaks about a background command that ended (11 s
/// seen live). Only decides whether a run's cause is named.
const REPORT_WITHIN: std::time::Duration = std::time::Duration::from_secs(60);
/// A model call of the open turn ended and has asked for no tool so far
/// (`AcpMapper::rest`).
struct Rest {
    since: std::time::Instant,
    /// `TurnWaiting` was journaled.
    shown: bool,
    /// A later model call reported its usage before anything else: a tool
    /// call that follows is that one's.
    next_call: bool,
    /// The prompt's token count when this call ended.
    usage: Usage,
}
/// An interjection Grok took and holds for its next model call (Pass 85:
/// the echo and the `queued` answer only acknowledge the queueing).
struct Held {
    item: Queued,
    /// Taken while a model call was streaming: that call does not read it,
    /// so a read counts only after its `response_completed`.
    boundary: bool,
    /// Held on its `queued` answer, its echo not yet seen: that echo is
    /// this message's, never a later one's with the same text.
    echo_owed: bool,
}
/// How long a turn's end waits for Grok to answer an interject still out
/// before treating the message as taken (it is never sent again).
const INTERJECT_ANSWER_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
/// One `agy acp` form question: `q<N>` with its option consts, parallel to
/// the [`Question`]'s options, and whether `q<N>_other` takes free text.
struct FormQuestion {
    consts: Vec<String>,
    other: bool,
    multi: bool,
}
enum QuestionReply {
    /// `elicitation/create` (`agy acp`): `{action, content {qN, qN_other}}`.
    Form(Vec<FormQuestion>),
    /// agy-acp 1.4.5's question as a permission request: the option ids,
    /// parallel to the one question's options. Its reply has no free-text
    /// field.
    Choice(Vec<String>),
}
struct AskedQuestion {
    wire_id: Value,
    reply: QuestionReply,
    questions: Vec<Question>,
}
/// What an open tool row shows, so an update that renames it can re-emit
/// its `ToolCall` whole.
struct Row {
    title: String,
    kind: ToolKind,
    locations: Vec<String>,
    command: Option<String>,
    /// The row already drew a diff or output: a permission request's copy
    /// adds nothing.
    has_content: bool,
    /// The status the row last showed, which a copied-in change keeps.
    status: ToolStatus,
    /// The model spoke on while it ran (`agy acp`): a background command,
    /// whose end the agent reports by itself.
    background: bool,
}
/// The question id of agy-acp 1.4.5's single question (its options carry
/// numeric ids of their own).
const CHOICE_QUESTION_ID: &str = "q1";
/// The chimaera MCP server's name in every agent's `mcpServers` entry.
const CHIMAERA_SERVER: &str = "chimaera";
/// The daemon's open-items tool (`chimaera-server` `mcp.rs`): its calls draw no row.
const CHIMAERA_OPEN_ITEMS_TOOL: &str = "open_items";
pub struct AcpMapper {
    native: String,
    model: Option<String>,
    mode: Option<String>,
    modes: Vec<ModeInfo>,
    models: Vec<ModelInfo>,
    commands: Vec<SlashCommand>,
    config: Value,
    caps: ChatCapabilities,
    next_id: u64,
    pending: HashMap<u64, Pending>,
    asks: HashMap<String, Ask>,
    queue: VecDeque<Queued>,
    turn: Option<String>,
    interrupted: bool,
    /// The tasks this agent scheduled for itself (`agy acp` only).
    schedules: Schedules,
    rest: Option<Rest>,
    /// The last prompt ended well: what `agy acp` then says with no turn
    /// open is a run it started itself, never history or a failed turn's
    /// last words.
    prompted: bool,
    /// The `messageId` of the last chunk. The tail of an answer can come
    /// after that call's `usage_update`; a new call's text has a new id.
    last_message: Option<String>,
    /// When a command left running in the background last ended: it may be
    /// what the agent speaks about next (`REPORT_WITHIN`).
    reported: Option<std::time::Instant>,
    /// Subagents this turn started that have not reported back. One that
    /// only thinks shows nothing on the wire, so the turn cannot be called
    /// waiting until the agent has spoken again for each.
    delegated: usize,
    /// The last model call asked for no tool while subagents were out: the
    /// next one began by itself.
    answered: bool,
    /// When the last frame of the session came.
    heard: Option<std::time::Instant>,
    /// Such a call came when a scheduled run was due, and was taken for it.
    run_folded: bool,
    /// The open prompt's running token total, and how much of it earlier
    /// turns already counted: one `agy acp` prompt spans every run of a
    /// scheduled task, and each run is a turn of its own.
    prompt_usage: Usage,
    counted_usage: Usage,
    coalescer: Coalescer,
    portable_context: Option<String>,
    /// [`AcpAdapter::prompt_text_cap`].
    prompt_text_cap: Option<usize>,
    /// The running turn's prompt carried `portable_context`.
    context_in_prompt: bool,
    restoring: bool,
    /// Grok advertises no modes; this adapter offers its always-approve
    /// toggle as one (see `offer_grok_modes`).
    grok_modes: bool,
    /// The limit chip last sent, so an unchanged billing read adds nothing.
    rate_limit_sent: Option<AgentEvent>,
    always_approve: bool,
    /// Grok switches always-approve with `session/resume {_meta.yoloMode}`
    /// on its open session (Pass 85): no prompt, no wait for the turn. Set
    /// when Grok advertises `sessionCapabilities.resume`; cleared for good
    /// only when Grok answers that it has no such method or parameter
    /// (-32601, -32602), which falls back to the `/always-approve` prompt.
    yolo_resume: bool,
    /// The value the last unanswered `YoloResume` asked for: what a new pick
    /// is compared against while it is out.
    yolo_target: Option<bool>,
    /// The `mcpServers` the session was opened with (`session/resume`
    /// re-states them).
    mcp_servers: Value,
    /// An always-approve change travels as a prompt, which Grok runs only
    /// between turns, and its command is listed only after the handshake.
    /// The request waits here (mode id, chosen) until it can be sent.
    deferred_mode: Option<(String, bool)>,
    /// A thinking-level change made while a model change is unanswered
    /// (level, chosen), sent once that answer lands. agy-acp 1.4.5 runs two
    /// `set_config_option`s at once and the model's resets the level: sent
    /// back to back, `thinking_level low` answered `high` (live 2026-11-04).
    deferred_effort: Option<(String, bool)>,
    /// Which agent the frames come from: each names an MCP tool call in its
    /// own pinned shape (`mcp_call`, PROTOCOL.md Pass 45).
    kind: &'static str,
    /// The embedder's standing consent (`SpawnSpec.mcp_auto_approve`),
    /// applied at the permission request — ACP has no pre-allow config.
    mcp_auto_approve: Option<crate::driver::McpAutoApprove>,
    mcp_unavailable: bool,
    /// Cursor names the MCP server and tool only on the `tool_call_update`
    /// that precedes its permission request (whose `toolCall` carries no
    /// `rawInput`): `toolCallId` → (provider, tool), dropped when the call
    /// ends or the turn does.
    mcp_calls: HashMap<String, (String, String)>,
    /// MCP (server, tool) pairs the user allowed for this session
    /// (`SESSION_ALLOW_OPTION`); held by this process only, so a relaunch
    /// asks again.
    session_allowed: HashSet<(String, String)>,
    /// The session's copy of `session_allowed`, which outlives this process
    /// (`SpawnSpec.session_grants`).
    grants: crate::driver::SessionGrants,
    /// Calls of the agent's own plan tool: the plan card is their whole
    /// surface, so they draw no row (as claude's TodoWrite).
    hidden_calls: HashSet<String>,
    /// What each open row shows — (title, kind, locations) — so a
    /// `tool_call_update` that renames the call can re-emit its `ToolCall`
    /// (Cursor opens every MCP call as "MCP: tool", Grok as "use_tool", and
    /// names it only on the update; PROTOCOL.md Pass 45). Dropped when the
    /// call ends or the turn does.
    open_rows: HashMap<String, Row>,
    /// Cursor's to-do list — `cursor/update_todos {merge: true}` upserts by
    /// id into it: (id, content, status) in the order first seen.
    todos: Vec<(String, String, String)>,
    /// The session's working directory, which Antigravity row titles are
    /// relative to.
    cwd: std::path::PathBuf,
    /// `AcpAdapter::elicitation`: `elicitation/create` is answered, not refused.
    elicitation: bool,
    /// `AcpAdapter::steers`.
    steers: bool,
    /// `AcpAdapter::interjects`.
    interjects: bool,
    steer: Option<Steer>,
    /// Grok's taken interjections, oldest first. Each stays `queued` until
    /// a model call that began after it was taken: Grok drains pending
    /// interjections into each model call and before a turn completes, and
    /// a stopped turn keeps them for the next prompt, so Chimaera never
    /// sends one again.
    grok_held: Vec<Held>,
    /// A Grok model call is streaming (a chunk came, its
    /// `response_completed` did not yet).
    grok_sampling: bool,
    /// When the turn ended with an interject's answer still out.
    interject_wait: Option<std::time::Instant>,
    /// Open questions by request id (Antigravity only).
    questions: HashMap<String, AskedQuestion>,
    /// Open non-question forms (`agy acp`): request id → (wire id, form).
    forms: HashMap<String, (Value, crate::elicitation::Elicitation)>,
    /// `AcpAdapter::launch_bypass`: advertise [`ACP_BYPASS_MODE`] in `modes`.
    launch_bypass_offered: bool,
    /// Process was started with its no-prompt launch flag (`SpawnSpec.launch_bypass`).
    launch_bypass_active: bool,
}
/// A prompt response's `usage` (ACP's unstable `PromptResponse.usage`):
/// the turn's own tokens, which `agy acp` (1.5.18, Pass 65) and agy-acp
/// 1.4.5 send. `inputTokens` leaves out the cached reads and writes and
/// `outputTokens` already holds the thought tokens (live: total = input +
/// cached read + cached write + output), so the input is the sum, as
/// claude's turn result is read. None when the response carries none.
fn turn_usage(usage: &Value) -> Option<Usage> {
    let tokens = |key: &str| usage[key].as_u64().unwrap_or(0);
    let input = tokens("inputTokens") + tokens("cachedReadTokens") + tokens("cachedWriteTokens");
    let output = tokens("outputTokens");
    (input > 0 || output > 0).then(|| Usage {
        input_tokens: input,
        output_tokens: output,
        total_tokens: tokens("totalTokens"),
        ..Usage::default()
    })
}

/// The tokens of `total` that `counted` does not hold yet.
fn usage_since(total: &Usage, counted: &Usage) -> Usage {
    Usage {
        input_tokens: total.input_tokens.saturating_sub(counted.input_tokens),
        output_tokens: total.output_tokens.saturating_sub(counted.output_tokens),
        total_tokens: total.total_tokens.saturating_sub(counted.total_tokens),
        ..total.clone()
    }
}

/// Grok's turn tokens, `PromptResponse._meta.usage` (live 1.0.106: `{inputTokens,
/// outputTokens, totalTokens, cachedReadTokens, cacheCreationTokens,
/// reasoningTokens, modelCalls, …}`, summed over the turn's model calls).
/// Its `inputTokens` already holds the cached reads (total = input +
/// output), so nothing is added to it. The flat `_meta.inputTokens` beside
/// it counts only the turn's last model call and is not read.
fn grok_turn_usage(usage: &Value) -> Option<Usage> {
    let tokens = |key: &str| usage[key].as_u64().unwrap_or(0);
    let (input, output) = (tokens("inputTokens"), tokens("outputTokens"));
    (input > 0 || output > 0).then(|| Usage {
        input_tokens: input,
        output_tokens: output,
        total_tokens: match tokens("totalTokens") {
            0 => input.saturating_add(output),
            total => total,
        },
        ..Usage::default()
    })
}

/// A context-window reading from `used` of `size` tokens.
fn context_usage(used: &Value, size: &Value) -> Option<AgentEvent> {
    let (used, size) = (used.as_u64()?, size.as_u64()?);
    (size > 0).then(|| AgentEvent::ContextUsage {
        total_tokens: used,
        max_tokens: size,
        percentage: (used as f64 / size as f64 * 100.0).clamp(0.0, 100.0),
        auto_compact_at: None,
    })
}

/// Grok's `_x.ai/billing` answer (live 1.0.46: `{config: {creditUsagePercent
/// 0-100, currentPeriod: {type: "USAGE_PERIOD_TYPE_WEEKLY", start, end}},
/// subscription_tier}`) as a usage window, and whether it is spent. Public
/// for the daemon's Agent-settings read.
pub fn grok_billing_usage(result: &Value) -> (Vec<UsageWindow>, bool) {
    let config = &result["config"];
    let period = &config["currentPeriod"];
    // The answer is proto3 JSON, which omits a zero-valued field: an unused
    // week has `currentPeriod` and no `creditUsagePercent` (live 2026-11-04,
    // Grok 1.0.46 and 1.0.70 alike). Without a period nothing is known.
    let Some(pct) = config["creditUsagePercent"]
        .as_f64()
        .or_else(|| period.is_object().then_some(0.0))
    else {
        return (Vec::new(), false);
    };
    let label = match period["type"].as_str() {
        Some("USAGE_PERIOD_TYPE_WEEKLY") => "weekly limit",
        Some("USAGE_PERIOD_TYPE_MONTHLY") => "monthly limit",
        Some("USAGE_PERIOD_TYPE_DAILY") => "daily limit",
        _ => "usage limit",
    };
    let pct = pct.clamp(0.0, 100.0);
    let window = UsageWindow {
        label: label.to_string(),
        utilization: pct,
        resets_at: period["end"].as_str().map(|end| truncate_label(end, 40)),
    };
    (vec![window], pct >= 100.0)
}

/// A finished shell call's output from its `rawOutput`, for agents whose
/// completed update carries no `content` (live 2026-11-04): agy-acp 1.4.5
/// `{combinedOutput, exitCode, …}`, Cursor 2026.10.22 `{exitCode, stdout,
/// stderr}`. Grok sends `content` text and never reaches here.
fn raw_shell_output(raw: &Value) -> Option<ToolContent> {
    let field = |key: &str| raw[key].as_str().filter(|s| !s.is_empty());
    let joined;
    let output = match (field("combinedOutput"), field("stdout"), field("stderr")) {
        (Some(combined), ..) => combined,
        (None, Some(out), Some(err)) => {
            joined = format!("{}\n{err}", out.trim_end_matches('\n'));
            &joined
        }
        (None, Some(one), None) | (None, None, Some(one)) => one,
        (None, None, None) => return None,
    };
    Some(output_content(output))
}

/// A tool's text output, capped the same way wherever it comes from.
fn output_content(output: &str) -> ToolContent {
    let (text, truncated) = cap_head_tail(output, 3072, 1024);
    ToolContent::Output { text, truncated }
}

/// Antigravity shell output as the command printed it: `agy acp` opens a
/// finished call's text with "Created At: …\nCompleted At: …\nCommand exited
/// with code N.\n\nCommand output:\n" (the two time lines absent when the
/// command went async), and both servers keep the terminal's `\r\n`. A
/// command that printed nothing is the whole sentence "Command exited with
/// code N.\n\nNo output from the command." (1.5.28, Pass 85), which is no
/// output at all. Only those exact forms are cut; capped text in, so the
/// copy stays bounded. The forms are matched after `\r\n` becomes `\n`, so a
/// frame whose own lines end in `\r\n` (an agy on Windows may write them)
/// is cut the same way.
fn agy_shell_text(text: &str) -> String {
    let text = text.replace("\r\n", "\n");
    let mut rest = text.as_str();
    for label in ["Created At: ", "Completed At: "] {
        if let Some(line) = rest.strip_prefix(label) {
            if let Some((_, after)) = line.split_once('\n') {
                rest = after;
            }
        }
    }
    let exit_code = |code: &str| {
        let code = code.strip_prefix('-').unwrap_or(code);
        !code.is_empty() && code.len() <= 12 && code.bytes().all(|b| b.is_ascii_digit())
    };
    let Some(after) = rest.strip_prefix("Command exited with code ") else {
        return text;
    };
    if let Some((code, body)) = after.split_once(".\n\nCommand output:\n") {
        if exit_code(code) {
            return body.to_string();
        }
    }
    if let Some((code, tail)) = after.split_once(".\n\nNo output from the command.") {
        if exit_code(code) && tail.trim().is_empty() {
            return String::new();
        }
    }
    text
}

/// A frame's `content` list as one row content (≤ 4 blocks, capped).
fn tool_content(content: &Value, kind: &str) -> Option<ToolContent> {
    let mut blocks = rows(content)
        .take(4)
        .filter_map(|v| {
            if v["type"] == "diff" {
                let (new_text, truncated) =
                    cap_head_tail(v["newText"].as_str().unwrap_or_default(), 3072, 1024);
                Some(ToolContent::Diff {
                    path: path(&v["path"])?,
                    old_text: v["oldText"]
                        .as_str()
                        .map(|s| cap_head_tail(s, 3072, 1024).0),
                    new_text,
                    truncated,
                })
            } else if v["content"]["type"] == "text" {
                let output = output_content(v["content"]["text"].as_str().unwrap_or_default());
                match output {
                    // A command that printed nothing draws no output.
                    ToolContent::Output { text, truncated } if kind == ANTIGRAVITY.kind => {
                        let text = agy_shell_text(&text);
                        (!text.is_empty() || truncated)
                            .then_some(ToolContent::Output { text, truncated })
                    }
                    other => Some(other),
                }
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    match blocks.len() {
        0 => None,
        1 => blocks.pop(),
        _ => Some(ToolContent::Batch { diffs: blocks }),
    }
}

/// The questions in an `agy acp` form (`elicitation/create`, Pass 62): every
/// property is `q<N>` — a string with `oneOf` choices, or an array whose
/// `items.anyOf` are the choices (multi-select) — or its free-text companion
/// `q<N>_other`. `None` for any other shape, which is never guessed at.
fn form_questions(schema: &Value) -> Option<(Vec<Question>, Vec<FormQuestion>)> {
    let properties = schema["properties"].as_object()?;
    let mut questions = Vec::new();
    let mut form = Vec::new();
    let mut seen = 0;
    for n in 1..=crate::model::COMMAND_ANSWER_QUESTIONS_MAX + 1 {
        let id = format!("q{n}");
        let Some(field) = properties.get(&id) else {
            break;
        };
        if n > crate::model::COMMAND_ANSWER_QUESTIONS_MAX {
            return None;
        }
        let (choices, multi) = match field["type"].as_str()? {
            "string" => (&field["oneOf"], false),
            "array" => (&field["items"]["anyOf"], true),
            _ => return None,
        };
        let choices = choices.as_array()?;
        if choices.is_empty() || choices.len() > MAX_CHOICES {
            return None;
        }
        let mut options = Vec::new();
        let mut consts = Vec::new();
        for choice in choices {
            let value = identifier(&choice["const"])?;
            let label = small(&choice["title"]);
            if label.trim().is_empty() || options.iter().any(|o: &QuestionOption| o.label == label)
            {
                return None;
            }
            options.push(QuestionOption {
                label,
                description: choice["description"]
                    .as_str()
                    .map(|d| cap_head_tail(d, 256, 0).0)
                    .unwrap_or_default(),
            });
            consts.push(value);
        }
        let other = properties.get(&format!("{id}_other"));
        if other.is_some_and(|o| o["type"] != "string") {
            return None;
        }
        seen += 1 + usize::from(other.is_some());
        questions.push(Question {
            id,
            header: String::new(),
            question: cap_head_tail(field["title"].as_str().unwrap_or_default(), 1024, 0).0,
            options,
            multi_select: multi,
        });
        form.push(FormQuestion {
            consts,
            other: other.is_some(),
            multi,
        });
    }
    (!questions.is_empty() && seen == properties.len()).then_some((questions, form))
}

fn text(v: &Value) -> String {
    cap_output(v.as_str().unwrap_or_default()).0
}
fn small(v: &Value) -> String {
    cap_head_tail(v.as_str().unwrap_or_default(), 128, 0).0
}
fn identifier(v: &Value) -> Option<String> {
    v.as_str()
        .filter(|s| !s.is_empty() && s.len() <= 128)
        .map(str::to_owned)
}
fn path(v: &Value) -> Option<String> {
    // Truncating an identity/path changes what a later action targets.
    v.as_str()
        .filter(|s| !s.is_empty() && s.len() <= 1024)
        .map(str::to_owned)
}
fn rows(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten().take(MAX_CHOICES)
}
fn unique_rows<'a>(v: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    let mut seen = HashSet::new();
    let key = key.to_owned();
    rows(v).filter(move |row| {
        row[&key]
            .as_str()
            .is_some_and(|id| !id.is_empty() && id.len() <= 128 && seen.insert(id.to_owned()))
    })
}

impl AcpMapper {
    fn new(native: String, init: &Value, session: &Value, kind: &'static str) -> Self {
        let models = unique_rows(&session["models"]["availableModels"], "modelId")
            .filter_map(|m| {
                let id = small(&m["modelId"]);
                (!id.is_empty()).then(|| ModelInfo {
                    label: m["name"]
                        .as_str()
                        .map(|s| cap_head_tail(s, 128, 0).0)
                        .unwrap_or_else(|| id.clone()),
                    id,
                    description: m["description"]
                        .as_str()
                        .map(|s| cap_head_tail(s, 256, 0).0),
                    resolved: None,
                    efforts: Vec::new(),
                    default_effort: None,
                })
            })
            .collect();
        let modes = unique_rows(&session["modes"]["availableModes"], "id")
            .filter_map(|m| {
                let id = small(&m["id"]);
                (!id.is_empty()).then(|| ModeInfo {
                    id,
                    label: small(&m["name"]),
                })
            })
            .collect();
        let mut mapper = Self {
            native,
            model: identifier(&session["models"]["currentModelId"]),
            mode: identifier(&session["modes"]["currentModeId"]),
            models,
            modes,
            commands: Vec::new(),
            config: Value::Null,
            caps: ChatCapabilities {
                commands: [
                    "send",
                    "permission",
                    "interrupt",
                    "send_after_turn",
                    "cancel_queued",
                    "send_now",
                ]
                .into_iter()
                .map(str::to_owned)
                .collect(),
                image_input: init["agentCapabilities"]["promptCapabilities"]["image"] == true,
                custom_model: false,
            },
            next_id: 10,
            pending: HashMap::new(),
            asks: HashMap::new(),
            queue: VecDeque::new(),
            turn: None,
            interrupted: false,
            schedules: Schedules::default(),
            rest: None,
            prompted: false,
            last_message: None,
            reported: None,
            delegated: 0,
            answered: false,
            run_folded: false,
            heard: None,
            prompt_usage: Usage::default(),
            counted_usage: Usage::default(),
            coalescer: Coalescer::new(),
            portable_context: None,
            prompt_text_cap: None,
            context_in_prompt: false,
            restoring: false,
            grok_modes: false,
            rate_limit_sent: None,
            always_approve: false,
            yolo_resume: kind == GROK.kind
                && init["agentCapabilities"]["sessionCapabilities"]["resume"].is_object(),
            yolo_target: None,
            mcp_servers: json!([]),
            deferred_mode: None,
            deferred_effort: None,
            kind,
            mcp_auto_approve: None,
            mcp_unavailable: false,
            mcp_calls: HashMap::new(),
            session_allowed: HashSet::new(),
            grants: Default::default(),
            hidden_calls: HashSet::new(),
            open_rows: HashMap::new(),
            todos: Vec::new(),
            cwd: std::path::PathBuf::new(),
            elicitation: false,
            steers: false,
            interjects: false,
            steer: None,
            grok_held: Vec::new(),
            grok_sampling: false,
            interject_wait: None,
            questions: HashMap::new(),
            forms: HashMap::new(),
            launch_bypass_offered: false,
            launch_bypass_active: false,
        };
        // Both Antigravity servers ask questions (Pass 62); the others never do.
        if kind == ANTIGRAVITY.kind {
            mapper.caps.commands.push("answer".into());
        }
        if !mapper.models.is_empty() {
            mapper.caps.commands.push("set_model".into());
        }
        if !mapper.modes.is_empty() {
            mapper.caps.commands.push("set_mode".into());
        }
        mapper.set_config(&session["configOptions"]);
        mapper
    }
    /// What the adapter itself brings to its sessions: form questions,
    /// mid-turn prompts or interjections with the `send_if_running` control they make real, and
    /// launch-gated no-prompt mode (#527).
    fn adopt(&mut self, adapter: &AcpAdapter) {
        self.elicitation = adapter.elicitation;
        self.steers = adapter.steers;
        self.interjects = adapter.interjects;
        self.launch_bypass_offered = adapter.launch_bypass;
        self.prompt_text_cap = adapter.prompt_text_cap;
        self.caps.commands.retain(|c| c != "send_if_running");
        if adapter.steers || adapter.interjects {
            self.caps.commands.push("send_if_running".into());
        }
        self.apply_launch_bypass();
    }
    /// Append the launch-gated Full access entry to `modes` (when the adapter
    /// supports it) and keep `self.mode` pinned to [`ACP_BYPASS_MODE`] while
    /// this process runs with its no-prompt flag.
    fn apply_launch_bypass(&mut self) {
        if self.launch_bypass_offered {
            if !self.modes.iter().any(|m| m.id == ACP_BYPASS_MODE) {
                self.modes.push(ModeInfo {
                    id: ACP_BYPASS_MODE.into(),
                    label: NO_PROMPT_MODE_LABEL.into(),
                });
            }
            if !self.caps.commands.iter().any(|c| c == "set_mode") {
                self.caps.commands.push("set_mode".into());
            }
        }
        if self.launch_bypass_active {
            self.mode = Some(ACP_BYPASS_MODE.into());
        }
    }
    /// Grok 1.0.46 advertises no modes, but its `/always-approve on|off`
    /// command switches approvals mid-session without a model call
    /// (PROTOCOL.md, ACP). While Grok lists that command, offer Normal and
    /// Always-approve, Grok's own names. A session that advertises modes
    /// keeps its own list.
    fn offer_grok_modes(&mut self, kind: &str) {
        self.grok_modes = kind == GROK.kind && self.modes.is_empty();
    }
    /// Called on every command list. The listing itself reads the current
    /// mode back: the handshake's `Init` preceded it with no mode at all.
    fn list_grok_modes(&mut self, step: &mut DriverStep) {
        // A session that starts advertising a mode control owns the list.
        if rows(&self.config).any(|c| c["category"] == "mode") {
            self.grok_modes = false;
            return;
        }
        let listed = self.commands.iter().any(|c| c.name == ALWAYS_APPROVE);
        let before = self.modes.len();
        self.modes = if listed {
            [
                ("default", "Normal"),
                (ALWAYS_APPROVE, NO_PROMPT_MODE_LABEL),
            ]
            .into_iter()
            .map(|(id, label)| ModeInfo {
                id: id.into(),
                label: label.into(),
            })
            .collect()
        } else {
            Vec::new()
        };
        self.mode = listed.then(|| self.grok_mode().into());
        self.caps.commands.retain(|c| c != "set_mode");
        if listed {
            self.caps.commands.push("set_mode".into());
        }
        if self.modes.len() == before {
            step.events.push(self.catalog());
            return;
        }
        step.events.extend(self.config_state(false).events);
        if listed {
            self.changed("mode", self.grok_mode().into(), false, step);
        }
    }
    fn grok_mode(&self) -> &'static str {
        if self.always_approve {
            ALWAYS_APPROVE
        } else {
            "default"
        }
    }
    /// The switch travels as a `session/prompt`, so it occupies the session
    /// like a turn: sends wait behind it, and it waits behind a turn.
    fn switching(&self) -> bool {
        self.pending
            .values()
            .any(|p| matches!(p, Pending::AlwaysApprove(..)))
    }
    /// A steer still in flight after its turn ended runs as that turn's
    /// continuation inside the agent, so nothing new may start beside it.
    fn busy(&self) -> bool {
        self.turn.is_some() || self.switching() || self.steer.is_some()
    }
    /// Whether a message can join the running turn now: `agy acp` refuses a
    /// prompt while a permission or a question is open (`-32603 "the running
    /// prompt is waiting for a permission or question answer"`, Pass 62), and
    /// one steer at a time keeps the hand-off unambiguous. Grok's interject
    /// is held to the same conditions: its behaviour with an approval open
    /// is unprobed.
    fn can_steer(&self) -> bool {
        (self.interjects || (self.steers && self.prompt_open()))
            && self.turn.is_some()
            && !self.waiting()
            && !self.interrupted
            && !self.switching()
            && self.steer.is_none()
            && self.grok_held.len() < MAX_HELD
            && self.pending.len() < MAX_PENDING
            && self.queue.is_empty()
            && self.asks.is_empty()
            && self.questions.is_empty()
            && self.forms.is_empty()
    }
    /// Whether these blocks can join the running turn now: Grok's interject
    /// carries text alone, so a message with an image (or nothing to say)
    /// keeps the queue.
    fn can_steer_blocks(&self, blocks: &[ContentBlock]) -> bool {
        self.can_steer()
            && (!self.interjects
                || (blocks
                    .iter()
                    .all(|b| matches!(b, ContentBlock::Text { .. }))
                    && !blocks_text(blocks).is_empty()))
    }
    /// Whether the open turn's own prompt is still unanswered. A run `agy
    /// acp` started with none open has no prompt.
    fn prompt_open(&self) -> bool {
        self.turn.as_ref().is_some_and(|turn| {
            self.pending
                .values()
                .any(|p| matches!(p, Pending::Prompt(t) if t == turn))
        })
    }
    /// The open turn is shown as waiting (`TurnWaiting`).
    fn waiting(&self) -> bool {
        self.rest.as_ref().is_some_and(|r| r.shown)
    }
    /// A run the agent started itself, working now: a message joins it as
    /// that turn's prompt.
    fn can_join(&self) -> bool {
        self.steers
            && self.turn.is_some()
            && !self.interrupted
            && self.rest.is_none()
            && !self.prompt_open()
            && self.steer.is_none()
            && self.pending.len() < MAX_PENDING
            && self.queue.is_empty()
            && self.asks.is_empty()
            && self.questions.is_empty()
            && self.forms.is_empty()
    }
    fn join(&mut self, item: Queued, step: &mut DriverStep) {
        let Some(turn) = self.turn.clone() else {
            return;
        };
        // Mid-turn like a steer, and settled like one: whoever sent it (an
        // agent's message too) waits for `Sent`.
        self.flush_into(step);
        step.events
            .push(Self::echo(&item.blocks, item.id.clone(), true, false));
        let prompt = Self::prompt_blocks(&item);
        self.request(
            "session/prompt",
            json!({"sessionId":self.native,"prompt":prompt}),
            Pending::Prompt(turn),
            step,
        );
        Self::settle_sent(&item, step);
        self.fresh_prompt();
        // What comes next answers the message.
        self.answered = false;
    }
    /// A prompt's token count starts at zero.
    fn fresh_prompt(&mut self) {
        self.prompt_usage = Usage::default();
        self.counted_usage = Usage::default();
    }
    fn schedule_event(&self) -> AgentEvent {
        AgentEvent::Schedule {
            wakeup: None,
            jobs: self.schedules.jobs(),
        }
    }
    /// A turn at rest is over: its last model call asked for nothing, and
    /// something new begins. Its prompt, still open, answers to nobody.
    fn finish_rested(&mut self, step: &mut DriverStep) {
        self.flush_into(step);
        let rest = self.rest.take();
        let Some(turn_id) = self.turn.take() else {
            return;
        };
        // A run that starts with a tool has reported its own call by now.
        let total = rest.map_or_else(|| self.prompt_usage.clone(), |rest| rest.usage);
        let usage = usage_since(&total, &self.counted_usage);
        self.counted_usage = total;
        step.events
            .push(AgentEvent::TurnCompleted { turn_id, usage });
    }
    /// A model call began by itself (`agy acp`: a scheduled run, or other
    /// background work reporting back): it is a turn of its own. A prompt
    /// still open now answers for it.
    fn wake(&mut self, step: &mut DriverStep) {
        let old = self.turn.clone();
        self.finish_rested(step);
        let turn = fresh_uuid();
        for pending in self.pending.values_mut() {
            if let Pending::Prompt(t) = pending {
                if Some(&*t) == old.as_ref() {
                    *t = turn.clone();
                }
            }
        }
        self.turn = Some(turn.clone());
        step.events.push(AgentEvent::TurnStarted {
            turn_id: turn.clone(),
        });
        // The agent took the message in flight, whose prompt this turn now is.
        if let Some(steer) = self.steer.take_if(|s| !s.interject) {
            if let Some(slot) = self.pending.get_mut(&steer.wire_id) {
                *slot = Pending::Prompt(turn);
            }
            Self::settle_sent(&steer.item, step);
            self.fresh_prompt();
            return;
        }
        let live = !self.schedules.is_empty();
        let reported = self.reported.take();
        let cause = if reported.is_some_and(|at| at.elapsed() < REPORT_WITHIN) {
            // The command that just ended, or a run: not ours to say.
            self.schedules.superseded();
            self.schedules.catch_up(crate::now_ms());
            None
        } else {
            self.schedules.ran(crate::now_ms())
        };
        if let Some(cause) = cause {
            step.events.push(AgentEvent::TurnCause {
                turn_id: turn,
                kind: "job".into(),
                detail: (!cause.prompt.is_empty()).then_some(cause.prompt),
                schedule: (!cause.schedule.is_empty()).then_some(cause.schedule),
            });
        }
        if live {
            step.events.push(self.schedule_event());
        }
    }
    /// A model call began by itself while subagents were out: one of them
    /// reported back, unless a scheduled run was due or a background command
    /// just ended. That is held against each subagent once at most, or a
    /// schedule could keep the turn open for good.
    fn spoke_again(&mut self, step: &mut DriverStep) {
        self.answered = false;
        let due = self.schedules.folded(crate::now_ms());
        let command = self
            .reported
            .take()
            .is_some_and(|at| at.elapsed() < REPORT_WITHIN);
        if (due || command) && !self.run_folded {
            self.run_folded = true;
        } else {
            self.run_folded = false;
            self.delegated -= 1;
        }
        if due {
            step.events.push(self.schedule_event());
        }
    }
    /// A subagent's own tool call is open (`<conversation>:<call>`).
    fn child_running(&self) -> bool {
        self.open_rows.keys().any(|id| id.contains(':'))
    }
    fn forget_delegated(&mut self) {
        self.delegated = 0;
        self.answered = false;
        self.run_folded = false;
    }
    /// Reads one `agy acp` frame for where its model calls begin and end
    /// (Pass 92): a call is text, then a `usage_update`, then the tools it
    /// asked for, and only a call that asked for none ends a turn. So text
    /// after such a call is a new one that began by itself.
    fn track_calls(&mut self, kind: &str, update: &Value, step: &mut DriverStep) {
        if !self.steers || self.interrupted {
            return;
        }
        self.heard = Some(std::time::Instant::now());
        let expected = self.prompted
            || self.steer.as_ref().is_some_and(|s| !s.interject)
            || !self.schedules.is_empty()
            || self.schedules.last_run_starting();
        if self.turn.is_none() && !expected {
            return;
        }
        if kind.ends_with("_chunk") {
            if update["content"]["text"].as_str() == Some("") {
                return;
            }
            let message = update["messageId"].as_str();
            if message.is_some() && message == self.last_message.as_deref() {
                // The rest of an answer already reported.
                if let Some(rest) = &mut self.rest {
                    rest.since = std::time::Instant::now();
                    if let (true, Some(turn_id)) =
                        (std::mem::take(&mut rest.shown), self.turn.clone())
                    {
                        step.events.push(AgentEvent::TurnWaiting {
                            turn_id,
                            waiting: false,
                        });
                    }
                }
                return;
            }
            self.last_message = message.map(str::to_owned);
        }
        match kind {
            "agent_message_chunk" | "agent_thought_chunk" | "tool_call" => {
                let tool = kind == "tool_call";
                // A subagent's own call says nothing about the agent's.
                let child = update["toolCallId"]
                    .as_str()
                    .is_some_and(|id| id.contains(':'));
                if self.answered && tool {
                    self.answered = child;
                } else if self.answered {
                    self.spoke_again(step);
                }
                match &self.rest {
                    None if self.turn.is_none() => self.wake(step),
                    // The answered call's own tool: the turn goes on.
                    Some(rest) if tool && !rest.next_call => {
                        let shown = rest.shown;
                        self.rest = None;
                        if let (true, Some(turn_id)) = (shown, self.turn.clone()) {
                            step.events.push(AgentEvent::TurnWaiting {
                                turn_id,
                                waiting: false,
                            });
                        }
                    }
                    Some(_) => self.wake(step),
                    None => {}
                }
                if tool && update["name"] == "invoke_subagent" {
                    self.delegated = (self.delegated + 1).min(MAX_PENDING);
                }
            }
            "tool_call_update"
                if update["name"] == "invoke_subagent" && update["status"] == "failed" =>
            {
                self.delegated = self.delegated.saturating_sub(1);
                self.answered &= self.delegated > 0;
            }
            // A call that ends here was given the result of every tool row
            // still open: such a row is a command left in the background, and
            // no reason to call the agent busy. A subagent's rows
            // (`<conversation>:<call>`) are its own work, still going on.
            "usage_update" if self.turn.is_some() => {
                for (id, row) in &mut self.open_rows {
                    row.background |= !id.contains(':');
                }
                let counted = turn_usage(&update["_meta"]["antigravity"]["turnUsage"]);
                let prompt = self.prompt_open();
                // With a prompt open, a report without the prompt's count is
                // a run's that was under way when the prompt came.
                if prompt && counted.is_none() {
                    return;
                }
                if let Some(usage) = counted {
                    self.prompt_usage = usage;
                }
                if self.answered {
                    // A second call reported before it said anything.
                    self.spoke_again(step);
                }
                if let Some(rest) = &mut self.rest {
                    rest.next_call = true;
                } else if self.delegated > 0 {
                    self.answered = true;
                } else if !self.child_running()
                    && self.steer.is_none()
                    && (!prompt || !self.schedules.is_empty())
                {
                    self.rest = Some(Rest {
                        since: std::time::Instant::now(),
                        shown: false,
                        next_call: false,
                        usage: self.prompt_usage.clone(),
                    });
                }
            }
            _ => {}
        }
    }
    /// Shows an answered turn as waiting once it has stayed quiet, and lets
    /// what was held for the turn's end go.
    fn show_rest(&mut self, now: std::time::Instant) -> DriverStep {
        let mut step = DriverStep::default();
        // The count of subagents out cannot be exact: two can report in one
        // reply, and one's report can be read in the middle of other work.
        // So a long silence with none of their commands running is a wait.
        if self.answered
            && self.steer.is_none()
            && (!self.prompt_open() || !self.schedules.is_empty())
            && !self.child_running()
            && self
                .heard
                .is_some_and(|at| now.duration_since(at) >= SUBAGENT_QUIET)
        {
            self.forget_delegated();
            self.rest = Some(Rest {
                since: self.heard.unwrap_or(now),
                shown: false,
                next_call: false,
                usage: self.prompt_usage.clone(),
            });
        }
        let quiet = self
            .rest
            .as_ref()
            .is_some_and(|r| !r.shown && now.duration_since(r.since) >= REST_SHOWN_AFTER);
        if !quiet || self.interrupted || !self.asks.is_empty() {
            return step;
        }
        if !self.queue.is_empty() {
            self.finish_rested(&mut step);
            self.resume(&mut step);
            return step;
        }
        self.flush_into(&mut step);
        if let (Some(rest), Some(turn_id)) = (&mut self.rest, self.turn.clone()) {
            rest.shown = true;
            step.events.push(AgentEvent::TurnWaiting {
                turn_id,
                waiting: true,
            });
            if self.schedules.catch_up(crate::now_ms()) {
                step.events.push(self.schedule_event());
            }
        }
        step
    }
    /// A `schedule` call (`agy acp`). The tool returns at once and its row
    /// says so; the task itself is on the session's schedule until the same
    /// call reports `completed` (its last run is starting, or it was
    /// killed) or `failed`. Whether the frame was one.
    fn on_schedule(&mut self, id: &str, update: &Value, step: &mut DriverStep) -> bool {
        if !self.steers {
            return false;
        }
        let ended = matches!(update["status"].as_str(), Some("completed" | "failed"));
        if update["sessionUpdate"] == "tool_call" && update["name"] == "schedule" && !ended {
            let input = &update["rawInput"];
            let title = self.schedules.add(id, input, crate::now_ms());
            step.events.push(AgentEvent::ToolCall {
                id: id.to_owned(),
                kind: ToolKind::Other,
                title,
                locations: Vec::new(),
                status: ToolStatus::Completed,
                cross_turn: false,
                command: None,
            });
            if serde_json::to_vec(input).is_ok_and(|v| v.len() <= 32 * 1024) {
                step.events.push(AgentEvent::ToolRenderData {
                    id: id.to_owned(),
                    name: Some("schedule".into()),
                    input: Some(input.clone()),
                    output: None,
                });
            }
            step.events.push(self.schedule_event());
            return true;
        }
        if !self.schedules.owns(id) {
            return false;
        }
        let failed = update["status"] == "failed";
        let starting = !failed && (self.turn.is_none() || self.rest.is_some() || self.answered);
        let stopped = self.schedules.stopping(id);
        if ended && self.schedules.end(id, starting) {
            // A Stop ends every task the same way; that is not a failure.
            if failed && !stopped {
                step.events.push(AgentEvent::ToolCallUpdate {
                    id: id.to_owned(),
                    status: ToolStatus::Failed,
                    content: tool_content(&update["content"], self.kind),
                });
            }
            step.events.push(self.schedule_event());
        }
        true
    }
    fn send_steer(&mut self, item: Queued, if_running: bool, step: &mut DriverStep) {
        let Some(turn) = self.turn.clone() else {
            return;
        };
        // The message, not a scheduled run, is what the agent answers next.
        self.rest = None;
        let wire_id = self.next_id;
        let before = self.pending.len();
        let interject = self.interjects;
        if interject {
            self.request(
                "_x.ai/interject",
                json!({"sessionId":self.native,"text":blocks_text(&item.blocks)}),
                Pending::Interject,
                step,
            );
        } else {
            let prompt = Self::prompt_blocks(&item);
            self.request(
                "session/prompt",
                json!({"sessionId":self.native,"prompt":prompt}),
                Pending::Steer(turn),
                step,
            );
        }
        self.steer = Some(Steer {
            wire_id,
            item,
            if_running,
            interject,
        });
        if self.pending.len() == before {
            // Refused for capacity: it waits for the turn's end, or misses it.
            self.unsteer(step);
        }
    }
    /// A steer the agent refused or cancelled before taking it: an ordinary
    /// message waits for the turn's end, first in line (it was sent before
    /// anything queued after it), and whatever queued behind it goes in the
    /// same prompt in the order sent (Pass 60's rule: a Send now that
    /// cancelled the turn must not leave its message a turn behind); a
    /// `SendIfRunning` missed its turn.
    fn unsteer(&mut self, step: &mut DriverStep) {
        let Some(steer) = self.steer.take() else {
            return;
        };
        self.interject_wait = None;
        if steer.if_running {
            step.events.push(AgentEvent::UserMessageUpdate {
                id: steer.item.id,
                state: UserMessageState::Dropped,
            });
            return;
        }
        let mut head = steer.item;
        for item in self.queue.drain(..) {
            if !item.silent {
                head.joined.push((item.id, item.blocks));
            }
            head.joined.extend(item.joined);
        }
        self.queue.push_back(head);
    }
    /// The user's Stop ends what only answered the stopped turn: a typed
    /// answer to agy-acp 1.4.5's question (`Queued::silent`) goes with it.
    fn drop_silent(&mut self) {
        let queue = std::mem::take(&mut self.queue);
        for mut item in queue {
            if !item.silent {
                self.queue.push_back(item);
            } else if !item.joined.is_empty() {
                let (id, blocks) = item.joined.remove(0);
                item.id = id;
                item.blocks = blocks;
                item.silent = false;
                self.queue.push_back(item);
            }
        }
    }
    fn settle_sent(item: &Queued, step: &mut DriverStep) {
        let head = (!item.silent).then_some(&item.id);
        for id in head.into_iter().chain(item.joined.iter().map(|(id, _)| id)) {
            step.events.push(AgentEvent::UserMessageUpdate {
                id: id.clone(),
                state: UserMessageState::Sent,
            });
        }
    }
    /// The in-flight interjection is Grok's now: it leaves the steer slot
    /// (so the next message can interject) and waits, `queued`, for a
    /// model call that reads it.
    /// With no turn open, the next prompt may go now.
    fn hold_steer(&mut self, echo_owed: bool, step: &mut DriverStep) {
        if let Some(steer) = self.steer.take_if(|s| s.interject) {
            self.grok_held.push(Held {
                item: steer.item,
                boundary: self.grok_sampling,
                echo_owed,
            });
            self.interject_wait = None;
            if self.turn.is_none() {
                self.resume(step);
            }
        }
    }
    /// The turn ended and Grok has not answered the interject within
    /// `INTERJECT_ANSWER_WAIT`: it is treated as taken (sending it again
    /// could deliver it twice), and the queue moves on. A late answer then
    /// finds no request and changes nothing.
    fn interject_watchdog(&mut self, now: std::time::Instant) -> DriverStep {
        let mut step = DriverStep::default();
        if self
            .interject_wait
            .is_some_and(|since| now.duration_since(since) >= INTERJECT_ANSWER_WAIT)
        {
            self.interject_wait = None;
            if let Some(wire_id) = self
                .steer
                .as_ref()
                .filter(|s| s.interject)
                .map(|s| s.wire_id)
            {
                self.pending.remove(&wire_id);
                self.hold_steer(false, &mut step);
            }
        }
        step
    }
    /// A Grok model call that began after these interjections were taken
    /// is under way or done: it read them.
    fn grok_read(&mut self, step: &mut DriverStep) {
        if self.grok_held.iter().all(|h| h.boundary) {
            return;
        }
        self.flush_into(step);
        let (read, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut self.grok_held)
            .into_iter()
            .partition(|h| !h.boundary);
        self.grok_held = waiting;
        for held in read {
            Self::settle_sent(&held.item, step);
        }
    }
    fn prompt_blocks(item: &Queued) -> Vec<Value> {
        item.blocks
            .iter()
            .chain(item.joined.iter().flat_map(|(_, blocks)| blocks.iter()))
            // A blank block reads to the agent as a message that came through
            // empty (ingress strips them; this is the backstop).
            .filter(|b| b.has_content())
            .map(|b| match b {
                ContentBlock::Text { text } => json!({"type":"text","text":text}),
                ContentBlock::Image {
                    media_type, data, ..
                } => json!({"type":"image","mimeType":media_type,"data":data}),
                ContentBlock::Skill { name, .. } => {
                    json!({"type":"text","text":format!("/{name}")})
                }
            })
            .collect()
    }
    fn set_grok_mode(&mut self, target: &str, chosen: bool, step: &mut DriverStep) {
        let offered = self.modes.iter().any(|m| m.id == target);
        // `session/resume` switches mid-turn; the prompt waits for the turn.
        let by_resume = self.yolo_resume;
        if self.turn.is_some() && !by_resume {
            step.events.push(AgentEvent::Notice {
                text: "Grok changes this between turns. It will switch when this turn ends.".into(),
            });
        }
        // A restore runs before Grok has listed its commands.
        if (self.busy() && !by_resume) || (!offered && self.restoring) {
            self.deferred_mode = Some((target.into(), chosen));
            return;
        }
        if !offered {
            step.events.push(AgentEvent::Notice {
                text: "This control is not offered by the agent".into(),
            });
            return;
        }
        let on = target == ALWAYS_APPROVE;
        if by_resume {
            // A restore always states the value: what a reopened session
            // runs with is never left to Grok's own default.
            if !chosen || on != self.yolo_target.unwrap_or(self.always_approve) {
                let before = self.pending.len();
                self.request(
                    "session/resume",
                    json!({"sessionId":self.native,"cwd":self.cwd,"mcpServers":self.mcp_servers,"_meta":{"yoloMode":on}}),
                    Pending::YoloResume(on, chosen),
                    step,
                );
                if self.pending.len() > before {
                    self.yolo_target = Some(on);
                }
            } else if chosen && self.yolo_target.is_none() {
                // Already there: a pick still reads back (one in flight reads
                // back with its answer).
                self.changed("mode", target.into(), true, step);
            }
            return;
        }
        if on == self.always_approve {
            // Already there: a pick still reads back, a restore has nothing to say.
            if chosen {
                self.changed("mode", target.into(), true, step);
            }
            return;
        }
        let text = format!("/{ALWAYS_APPROVE} {}", if on { "on" } else { "off" });
        self.request(
            "session/prompt",
            json!({"sessionId":self.native,"prompt":[{"type":"text","text":text}]}),
            Pending::AlwaysApprove(on, chosen),
            step,
        );
    }
    /// The session is free: first a held mode switch, then the next queued
    /// send — never both in one step, as each is a `session/prompt`.
    fn resume(&mut self, step: &mut DriverStep) {
        if self.busy() {
            return;
        }
        let listed = self.modes.iter().any(|m| m.id == ALWAYS_APPROVE);
        if let Some((target, chosen)) = self.deferred_mode.take_if(|_| listed) {
            self.set_grok_mode(&target, chosen, step);
        }
        if !self.busy() {
            if let Some(item) = self.queue.pop_front() {
                self.start(item, true, step);
            }
        }
    }
    fn set_config(&mut self, config: &Value) {
        // Keep only bounded controls; descriptions and provider metadata are
        // untrusted and are not part of the executable configuration.
        self.config = Value::Array(unique_rows(config, "id").filter(|c| c["type"] == "select").map(|c| {
            let flattened = Value::Array(rows(&c["options"]).flat_map(|o| {
                if o["options"].is_array() { rows(&o["options"]).collect::<Vec<_>>() } else { vec![o] }
            }).take(MAX_CHOICES).cloned().collect());
            let options: Vec<_> = unique_rows(&flattened, "value")
            .map(|o| json!({"value":small(&o["value"]),"name":small(&o["name"])})).collect();
            json!({"id":small(&c["id"]),"category":small(&c["category"]),"currentValue":small(&c["currentValue"]),"options":options})
        }).collect());
        if let Some(c) = rows(&self.config).find(|c| c["category"] == "model") {
            self.models = rows(&c["options"])
                .map(|o| ModelInfo {
                    id: small(&o["value"]),
                    label: small(&o["name"]),
                    description: None,
                    resolved: None,
                    efforts: Vec::new(),
                    default_effort: None,
                })
                .collect();
            self.model = Some(small(&c["currentValue"]));
        }
        if let Some(c) = rows(&self.config).find(|c| c["category"] == "mode") {
            self.modes = rows(&c["options"])
                .map(|o| ModeInfo {
                    id: small(&o["value"]),
                    label: small(&o["name"]),
                })
                .collect();
            self.mode = Some(small(&c["currentValue"]));
        }
        for model in &mut self.models {
            model.efforts.clear();
            model.default_effort = None;
        }
        let effort = rows(&self.config).find(|c| c["category"] == "thought_level");
        if let Some(c) = effort {
            if let Some(model) = self
                .models
                .iter_mut()
                .find(|m| Some(&m.id) == self.model.as_ref())
            {
                model.efforts = rows(&c["options"]).map(|o| small(&o["value"])).collect();
                model.default_effort = Some(small(&c["currentValue"]));
            }
        }
        for (command, offered) in [
            ("set_model", !self.models.is_empty()),
            ("set_mode", !self.modes.is_empty()),
            ("set_effort", effort.is_some()),
        ] {
            self.caps.commands.retain(|c| c != command);
            if offered {
                self.caps.commands.push(command.into());
            }
        }
        self.apply_launch_bypass();
    }
    fn config_state(&self, chosen: bool) -> DriverStep {
        let mut step = DriverStep::default();
        step.events.push(self.catalog());
        step.events.push(AgentEvent::Capabilities {
            capabilities: self.caps.clone(),
        });
        step.events.push(AgentEvent::EffortState {
            effort: rows(&self.config)
                .find(|c| c["category"] == "thought_level")
                .map(|c| small(&c["currentValue"])),
            ultracode: false,
            chosen,
        });
        step
    }
    fn request(&mut self, method: &str, params: Value, pending: Pending, step: &mut DriverStep) {
        if self.pending.len() >= MAX_PENDING {
            step.events.push(AgentEvent::Error {
                message: "Too many pending agent requests".into(),
                fatal: false,
                sign_in: false,
            });
            return;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.pending.insert(id, pending);
        step.outbound
            .push(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}));
    }
    fn flush_into(&mut self, step: &mut DriverStep) {
        step.events.extend(self.coalescer.flush());
    }
    fn echo(blocks: &[ContentBlock], id: String, queued: bool, after_turn: bool) -> AgentEvent {
        AgentEvent::UserMessage {
            text: blocks_text(blocks),
            attachments: blocks
                .iter()
                .filter(|b| matches!(b, ContentBlock::Image { .. }))
                .count() as u32,
            attachment_paths: image_paths(blocks),
            id: Some(id),
            queued,
            after_turn,
            origin: None,
        }
    }
    fn start(&mut self, item: Queued, was_queued: bool, step: &mut DriverStep) {
        if self.pending.len() >= MAX_PENDING {
            if !was_queued {
                step.events
                    .push(Self::echo(&item.blocks, item.id.clone(), true, true));
            }
            for id in std::iter::once(item.id).chain(item.joined.into_iter().map(|(id, _)| id)) {
                step.events.push(AgentEvent::UserMessageUpdate {
                    id,
                    state: UserMessageState::Dropped,
                });
            }
            step.events.push(AgentEvent::Error {
                message: "Too many pending agent requests; resend this message".into(),
                fatal: false,
                sign_in: false,
            });
            return;
        }
        let mut prompt = Self::prompt_blocks(&item);
        self.context_in_prompt = false;
        if let Some(context) = &self.portable_context {
            // The handoff goes first, so an agent that cuts long prompts off
            // the end would cut the user's own words: fit it beside them.
            let fitted = match self.prompt_text_cap {
                Some(cap) => {
                    let words: usize = prompt
                        .iter()
                        .filter_map(|block| block["text"].as_str())
                        .map(str::len)
                        .sum();
                    crate::model::fit_fork_context(
                        context,
                        cap.saturating_sub(words + PROMPT_CAP_MARGIN),
                    )
                }
                None => Some(std::borrow::Cow::Borrowed(context.as_str())),
            };
            match fitted {
                Some(context) => {
                    prompt.insert(0, json!({"type":"text","text":context}));
                    self.context_in_prompt = true;
                }
                None => step.events.push(AgentEvent::Notice {
                    text: "This message is too long to send with the copied conversation: the agent gets it alone, and the conversation goes with your next message".into(),
                }),
            }
        }
        let turn = fresh_uuid();
        self.request(
            "session/prompt",
            json!({"sessionId":self.native,"prompt":prompt}),
            Pending::Prompt(turn.clone()),
            step,
        );
        if was_queued {
            Self::settle_sent(&item, step);
        } else {
            step.events
                .push(Self::echo(&item.blocks, item.id, false, false));
        }
        self.turn = Some(turn.clone());
        self.interrupted = false;
        self.reported = None;
        self.forget_delegated();
        self.rest = None;
        self.schedules.superseded();
        self.fresh_prompt();
        step.events.push(AgentEvent::TurnStarted { turn_id: turn });
    }
    fn cancel(&mut self, step: &mut DriverStep) {
        // Between turns a scheduled task is still the user's to stop.
        if self.turn.is_none() && self.schedules.is_empty() {
            return;
        }
        // No prompt will answer for a run the agent started itself.
        let unanswered = self.steers && self.turn.is_some() && !self.prompt_open();
        self.interrupted = true;
        self.rest = None;
        self.schedules.stop();
        self.drop_silent();
        for (request_id, ask) in self.asks.drain() {
            step.outbound.push(json!({"jsonrpc":"2.0","id":ask.wire_id,"result":{"outcome":{"outcome":"cancelled"}}}));
            step.events.push(AgentEvent::PermissionResolved {
                request_id,
                option_id: "cancelled".into(),
            });
        }
        self.withdraw_questions(true, step);
        step.outbound.push(
            json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":self.native}}),
        );
        if unanswered {
            let turn = self.turn.clone().expect("checked above");
            let stopped = json!({"result":{"stopReason":"cancelled"}});
            self.end_turn(turn, &stopped, None, step);
        }
    }
    /// The open questions and forms resolve unanswered; `reply` sends each
    /// its cancel (false once the process is gone).
    fn withdraw_questions(&mut self, reply: bool, step: &mut DriverStep) {
        for (request_id, asked) in self.questions.drain() {
            if reply {
                step.outbound
                    .push(Self::question_cancel(&asked.wire_id, &asked.reply));
            }
            step.events.push(AgentEvent::QuestionResolved {
                request_id,
                answers: Default::default(),
            });
        }
        for (request_id, (wire_id, _)) in self.forms.drain() {
            if reply {
                step.outbound
                    .push(json!({"jsonrpc":"2.0","id":wire_id,"result":{"action":"cancel"}}));
            }
            step.events.push(AgentEvent::ElicitationResolved {
                request_id,
                action: "cancel".into(),
            });
        }
    }
    fn question_cancel(wire_id: &Value, reply: &QuestionReply) -> Value {
        match reply {
            QuestionReply::Form(_) => {
                json!({"jsonrpc":"2.0","id":wire_id,"result":{"action":"cancel"}})
            }
            QuestionReply::Choice(_) => {
                json!({"jsonrpc":"2.0","id":wire_id,"result":{"outcome":{"outcome":"cancelled"}}})
            }
        }
    }
    /// The user's answer, mapped back onto the reply shape the agent asked in.
    /// Typed text with no field to carry it (a single-choice permission
    /// request, an `agy acp` question without `q<N>_other`) withdraws or
    /// skips that question and reaches the agent as the next prompt, named
    /// as the answer it is; text beside a pick there is dropped. The
    /// resolution reports only what the agent was given.
    fn answer(
        &mut self,
        request_id: String,
        answers: HashMap<String, Vec<String>>,
        step: &mut DriverStep,
    ) {
        let Some(asked) = self.questions.remove(&request_id) else {
            step.events.push(AgentEvent::QuestionResolved {
                request_id,
                answers: Default::default(),
            });
            step.events.push(AgentEvent::Notice {
                text: "That question is no longer active. Ask again if needed.".into(),
            });
            return;
        };
        let picked = |question: &Question| -> (Vec<usize>, Option<String>) {
            let mut chosen = Vec::new();
            let mut typed = Vec::new();
            for label in answers.get(&question.id).into_iter().flatten() {
                match question.options.iter().position(|o| &o.label == label) {
                    Some(at) if !chosen.contains(&at) => chosen.push(at),
                    Some(_) => {}
                    None if !label.trim().is_empty() => typed.push(label.trim()),
                    None => {}
                }
            }
            (chosen, (!typed.is_empty()).then(|| typed.join("\n")))
        };
        let label = |question: &Question, at: usize| question.options[at].label.clone();
        // What the agent is given, per question id, as the card will show it.
        let mut delivered: HashMap<String, Vec<String>> = HashMap::new();
        // Typed answers with no field of their own: the next prompt.
        let mut follow: Vec<(String, String)> = Vec::new();
        match &asked.reply {
            QuestionReply::Form(form) => {
                let mut content = serde_json::Map::new();
                for (question, field) in asked.questions.iter().zip(form) {
                    let (chosen, typed) = picked(question);
                    let consts: Vec<&String> = chosen.iter().map(|&i| &field.consts[i]).collect();
                    let mut shown: Vec<String> = Vec::new();
                    if field.multi && !consts.is_empty() {
                        content.insert(question.id.clone(), json!(consts));
                        shown.extend(chosen.iter().map(|&i| label(question, i)));
                    } else if let Some(first) = consts.first() {
                        content.insert(question.id.clone(), json!(first));
                        shown.push(label(question, chosen[0]));
                    }
                    match typed {
                        Some(text) if field.other => {
                            content.insert(format!("{}_other", question.id), json!(text));
                            shown.push(text);
                        }
                        Some(text) if chosen.is_empty() => {
                            follow.push((question.id.clone(), text));
                        }
                        _ => {}
                    }
                    if !shown.is_empty() {
                        delivered.insert(question.id.clone(), shown);
                    }
                }
                if content.is_empty() {
                    step.outbound
                        .push(Self::question_cancel(&asked.wire_id, &asked.reply));
                } else {
                    step.outbound.push(json!({"jsonrpc":"2.0","id":asked.wire_id,"result":{"action":"accept","content":content}}));
                }
            }
            QuestionReply::Choice(option_ids) => {
                let Some(question) = asked.questions.first() else {
                    return;
                };
                let (chosen, typed) = picked(question);
                if let Some(&at) = chosen.first() {
                    step.outbound.push(json!({"jsonrpc":"2.0","id":asked.wire_id,"result":{"outcome":{"outcome":"selected","optionId":option_ids[at]}}}));
                    delivered.insert(question.id.clone(), vec![label(question, at)]);
                } else {
                    // The request offers only its options: free text cancels it.
                    step.outbound
                        .push(Self::question_cancel(&asked.wire_id, &asked.reply));
                    if let Some(text) = typed {
                        follow.push((question.id.clone(), text));
                    }
                }
            }
        }
        if !follow.is_empty() {
            if self.queue.len() >= MAX_PENDING {
                step.events.push(AgentEvent::Notice {
                    text: "Your typed answer could not be sent: too many messages are waiting. Send it again once the turn ends.".into(),
                });
            } else {
                let text = follow
                    .iter()
                    .map(|(id, text)| {
                        let asked_as = asked
                            .questions
                            .iter()
                            .find(|q| &q.id == id)
                            .map_or("", |q| q.question.as_str());
                        format!("My answer to your question \"{asked_as}\": {text}")
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n");
                // No bubble of its own: the card shows it as the reply.
                let mut item = Queued::new(fresh_uuid(), vec![ContentBlock::Text { text }]);
                item.silent = true;
                self.queue.push_front(item);
                self.resume(step);
                for (id, text) in follow {
                    delivered.entry(id).or_default().push(text);
                }
            }
        }
        step.events.push(AgentEvent::QuestionResolved {
            request_id,
            answers: delivered,
        });
    }
    /// agy-acp 1.4.5 asks a question as a permission request (Pass 62): its
    /// `toolCall` is `{toolCallId: "interaction_<hex>", title: <question>,
    /// status, rawInput: {}}` with no `kind`, and every option — the answers,
    /// ids "1", "2", … — is `allow_once`. Matched exactly, so no approval can
    /// ever be read as a question.
    fn choice_question(&self, params: &Value) -> Option<AskedQuestion> {
        let call = &params["toolCall"];
        if self.kind != ANTIGRAVITY.kind
            || params["sessionId"] != self.native
            || !call["toolCallId"]
                .as_str()
                .is_some_and(|id| id.starts_with("interaction_") && id.len() <= 128)
            || call.get("kind").is_some_and(|k| !k.is_null())
        {
            return None;
        }
        let raw = params["options"].as_array()?;
        if raw.is_empty() || raw.len() > MAX_CHOICES {
            return None;
        }
        let mut options = Vec::new();
        let mut ids = Vec::new();
        for o in raw {
            let id = identifier(&o["optionId"])?;
            let label = small(&o["name"]);
            if o["kind"] != "allow_once"
                || label.trim().is_empty()
                || ids.contains(&id)
                || options.iter().any(|x: &QuestionOption| x.label == label)
            {
                return None;
            }
            ids.push(id);
            options.push(QuestionOption {
                label,
                description: String::new(),
            });
        }
        let question = cap_head_tail(call["title"].as_str().unwrap_or_default(), 1024, 0).0;
        if question.trim().is_empty() {
            return None;
        }
        Some(AskedQuestion {
            wire_id: Value::Null,
            reply: QuestionReply::Choice(ids),
            questions: vec![Question {
                id: CHOICE_QUESTION_ID.into(),
                header: String::new(),
                question,
                options,
                multi_select: false,
            }],
        })
    }
    /// Show a question card, or answer it cancelled when no more fit.
    fn ask(
        &mut self,
        request_id: String,
        wire_id: Value,
        mut asked: AskedQuestion,
        step: &mut DriverStep,
    ) {
        asked.wire_id = wire_id;
        if self.questions.len() >= MAX_PENDING || self.questions.contains_key(&request_id) {
            step.outbound
                .push(Self::question_cancel(&asked.wire_id, &asked.reply));
            return;
        }
        step.events.push(AgentEvent::QuestionRequest {
            request_id: request_id.clone(),
            questions: asked.questions.clone(),
            expires_at_ms: None,
        });
        self.questions.insert(request_id, asked);
    }
    /// `elicitation/create` (`agy acp`): its question form becomes a question
    /// card; any other form the shared MCP-form normalizer can show becomes
    /// a form card; the rest is declined. Always answered.
    fn on_elicitation(&mut self, frame: &Value, step: &mut DriverStep) {
        let params = &frame["params"];
        let request_id = frame["id"].to_string();
        let decline = json!({"jsonrpc":"2.0","id":frame["id"],"result":{"action":"decline"}});
        if request_id.len() > 256 || params["sessionId"] != self.native || params["mode"] != "form"
        {
            step.outbound.push(decline);
            return;
        }
        let schema = &params["requestedSchema"];
        if let Some((questions, form)) = form_questions(schema) {
            let asked = AskedQuestion {
                wire_id: Value::Null,
                reply: QuestionReply::Form(form),
                questions,
            };
            self.ask(request_id, frame["id"].clone(), asked, step);
            return;
        }
        let form = crate::elicitation::Elicitation::parse("form", schema, None);
        if form.unsupported.is_some()
            || self.forms.len() >= crate::elicitation::ELICITATION_PENDING
            || self.forms.contains_key(&request_id)
        {
            step.outbound.push(decline);
            return;
        }
        step.events.push(AgentEvent::ElicitationRequest {
            request_id: request_id.clone(),
            server: ANTIGRAVITY.name.into(),
            message: truncate_label(params["message"].as_str().unwrap_or_default(), 8192),
            elicitation: form.clone(),
        });
        self.forms.insert(request_id, (frame["id"].clone(), form));
    }
    /// Calls that draw no row: the agent's own plan bookkeeping (Cursor's
    /// `updateTodos`, Grok's `kind: "plan"` tool), chimaera's `update_plan`
    /// and `open_items` (the daemon journals the plan and the items itself,
    /// as for claude; the card is the whole surface), and an Antigravity
    /// question, whose card is its row. Cursor opens every MCP call as
    /// "MCP: tool" and names it only on a later update, so its `open_items`
    /// row still draws.
    fn hidden_call(&self, update: &Value) -> bool {
        if update["rawInput"]["_toolName"] == "updateTodos"
            || update["_meta"]["x.ai/tool"]["kind"] == "plan"
        {
            return true;
        }
        // grok 1.0.46 opens an MCP call as its `use_tool` tool with
        // `rawInput.tool_name: "<server>__<tool>"` (Pass 45).
        if self.kind == GROK.kind {
            return update["_meta"]["x.ai/tool"]["kind"] == "use_tool"
                && update["rawInput"]["tool_name"]
                    == format!("{CHIMAERA_SERVER}__{CHIMAERA_OPEN_ITEMS_TOOL}");
        }
        if self.kind != ANTIGRAVITY.kind {
            return false;
        }
        let name = update["name"].as_str().unwrap_or_default();
        let interaction = update["toolCallId"]
            .as_str()
            .is_some_and(|id| id.starts_with("interaction_"))
            && update.get("kind").is_none_or(Value::is_null);
        // `agy acp` 1.5.26 wraps client MCP calls in `call_mcp_tool`
        // (`rawInput {ServerName, ToolName}`); 1.5.12–1.5.18 named them
        // `mcp_<server>_<tool>`; agy-acp 1.4.5 carries `_meta.mcp {server,
        // tool}` (Pass 45, Pass 62, Pass 73).
        let mcp = &update["_meta"]["mcp"];
        let input = &update["rawInput"];
        let own = ["update_plan", CHIMAERA_OPEN_ITEMS_TOOL]
            .iter()
            .any(|tool| {
                (name == "call_mcp_tool"
                    && input["ServerName"] == CHIMAERA_SERVER
                    && input["ToolName"] == *tool)
                    || name == format!("mcp_{CHIMAERA_SERVER}_{tool}")
                    || (update["_meta"]["is_mcp_tool_call"] == true
                        && mcp["server"] == CHIMAERA_SERVER
                        && mcp["tool"] == *tool)
            });
        // `agy acp`'s own `update_steps` tool draws the plan card directly
        // (`agy_update_steps`); hiding its tool row matches TodoWrite /
        // todo_write / updateTodos.
        name == "ask_question" || name == "update_steps" || interaction || own
    }
    /// Map `agy acp`'s built-in `update_steps` call (`rawInput.steps` /
    /// `args.steps`: `[{title, status}]`, Pass 73) into a `Plan` level-set.
    /// `skipped` steps leave the card (as Cursor's `cancelled` to-dos do);
    /// `failed` stays `Todo` so unfinished work never reads as done.
    fn agy_update_steps(update: &Value) -> Option<Vec<PlanEntry>> {
        let steps = update["rawInput"]["steps"]
            .as_array()
            .or_else(|| update["args"]["steps"].as_array())?;
        let entries = steps
            .iter()
            .take(PLAN_TASKS_CAP)
            .filter_map(|s| {
                let status = s["status"].as_str().unwrap_or_default();
                if status == "skipped" {
                    return None;
                }
                let title = s["title"].as_str().map(str::trim).unwrap_or_default();
                if title.is_empty() {
                    return None;
                }
                Some(PlanEntry {
                    content: truncate_label(title, PLAN_LABEL_MAX),
                    status: match status {
                        "done" | "completed" => PlanStatus::Done,
                        "in_progress" => PlanStatus::InProgress,
                        _ => PlanStatus::Todo,
                    },
                    ..Default::default()
                })
            })
            .collect();
        Some(entries)
    }
    /// The file an Antigravity row is about, as the row should name it:
    /// workspace-relative under the session's folder, else the file's name
    /// (agy's own title climbs out with "../../../…").
    fn agy_file(&self, update: &Value, locations: &[String]) -> Option<String> {
        let input = &update["rawInput"];
        let full = locations.first().cloned().or_else(|| {
            ["Path", "TargetFile", "file_path", "AbsolutePath"]
                .iter()
                .find_map(|key| path(&input[*key]))
        })?;
        let full = std::path::Path::new(&full);
        let shown = full
            .strip_prefix(&self.cwd)
            .ok()
            .filter(|rel| !self.cwd.as_os_str().is_empty() && !rel.as_os_str().is_empty())
            .map(|rel| rel.to_string_lossy().into_owned())
            .or_else(|| full.file_name().map(|n| n.to_string_lossy().into_owned()))?;
        Some(truncate_label(&shown, 200))
    }
    /// An Antigravity row's title and kind, in the `Name: detail` form the
    /// other drivers' rows use (Pass 62): file tools name their file, a
    /// subagent its role, a command stays its command line, and an unknown
    /// tool keeps its own name without agy's "Run "/"Running …?" wrapper.
    fn agy_row(
        &self,
        update: &Value,
        title: String,
        kind: ToolKind,
        locations: &[String],
    ) -> (String, ToolKind) {
        let name = update["name"].as_str().unwrap_or_default();
        let bare = title
            .strip_prefix("Running ")
            .or_else(|| title.strip_prefix("Run "))
            .map(|t| t.strip_suffix('?').unwrap_or(t))
            .filter(|t| {
                *t == name
                    || (!t.is_empty()
                        && t.len() <= 64
                        && t.bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'))
            });
        let tool = if name.is_empty() {
            bare.unwrap_or_default()
        } else {
            name
        };
        if tool == "call_mcp_tool" {
            let input = &update["rawInput"];
            if let (Some(server), Some(mcp_tool)) = (
                identifier(&input["ServerName"]),
                identifier(&input["ToolName"]),
            ) {
                return (format!("{server}: {mcp_tool}"), ToolKind::Other);
            }
        }
        if tool == "invoke_subagent" {
            let input = &update["rawInput"];
            let label = input["Role"]
                .as_str()
                .map(str::trim)
                .filter(|r| !r.is_empty())
                .or_else(|| input["Prompt"].as_str().and_then(|p| p.lines().next()))
                .map(|r| truncate_label(r.trim(), 120));
            return match label {
                Some(label) if !label.is_empty() => (format!("Agent: {label}"), ToolKind::Agent),
                _ => ("Agent".into(), ToolKind::Agent),
            };
        }
        let verb = match kind {
            ToolKind::Read => Some("Read"),
            ToolKind::Edit if tool.starts_with("write") => Some("Write"),
            ToolKind::Edit => Some("Edit"),
            _ => None,
        };
        if let Some(verb) = verb {
            if let Some(file) = self.agy_file(update, locations) {
                return (format!("{verb}: {file}"), kind);
            }
        }
        match bare {
            Some(bare) if kind != ToolKind::Execute => (bare.to_owned(), kind),
            _ => (title, kind),
        }
    }
    /// The turn's last prompt answered: the turn ends, and whatever it held
    /// open (approvals, questions, rows) ends with it.
    fn end_turn(
        &mut self,
        turn_id: String,
        frame: &Value,
        error: Option<String>,
        step: &mut DriverStep,
    ) {
        self.flush_into(step);
        self.prompted = error.is_none() && frame["result"]["stopReason"] == "end_turn";
        if let Some(reason) = error {
            step.events.push(AgentEvent::TurnAborted {
                turn_id,
                reason,
                interrupted: self.interrupted,
            });
        } else if frame["result"]["stopReason"] == "cancelled" {
            step.events.push(AgentEvent::TurnAborted {
                turn_id,
                reason: "stopped".into(),
                interrupted: true,
            });
        } else {
            self.accept_context(step);
            let result = &frame["result"];
            let usage = turn_usage(&result["usage"]).map(|u| usage_since(&u, &self.counted_usage));
            let usage = usage.or_else(|| {
                (self.kind == GROK.kind)
                    .then(|| grok_turn_usage(&result["_meta"]["usage"]))
                    .flatten()
            });
            step.events.push(AgentEvent::TurnCompleted {
                turn_id,
                usage: usage.unwrap_or_default(),
            });
            // Free reads (no model call), live 1.0.46. Never
            // stacked: a Grok that leaves them unanswered must
            // not fill `pending` until prompts are refused.
            let asking = self
                .pending
                .values()
                .any(|p| matches!(p, Pending::GrokSessionInfo | Pending::GrokBilling));
            if self.kind == GROK.kind && !asking {
                let session = json!({"sessionId": self.native});
                self.request(
                    "_x.ai/session/info",
                    session,
                    Pending::GrokSessionInfo,
                    step,
                );
                self.request("_x.ai/billing", json!({}), Pending::GrokBilling, step);
            }
        }
        self.turn = None;
        self.rest = None;
        self.fresh_prompt();
        if self.schedules.catch_up(crate::now_ms()) {
            step.events.push(self.schedule_event());
        }
        self.mcp_calls.clear();
        self.hidden_calls.clear();
        // A background command can outlive the prompt it was started in.
        let stopped = self.interrupted;
        self.open_rows.retain(|_, row| row.background && !stopped);
        self.forget_delegated();
        for (request_id, _) in self.asks.drain() {
            step.events.push(AgentEvent::PermissionResolved {
                request_id,
                option_id: "cancelled".into(),
            });
        }
        // A question still open when the turn ends would hold the agent's
        // request forever: it is answered cancelled.
        self.withdraw_questions(true, step);
        // An interjection Grok took is never sent again: Grok drains one it
        // still holds before completing the turn, and a stopped turn keeps
        // it for the next prompt (Pass 85). One whose answer is still out
        // stays in flight, holding the next prompt until that answer says
        // whether Grok took it, for `INTERJECT_ANSWER_WAIT` at most.
        self.grok_sampling = false;
        if self.steer.as_ref().is_some_and(|s| s.interject) {
            self.interject_wait = Some(std::time::Instant::now());
        }
        for held in &mut self.grok_held {
            held.boundary = false;
        }
        self.resume(step);
    }
    fn accept_context(&mut self, step: &mut DriverStep) {
        // A prompt sent without the copy (it did not fit beside the
        // message) leaves it held for the next one.
        if self.turn.is_some() && self.context_in_prompt && self.portable_context.take().is_some() {
            step.events.push(AgentEvent::ForkContextConsumed);
        }
    }
    /// The MCP server a permission request names, and the tool when the
    /// whole frame has this agent's pinned shape (live-captured, PROTOCOL.md
    /// Pass 45) — `None` for anything that is not an MCP call (a shell
    /// command, a file edit, an agent this adapter has no shape for). The
    /// model-chosen tool name is interpolated verbatim into every title, so
    /// the title is checked against the structured fields, never parsed on
    /// its own; the tool keeps a quote-free charset.
    fn mcp_call(&self, call: &Value) -> Option<(String, Option<String>)> {
        let title = call["title"].as_str()?;
        let plain = |s: &str| {
            !s.is_empty()
                && s.len() <= 128
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        };
        let (server, tool, pinned) = match self.kind {
            // agy-acp 1.2.1 / 1.4.5: `_meta {mcp: {server, tool},
            // is_mcp_tool_call}`, title `<server>_<tool>`.
            // `agy acp` 1.5.26: lazy MCP wrapper `name: "call_mcp_tool"`,
            // `rawInput {ServerName, ToolName}`, title `MCP Tool <ToolName>`
            // (Pass 73).
            // `agy acp` 1.5.12–1.5.18: no `_meta`; `name: "mcp_<server>_<tool>"`,
            // title `Run <name>` (Pass 62). The server half is ambiguous in
            // the name alone (both halves may hold `_`), so only the
            // consented server is ever read out of it.
            k if k == ANTIGRAVITY.kind && call["name"] == "call_mcp_tool" => {
                let input = &call["rawInput"];
                let server = identifier(&input["ServerName"])?;
                let tool = identifier(&input["ToolName"])?;
                let pinned = title == format!("MCP Tool {tool}");
                (server, tool, pinned)
            }
            k if k == ANTIGRAVITY.kind && call["_meta"]["is_mcp_tool_call"] != true => {
                let name = identifier(&call["name"])?;
                let server = self.mcp_auto_approve.as_ref()?.server.clone();
                let tool = name.strip_prefix(&format!("mcp_{server}_"))?.to_owned();
                let pinned = title == format!("Run {name}");
                (server, tool, pinned)
            }
            k if k == ANTIGRAVITY.kind => {
                let meta = &call["_meta"];
                let server = identifier(&meta["mcp"]["server"])?;
                let tool = identifier(&meta["mcp"]["tool"])?;
                let pinned = title == format!("{server}_{tool}");
                (server, tool, pinned)
            }
            // grok 1.0.46: `rawInput {variant: "UseTool", tool_name:
            // "<server>__<tool>"}` under `_meta["x.ai/tool"].kind ==
            // "use_tool"`; the title is the tool_name again.
            k if k == GROK.kind => {
                let input = &call["rawInput"];
                if input["variant"] != "UseTool" || call["_meta"]["x.ai/tool"]["kind"] != "use_tool"
                {
                    return None;
                }
                let name = identifier(&input["tool_name"])?;
                let (server, tool) = name.split_once("__")?;
                (server.to_owned(), tool.to_owned(), title == name)
            }
            // cursor 2026.10.14: the request's toolCall has no rawInput; the
            // `tool_call_update` before it said `{providerIdentifier,
            // toolName}` (kept in `mcp_calls`), and the title must agree:
            // `<server>-<tool>: <tool>`.
            k if k == CURSOR.kind => {
                let (provider, tool) = self.mcp_calls.get(call["toolCallId"].as_str()?)?;
                let pinned = title == format!("{provider}-{tool}: {tool}");
                (provider.clone(), tool.clone(), pinned)
            }
            _ => return None,
        };
        if !plain(&server) {
            return None;
        }
        Some((server, (pinned && plain(&tool)).then_some(tool)))
    }
    /// The embedder's standing consent, answered at the prompt: the id of
    /// an offered `allow_once` option — never `allow_always`, which the agent
    /// would keep past this process — or `None` to surface the ask. Scoped
    /// hard, as the codex driver's: one server; a listed tool only in the
    /// exact pinned shape (a reworded title, with a consent, warns so drift
    /// is diagnosable); whole-server consent needs the structured server
    /// match alone.
    fn pre_approved(&self, call: &Value, options: &[PermissionOption]) -> Option<String> {
        let allow = self.mcp_auto_approve.as_ref()?;
        let (server, tool) = self.mcp_call(call)?;
        if server != allow.server {
            return None;
        }
        let approved = match (&allow.tools, tool) {
            (None, _) => true,
            (Some(list), Some(tool)) => list.contains(&tool),
            (Some(_), None) => {
                tracing::warn!(
                    agent = self.kind,
                    title = call["title"].as_str().unwrap_or_default(),
                    "ACP MCP permission request did not match the pinned shape; \
                     surfacing the prompt instead of pre-approving"
                );
                false
            }
        };
        if !approved {
            return None;
        }
        options
            .iter()
            .find(|o| o.kind == PermissionOptionKind::AllowOnce)
            .map(|o| o.id.clone())
    }
    /// An MCP tool ask the agent offers no lasting allow for: the (server,
    /// tool, `allow_once` id) the user can allow for the rest of this
    /// session, with `SESSION_ALLOW_OPTION` added to `options` while room
    /// is left. Only a call in the agent's exact pinned shape (`mcp_call`
    /// names the tool) qualifies, so a reworded title never inherits a
    /// consent. An agent that offers `allow_always` keeps its own.
    fn session_allow(
        &self,
        call: &Value,
        options: &mut Vec<PermissionOption>,
    ) -> Option<(String, String, String)> {
        if options
            .iter()
            .any(|o| o.kind == PermissionOptionKind::AllowAlways)
        {
            return None;
        }
        let allow_once = options
            .iter()
            .find(|o| o.kind == PermissionOptionKind::AllowOnce)?
            .id
            .clone();
        let (server, tool) = self.mcp_call(call)?;
        let key = (server, tool?);
        if self.session_allowed.contains(&key) {
            return Some((key.0, key.1, allow_once));
        }
        if self.session_allowed.len() >= MAX_SESSION_ALLOWED {
            return None;
        }
        options.push(PermissionOption {
            id: SESSION_ALLOW_OPTION.into(),
            label: "Allow for this session".into(),
            kind: PermissionOptionKind::AllowAlways,
        });
        Some((key.0, key.1, allow_once))
    }
    /// Fold a `cursor/update_todos` into the session's list (`merge: false`
    /// replaces it, `true` upserts by id, order of first sight) and return
    /// the plan card's entries. The card has no "cancelled" state, so a
    /// cancelled to-do leaves it; the list keeps it for the reply.
    fn cursor_todos(&mut self, params: &Value) -> Vec<PlanEntry> {
        if params["merge"] != true {
            self.todos.clear();
        }
        for todo in rows(&params["todos"]) {
            let Some(id) = identifier(&todo["id"]) else {
                continue;
            };
            let content = cap_head_tail(todo["content"].as_str().unwrap_or_default(), 2048, 0).0;
            let status = small(&todo["status"]);
            if let Some(row) = self.todos.iter_mut().find(|r| r.0 == id) {
                row.1 = content;
                row.2 = status;
            } else if self.todos.len() < PLAN_TASKS_CAP {
                self.todos.push((id, content, status));
            }
        }
        self.todos
            .iter()
            .filter(|(_, _, status)| status != "cancelled")
            .map(|(id, content, status)| PlanEntry {
                content: truncate_label(content, PLAN_LABEL_MAX),
                status: crate::claude::plan_status(status),
                id: Some(id.clone()),
                ..Default::default()
            })
            .collect()
    }
    fn config_command(&mut self, category: &str, value: &str, step: &mut DriverStep) {
        if category == "mode" && (value == ACP_BYPASS_MODE || self.launch_bypass_active) {
            step.events.push(AgentEvent::Notice {
                text: "Switching Full access relaunches this chat session.".into(),
            });
            return;
        }
        let model_in_flight = self.pending.values().any(Pending::changes_model);
        if category == "thought_level" && model_in_flight {
            self.deferred_effort = Some((value.into(), !self.restoring));
            return;
        }
        let control = rows(&self.config)
            .find(|c| c["category"] == category)
            .cloned();
        if let Some(c) = control {
            if !rows(&c["options"]).any(|o| o["value"] == value) {
                if let Some((model, level)) = self.split_thought_level(category, value) {
                    self.config_command("model", &model, step);
                    self.config_command("thought_level", &level, step);
                    return;
                }
                step.events.push(AgentEvent::Notice {
                    text: "That option is not offered by this agent".into(),
                });
                return;
            }
            self.request(
                "session/set_config_option",
                json!({"sessionId":self.native,"configId":c["id"],"value":value}),
                Pending::Config(category.into(), value.into(), !self.restoring),
                step,
            );
        } else if category == "mode" && self.grok_modes {
            self.set_grok_mode(value, !self.restoring, step);
        } else {
            let (method, params, pending) = match category {
                "model" if self.models.iter().any(|m| m.id == value) => (
                    "session/set_model",
                    json!({"sessionId":self.native,"modelId":value}),
                    Pending::Model(value.into()),
                ),
                "mode" if self.modes.iter().any(|m| m.id == value) => (
                    "session/set_mode",
                    json!({"sessionId":self.native,"modeId":value}),
                    Pending::Mode(value.into(), !self.restoring),
                ),
                _ => {
                    step.events.push(AgentEvent::Notice {
                        text: "This control is not offered by the agent".into(),
                    });
                    return;
                }
            };
            self.request(method, params, pending, step);
        }
    }
    /// A model id that bundles its thinking level (agy-acp 1.2.1 offered
    /// `gemini-3.8-flash-high`; 1.4.5 offers model `gemini-3.8-flash` plus a
    /// `thought_level` control) as the two values it now is, when the agent
    /// offers both. A remembered pick from the old catalog then restores the
    /// same model and effort instead of a "not offered" notice.
    fn split_thought_level(&self, category: &str, value: &str) -> Option<(String, String)> {
        if category != "model" {
            return None;
        }
        let offers = |category: &str, value: &str| {
            rows(&self.config)
                .find(|c| c["category"] == category)
                .is_some_and(|c| rows(&c["options"]).any(|o| o["value"] == value))
        };
        // Every hyphen, so a level that has one of its own still splits.
        value.match_indices('-').find_map(|(at, _)| {
            let (model, level) = (&value[..at], &value[at + 1..]);
            (offers("model", model) && offers("thought_level", level))
                .then(|| (model.to_owned(), level.to_owned()))
        })
    }
    fn catalog(&self) -> AgentEvent {
        AgentEvent::Catalog {
            models: self.models.clone(),
            modes: self.modes.clone(),
            slash_commands: self.commands.clone(),
        }
    }
    fn changed(&mut self, category: &str, value: String, chosen: bool, step: &mut DriverStep) {
        match category {
            "model" => {
                let from = self.model.replace(value.clone());
                step.events.push(AgentEvent::ModelSwitched {
                    from,
                    to: value,
                    reason: None,
                    retract_current_turn: false,
                });
            }
            "mode" => {
                self.mode = Some(value.clone());
                step.events.push(AgentEvent::ModeChanged {
                    mode_id: value,
                    chosen,
                });
            }
            "thought_level" => step.events.push(AgentEvent::EffortState {
                effort: Some(value),
                ultracode: false,
                chosen,
            }),
            _ => {}
        }
    }
}
impl Mapper for AcpMapper {
    fn capabilities(&self) -> Option<ChatCapabilities> {
        Some(self.caps.clone())
    }
    fn init_event(&self) -> AgentEvent {
        AgentEvent::Init {
            native_session_id: self.native.clone(),
            model: self.model.clone(),
            modes: self.modes.clone(),
            current_mode: self.mode.clone(),
            slash_commands: self.commands.clone(),
            models: self.models.clone(),
            agent_version: None,
            remote_control_available: false,
            remote_control_auto_enable: false,
            remote_control: None,
        }
    }
    fn flush(&mut self) -> Option<AgentEvent> {
        self.coalescer.flush()
    }
    fn tick(&mut self) -> DriverStep {
        let now = std::time::Instant::now();
        let mut step = self.interject_watchdog(now);
        let rest = self.show_rest(now);
        step.events.extend(rest.events);
        step.outbound.extend(rest.outbound);
        step
    }
    fn on_command(&mut self, cmd: AgentCommand) -> DriverStep {
        let mut step = DriverStep::default();
        let after_turn = matches!(cmd, AgentCommand::SendAfterTurn { .. });
        match cmd {
            AgentCommand::Send { blocks } | AgentCommand::SendAfterTurn { blocks } => {
                let id = fresh_uuid();
                if (!self.caps.image_input
                    && blocks
                        .iter()
                        .any(|b| matches!(b, ContentBlock::Image { .. })))
                    || blocks
                        .iter()
                        .any(|b| matches!(b, ContentBlock::Skill { .. }))
                    || self.pending.len() >= MAX_PENDING
                    || self.queue.len() >= 64
                {
                    step.events
                        .push(Self::echo(&blocks, id.clone(), true, true));
                    step.events.push(AgentEvent::UserMessageUpdate {
                        id,
                        state: UserMessageState::Dropped,
                    });
                    step.events.push(AgentEvent::Error {
                        message:
                            "The agent cannot accept this message's content or its queue is full"
                                .into(),
                        fatal: false,
                        sign_in: false,
                    });
                    return step;
                }
                // An answered turn that only waits is over once a message
                // comes; so is one the agent started, which has no prompt a
                // message could join after its answer.
                if self.waiting() || (self.rest.is_some() && !self.prompt_open()) {
                    self.finish_rested(&mut step);
                }
                if !after_turn && self.can_join() {
                    self.join(Queued::new(id, blocks), &mut step);
                } else if !after_turn && self.can_steer_blocks(&blocks) {
                    step.events
                        .push(Self::echo(&blocks, id.clone(), true, false));
                    self.send_steer(Queued::new(id, blocks), false, &mut step);
                } else if self.busy() || !self.queue.is_empty() {
                    step.events
                        .push(Self::echo(&blocks, id.clone(), true, true));
                    self.queue.push_back(Queued::new(id, blocks));
                    // Behind what was queued before it, when the run ahead of
                    // both has just answered.
                    self.resume(&mut step);
                } else {
                    self.start(Queued::new(id, blocks), false, &mut step);
                }
            }
            AgentCommand::SendIfRunning { id, blocks } => {
                if self.can_join() {
                    self.join(Queued::new(id, blocks), &mut step);
                } else if self.can_steer_blocks(&blocks) && self.pending.len() < MAX_PENDING {
                    step.events
                        .push(Self::echo(&blocks, id.clone(), true, false));
                    self.send_steer(Queued::new(id, blocks), true, &mut step);
                } else {
                    step.events.push(AgentEvent::UserMessageUpdate {
                        id,
                        state: UserMessageState::Dropped,
                    })
                }
            }
            AgentCommand::CancelQueued { id } => {
                let mut found = false;
                if let Some(index) = self.queue.iter().position(|q| q.id == id) {
                    let mut item = self.queue.remove(index).unwrap();
                    // Withdrawing the head of a Send now batch leaves the
                    // rest of it in place, still first.
                    if !item.joined.is_empty() {
                        let (next, blocks) = item.joined.remove(0);
                        item.id = next;
                        item.blocks = blocks;
                        self.queue.insert(index, item);
                    }
                    found = true;
                } else if let Some(item) = self
                    .queue
                    .iter_mut()
                    .find(|q| q.joined.iter().any(|(j, _)| *j == id))
                {
                    item.joined.retain(|(j, _)| *j != id);
                    found = true;
                }
                if found {
                    step.events.push(AgentEvent::UserMessageUpdate {
                        id,
                        state: UserMessageState::Cancelled,
                    });
                }
            }
            // ACP has no input mid-turn, so every waiting message waits for
            // the turn's end. Send now ends it, and they all go at once as
            // one prompt in the order sent — the pressed one's place in that
            // order is unchanged — rather than one turn each.
            AgentCommand::SendNow { id } => {
                if self
                    .queue
                    .iter()
                    .any(|q| q.id == id || q.joined.iter().any(|(j, _)| *j == id))
                {
                    let mut waiting = std::mem::take(&mut self.queue).into_iter();
                    let mut head = waiting.next().expect("the queue holds the pressed message");
                    for item in waiting {
                        head.joined.push((item.id, item.blocks));
                        head.joined.extend(item.joined);
                    }
                    self.queue.push_back(head);
                    self.cancel(&mut step);
                }
            }
            AgentCommand::Interrupt => self.cancel(&mut step),
            AgentCommand::Permission {
                request_id,
                option_id,
                ..
            } => {
                // The session option is answerable only on an ask that
                // carries it (the agent's own options never use its id).
                if self.asks.get(&request_id).is_some_and(|a| {
                    a.options.iter().any(|o| o.id == option_id)
                        && (option_id != SESSION_ALLOW_OPTION || a.session_allow.is_some())
                }) {
                    let ask = self.asks.remove(&request_id).unwrap();
                    let mut wire_option = option_id.as_str();
                    if option_id == SESSION_ALLOW_OPTION {
                        let (server, tool, allow_once) =
                            ask.session_allow.as_ref().expect("checked above");
                        if self.session_allowed.len() < MAX_SESSION_ALLOWED {
                            self.session_allowed.insert((server.clone(), tool.clone()));
                            self.grants.add(json!({ "server": server, "tool": tool }));
                        }
                        wire_option = allow_once;
                        // Cards already open for the same tool are covered
                        // by the same consent.
                        let covered: Vec<String> = self
                            .asks
                            .iter()
                            .filter(|(_, a)| {
                                a.session_allow
                                    .as_ref()
                                    .is_some_and(|(s, t, _)| s == server && t == tool)
                            })
                            .map(|(id, _)| id.clone())
                            .collect();
                        for id in covered {
                            let other = self.asks.remove(&id).unwrap();
                            let (_, _, once) = other.session_allow.unwrap();
                            step.outbound.push(json!({"jsonrpc":"2.0","id":other.wire_id,"result":{"outcome":{"outcome":"selected","optionId":once}}}));
                            step.events.push(AgentEvent::PermissionResolved {
                                request_id: id,
                                option_id: once,
                            });
                        }
                    }
                    step.outbound.push(json!({"jsonrpc":"2.0","id":ask.wire_id,"result":{"outcome":{"outcome":"selected","optionId":wire_option}}}));
                    step.events.push(AgentEvent::PermissionResolved {
                        request_id,
                        option_id,
                    });
                }
            }
            AgentCommand::Answer {
                request_id,
                answers,
            } => self.answer(request_id, answers, &mut step),
            AgentCommand::Elicitation {
                request_id,
                action,
                content,
            } => {
                let Some((_, form)) = self.forms.get(&request_id) else {
                    step.events.push(AgentEvent::ElicitationResolved {
                        request_id,
                        action: "expired".into(),
                    });
                    return step;
                };
                if let Err(error) = form.validate(action, &content) {
                    step.events.push(AgentEvent::Notice {
                        text: format!("Form not sent: {error}"),
                    });
                    return step;
                }
                let (wire_id, _) = self.forms.remove(&request_id).unwrap();
                let mut result = json!({"action": action});
                if action == crate::elicitation::ElicitationAction::Accept {
                    result["content"] = content;
                }
                step.outbound
                    .push(json!({"jsonrpc":"2.0","id":wire_id,"result":result}));
                step.events.push(AgentEvent::ElicitationResolved {
                    request_id,
                    action: action.as_str().into(),
                });
            }
            AgentCommand::SetModel { model_id } => {
                self.config_command("model", &model_id, &mut step)
            }
            AgentCommand::SetMode { mode_id } => self.config_command("mode", &mode_id, &mut step),
            AgentCommand::SetEffort { effort_id } => {
                self.config_command("thought_level", &effort_id, &mut step)
            }
            _ => step.events.push(AgentEvent::Notice {
                text: "This agent does not support that chat control".into(),
            }),
        }
        step
    }
    fn on_frame(&mut self, frame: &Value) -> DriverStep {
        let mut step = DriverStep::default();
        if frame.get("method").is_none() {
            let wire_id = frame["id"].as_u64();
            let Some(pending) = wire_id.and_then(|id| self.pending.remove(&id)) else {
                return step;
            };
            let error = frame.get("error").map(|e| text(&e["message"]));
            let model_answered = pending.changes_model();
            match pending {
                // The turn's prompt answers `end_turn` the moment a steer
                // reaches the agent (`agy acp`, Pass 62 / Pass 73); promote the
                // steer's request to the turn's active `Pending::Prompt` so
                // subsequent mid-turn steers can chain the exact same way.
                Pending::Prompt(turn_id)
                    if error.is_none()
                        && frame["result"]["stopReason"] == "end_turn"
                        && self.turn.as_ref() == Some(&turn_id)
                        && self.steer.as_ref().is_some_and(|s| !s.interject) =>
                {
                    self.flush_into(&mut step);
                    if let Some(steer) = self.steer.take() {
                        if let Some(slot) = self.pending.get_mut(&steer.wire_id) {
                            *slot = Pending::Prompt(turn_id);
                        }
                        Self::settle_sent(&steer.item, &mut step);
                        self.fresh_prompt();
                        // What comes next answers the message.
                        self.answered = false;
                    }
                }
                Pending::Steer(_turn_id) => {
                    if error.is_some() || frame["result"]["stopReason"] == "cancelled" {
                        self.unsteer(&mut step);
                        self.resume(&mut step);
                    } else {
                        // Answered before the turn's own prompt: taken all the same.
                        if let Some(steer) = self.steer.take() {
                            Self::settle_sent(&steer.item, &mut step);
                        }
                        self.resume(&mut step);
                    }
                }
                // Grok answers `{result: {status: "queued"}}`: taken, and
                // Grok's to deliver (it is never sent again); the read is
                // settled by a later model call. Anything else, for the
                // steer still in flight, puts it back on the queue path
                // (Pass 85).
                Pending::Interject => {
                    let result = &frame["result"];
                    let queued = error.is_none()
                        && (result["result"]["status"] == "queued" || result["status"] == "queued");
                    let ours = self
                        .steer
                        .as_ref()
                        .is_some_and(|s| s.interject && Some(s.wire_id) == wire_id);
                    if ours && !queued {
                        self.unsteer(&mut step);
                        self.resume(&mut step);
                    } else if ours {
                        // Answered after its turn ended too: Grok holds it
                        // for the next prompt, which may now go.
                        self.hold_steer(true, &mut step);
                    }
                }
                // The prompt of a turn that already ended at rest: `agy acp`
                // answers it once a new prompt arrives.
                Pending::Prompt(turn_id) if self.turn.as_ref() != Some(&turn_id) => {}
                Pending::Prompt(turn_id) => self.end_turn(turn_id, frame, error, &mut step),
                // Answered at once, mid-turn too (live 1.0.106): the answer
                // is the switch's acknowledgement. It leaves model and effort
                // as they were (live 1.0.106), so its catalog is not re-read.
                Pending::YoloResume(on, chosen) => {
                    if !self
                        .pending
                        .values()
                        .any(|p| matches!(p, Pending::YoloResume(..)))
                    {
                        self.yolo_target = None;
                    }
                    let code = frame["error"]["code"].as_i64();
                    if matches!(code, Some(-32601 | -32602)) {
                        // This Grok has no such switch: the prompt takes over.
                        self.yolo_resume = false;
                        self.yolo_target = None;
                        let target = if on { ALWAYS_APPROVE } else { "default" };
                        self.set_grok_mode(target, chosen, &mut step);
                    } else if let Some(message) = error {
                        // A failed switch, not a missing one: the state is
                        // unchanged and the next pick tries the same way.
                        step.events.push(AgentEvent::Error {
                            message: format!("Grok did not change always-approve: {message}"),
                            fatal: false,
                            sign_in: false,
                        });
                        if chosen {
                            self.changed("mode", self.grok_mode().into(), true, &mut step);
                        }
                    } else {
                        self.always_approve = on;
                        self.changed("mode", self.grok_mode().into(), chosen, &mut step);
                    }
                }
                // The command ran inside Grok when no model call was billed
                // for it; anything else was read as an ordinary message.
                Pending::AlwaysApprove(on, chosen) => {
                    let result = &frame["result"];
                    if let Some(message) = error {
                        step.events.push(AgentEvent::Error {
                            message,
                            fatal: false,
                            sign_in: false,
                        });
                    } else if result["_meta"]["totalTokens"] == 0
                        && result["stopReason"] != "cancelled"
                    {
                        self.always_approve = on;
                        self.changed("mode", self.grok_mode().into(), chosen, &mut step);
                    } else {
                        step.events.push(AgentEvent::Notice {
                            text: "Grok did not change always-approve".into(),
                        });
                    }
                    self.resume(&mut step);
                }
                // Telemetry: an older Grok without these reads just shows none.
                Pending::GrokSessionInfo | Pending::GrokBilling if error.is_some() => {}
                Pending::GrokSessionInfo => {
                    let info = &frame["result"];
                    // Live 1.0.46 nests the answer once more: `result.result`.
                    let context = if info["result"]["context"].is_object() {
                        &info["result"]["context"]
                    } else {
                        &info["context"]
                    };
                    if let Some(mut event) = context_usage(&context["used"], &context["total"]) {
                        // The threshold Grok compacts at (`autoCompactThresholdPercent`,
                        // 80 by default on 1.0.106), as tokens of this window.
                        if let AgentEvent::ContextUsage {
                            max_tokens,
                            auto_compact_at,
                            ..
                        } = &mut event
                        {
                            *auto_compact_at = context["autoCompactThresholdPercent"]
                                .as_f64()
                                .filter(|pct| *pct > 0.0 && *pct <= 100.0)
                                .map(|pct| (*max_tokens as f64 * pct / 100.0).ceil() as u64);
                        }
                        step.events.push(event);
                    }
                }
                Pending::GrokBilling => {
                    let (windows, limit_reached) = grok_billing_usage(&frame["result"]);
                    if let Some(top) = windows.first().cloned() {
                        let chip = AgentEvent::RateLimit {
                            utilization: top.utilization,
                            resets_at: top.resets_at,
                            label: Some(top.label),
                            limit_reached,
                            windows,
                        };
                        if self.rate_limit_sent.as_ref() != Some(&chip) {
                            self.rate_limit_sent = Some(chip.clone());
                            step.events.push(chip);
                        }
                    }
                }
                _ if error.is_some() => step.events.push(AgentEvent::Error {
                    message: error.unwrap(),
                    fatal: false,
                    sign_in: false,
                }),
                Pending::Config(category, value, chosen) => {
                    let before_model = self.model.clone();
                    if frame["result"]["configOptions"].is_array() {
                        self.set_config(&frame["result"]["configOptions"]);
                    }
                    let value = rows(&self.config)
                        .find(|c| c["category"] == category)
                        .map(|c| small(&c["currentValue"]))
                        .unwrap_or(value);
                    if category == "model" {
                        self.model = before_model;
                    }
                    self.changed(&category, value, chosen, &mut step);
                    step.events.extend(self.config_state(false).events);
                }
                Pending::Model(value) => self.changed("model", value, true, &mut step),
                Pending::Mode(value, chosen) => self.changed("mode", value, chosen, &mut step),
            }
            // Answered or refused, the model change is settled: the held
            // level is checked against the controls that answer left.
            if model_answered {
                if let Some((level, chosen)) = self.deferred_effort.take() {
                    let restoring = std::mem::replace(&mut self.restoring, !chosen);
                    self.config_command("thought_level", &level, &mut step);
                    self.restoring = restoring;
                }
            }
            return step;
        }
        let params = &frame["params"];
        // Grok echoes an interjection it queued (Pass 85). The echo is not
        // the read: the message is held `queued` until a model call that
        // began after it. Only our own text is ours: another client of the
        // session can interject too.
        if frame["method"] == "_x.ai/session/interjection" && frame.get("id").is_none() {
            let text = params["text"].as_str();
            if params["sessionId"] != self.native {
                return step;
            }
            // A held message whose echo is still owed takes it first: the
            // next message may carry the same text.
            if let Some(held) = self
                .grok_held
                .iter_mut()
                .find(|h| h.echo_owed && text == Some(&blocks_text(&h.item.blocks)))
            {
                held.echo_owed = false;
            } else if self
                .steer
                .as_ref()
                .is_some_and(|s| s.interject && text == Some(&blocks_text(&s.item.blocks)))
            {
                self.hold_steer(false, &mut step);
            }
            return step;
        }
        // Each Grok model call ends with `response_completed`: one that began
        // after an interjection was taken has read it.
        if frame["method"] == "_x.ai/session_notification"
            && frame.get("id").is_none()
            && params["sessionId"] == self.native
            && params["update"]["sessionUpdate"] == "response_completed"
        {
            self.grok_sampling = false;
            self.grok_read(&mut step);
            for held in &mut self.grok_held {
                held.boundary = false;
            }
            return step;
        }
        // Grok's session list reports the session's always-approve state
        // truthfully for the `session/resume` switch (not for the
        // `/always-approve` prompt, which leaves it `false`, Pass 63): with
        // nothing in flight, the report is the state.
        if frame["method"] == "_x.ai/sessions/changed" && frame.get("id").is_none() {
            let reported = rows(&params["upserted"])
                .find(|row| row["sessionId"] == self.native)
                .and_then(|row| row["yolo"].as_bool());
            if let Some(yolo) = reported.filter(|_| {
                self.yolo_resume
                    && self.grok_modes
                    && self.yolo_target.is_none()
                    && !self.switching()
            }) {
                if yolo != self.always_approve {
                    self.always_approve = yolo;
                    if self.modes.iter().any(|m| m.id == ALWAYS_APPROVE) {
                        self.changed("mode", self.grok_mode().into(), false, &mut step);
                    }
                }
            }
            return step;
        }
        if frame["method"] == "_x.ai/mcp/server_status"
            && params["sessionId"] == self.native
            && params["name"] == CHIMAERA_SERVER
            && self.mcp_auto_approve.is_some()
        {
            if params["status"] == "unavailable" && !self.mcp_unavailable {
                self.mcp_unavailable = true;
                step.events.push(AgentEvent::Notice {
                    text: "Grok Build couldn’t connect to Chimaera MCP tools.".into(),
                });
            } else if params["status"] == "ready" {
                self.mcp_unavailable = false;
            }
            return step;
        }
        if frame["method"] == "session/request_permission" && frame.get("id").is_some() {
            self.flush_into(&mut step);
            let request_id = frame["id"].to_string();
            if request_id.len() > 256 {
                step.outbound.push(json!({"jsonrpc":"2.0","id":frame["id"],"result":{"outcome":{"outcome":"cancelled"}}}));
                return step;
            }
            if let Some(question) = self.choice_question(params) {
                self.ask(request_id, frame["id"].clone(), question, &mut step);
                return step;
            }
            let mut options: Vec<_> = unique_rows(&params["options"], "optionId")
                .take(8)
                .filter_map(|o| {
                    // Chimaera's own option id is reserved.
                    if o["optionId"] == SESSION_ALLOW_OPTION {
                        return None;
                    }
                    let kind = match o["kind"].as_str()? {
                        "allow_once" => PermissionOptionKind::AllowOnce,
                        "allow_always" => PermissionOptionKind::AllowAlways,
                        "reject_once" => PermissionOptionKind::RejectOnce,
                        "reject_always" => PermissionOptionKind::RejectAlways,
                        _ => return None,
                    };
                    Some(PermissionOption {
                        id: small(&o["optionId"]),
                        // Some providers reuse TUI labels promising a feedback
                        // editor. ACP's permission response has no such field.
                        label: match kind {
                            PermissionOptionKind::RejectOnce => "Deny".into(),
                            PermissionOptionKind::RejectAlways => "Always deny".into(),
                            _ => small(&o["name"]),
                        },
                        kind,
                    })
                })
                .collect();
            let call = &params["toolCall"];
            let mut session_allow = None;
            if params["sessionId"] == self.native {
                if let Some(option) = self.pre_approved(call, &options) {
                    step.outbound.push(json!({"jsonrpc":"2.0","id":frame["id"],"result":{"outcome":{"outcome":"selected","optionId":option}}}));
                    return step;
                }
                session_allow = self.session_allow(call, &mut options);
                if let Some((server, tool, allow_once)) = &session_allow {
                    if self
                        .session_allowed
                        .contains(&(server.clone(), tool.clone()))
                    {
                        step.outbound.push(json!({"jsonrpc":"2.0","id":frame["id"],"result":{"outcome":{"outcome":"selected","optionId":allow_once}}}));
                        return step;
                    }
                }
            }
            if params["sessionId"] != self.native
                || self.asks.len() >= MAX_PENDING
                || options.is_empty()
            {
                step.outbound.push(json!({"jsonrpc":"2.0","id":frame["id"],"result":{"outcome":{"outcome":"cancelled"}}}));
            } else {
                self.asks.insert(
                    request_id.clone(),
                    Ask {
                        wire_id: frame["id"].clone(),
                        options: options.clone(),
                        session_allow,
                    },
                );
                let tool_call_id = identifier(&call["toolCallId"]);
                let mut title = small(&call["title"]);
                if let Some(row) = tool_call_id
                    .as_ref()
                    .and_then(|id| self.open_rows.get_mut(id))
                {
                    // What is being approved: an `agy acp` edit's diff rides
                    // only the request, never its row (Pass 62). The row gets
                    // it first, so the card and the row show the same change,
                    // at the status the row already shows. Antigravity only:
                    // the other agents' requests are unprobed for this.
                    if self.kind == ANTIGRAVITY.kind {
                        if !row.has_content {
                            if let Some(content) = tool_content(&call["content"], self.kind) {
                                row.has_content = true;
                                step.events.push(AgentEvent::ToolCallUpdate {
                                    id: tool_call_id.clone().unwrap_or_default(),
                                    status: row.status,
                                    content: Some(content),
                                });
                            }
                        }
                        title = row.title.clone();
                    }
                }
                step.events.push(AgentEvent::PermissionRequest {
                    request_id,
                    tool_call_id,
                    title,
                    options,
                    input_preview: cap_preview(&call["rawInput"]),
                    plan: None,
                });
            }
            return step;
        }
        // Cursor's to-do list IS its plan (PROTOCOL.md Pass 45): the agent's
        // `TodoWrite` reaches the client as `cursor/update_todos` — a request
        // on 2026.10.14 (the docs call it a notification; either is answered
        // the same) — and draws the plan card like every other level-set.
        if frame["method"] == "cursor/update_todos" {
            self.flush_into(&mut step);
            let entries = self.cursor_todos(params);
            step.events.push(AgentEvent::Plan { entries });
            if frame.get("id").is_some() {
                let todos: Vec<Value> = self
                    .todos
                    .iter()
                    .map(|(id, content, status)| json!({"id":id,"content":content,"status":status}))
                    .collect();
                step.outbound.push(json!({"jsonrpc":"2.0","id":frame["id"],"result":{"outcome":{"outcome":"accepted","todos":todos}}}));
            }
            return step;
        }
        if frame["method"] == "elicitation/create" && frame.get("id").is_some() && self.elicitation
        {
            self.flush_into(&mut step);
            self.on_elicitation(frame, &mut step);
            return step;
        }
        if frame.get("id").is_some() {
            step.outbound.push(json!({"jsonrpc":"2.0","id":frame["id"],"error":{"code":-32601,"message":"Client method not supported"}}));
            // Cursor's blocking extensions (PROTOCOL.md, ACP › Cursor) stop
            // its turn until answered; say why the agent moved on.
            let asked = match frame["method"].as_str() {
                Some("cursor/ask_question") => Some("a question"),
                Some("cursor/create_plan") => Some("plan approval"),
                _ => None,
            };
            if let Some(asked) = asked {
                self.flush_into(&mut step);
                step.events.push(AgentEvent::Notice {
                    text: format!(
                        "Cursor asked for {asked}, which chat cannot show yet, so the request was declined. Use the terminal view for turns that need questions or plan approval."
                    ),
                });
            }
            return step;
        }
        if frame["method"] != "session/update" || params["sessionId"] != self.native {
            return step;
        }
        let update = &params["update"];
        if self.kind == GROK.kind
            && matches!(
                update["sessionUpdate"].as_str(),
                Some("agent_message_chunk" | "agent_thought_chunk")
            )
        {
            // A model call is streaming; a held interjection taken before
            // it began is in its input.
            self.grok_sampling = true;
            self.grok_read(&mut step);
        }
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();
        self.track_calls(kind, update, &mut step);
        match kind {
            // The agent named the conversation (ACP `session_info_update`;
            // `agy acp` after the first prompt, Grok and Cursor too, Pass 59
            // and 65): the workbench naming chain, as codex's thread name.
            "session_info_update" => {
                if let Some(title) = update["title"]
                    .as_str()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                {
                    step.events.push(AgentEvent::SessionTitle {
                        title: truncate_label(title, 200),
                    });
                }
            }
            // ACP's own context report (`{used, size, cost?}`, stable since
            // schema 1.25.0; agy-acp 1.4.5 and `agy acp` send it).
            "usage_update" => {
                if let Some(event) = context_usage(&update["used"], &update["size"]) {
                    step.events.push(event);
                }
            }
            "agent_message_chunk" | "agent_thought_chunk" => {
                if update["content"]["type"] == "text" {
                    if update["content"]["text"]
                        .as_str()
                        .is_some_and(|s| !s.is_empty())
                    {
                        self.accept_context(&mut step);
                    }
                    if let Some(turn) = &self.turn {
                        let kind = if update["sessionUpdate"] == "agent_thought_chunk" {
                            ChunkKind::Thought
                        } else {
                            ChunkKind::Message
                        };
                        step.events.extend(self.coalescer.push(
                            turn,
                            kind,
                            &text(&update["content"]["text"]),
                        ));
                    }
                }
            }
            "tool_call" | "tool_call_update" => {
                self.accept_context(&mut step);
                self.flush_into(&mut step);
                let Some(id) = identifier(&update["toolCallId"]) else {
                    return step;
                };
                if self.on_schedule(&id, update, &mut step) {
                    return step;
                }
                let agy = self.kind == ANTIGRAVITY.kind;
                let mut status = match update["status"].as_str() {
                    Some("completed") => ToolStatus::Completed,
                    Some("failed") => ToolStatus::Failed,
                    Some("pending") => ToolStatus::Pending,
                    _ => ToolStatus::InProgress,
                };
                // A command that exited non-zero failed, as codex's rows say
                // (`exitCode != 0`). Both agy servers report `exit_code`.
                if agy
                    && status == ToolStatus::Completed
                    && ["exit_code", "exitCode"]
                        .iter()
                        .find_map(|k| update["rawOutput"][*k].as_i64())
                        .is_some_and(|code| code != 0)
                {
                    status = ToolStatus::Failed;
                }
                let ended = matches!(status, ToolStatus::Completed | ToolStatus::Failed);
                // Cursor's `tool_call_update` is where an MCP call names its
                // server and tool (`rawInput {providerIdentifier, toolName}`);
                // the permission request that follows carries only a title.
                if self.kind == CURSOR.kind {
                    let input = &update["rawInput"];
                    if let (Some(provider), Some(tool)) = (
                        identifier(&input["providerIdentifier"]),
                        identifier(&input["toolName"]),
                    ) {
                        if self.mcp_calls.len() < MAX_PENDING || self.mcp_calls.contains_key(&id) {
                            self.mcp_calls.insert(id.clone(), (provider, tool));
                        }
                    }
                    if ended {
                        self.mcp_calls.remove(&id);
                    }
                }
                if agy && update["sessionUpdate"] == "tool_call" && update["name"] == "update_steps"
                {
                    if let Some(entries) = Self::agy_update_steps(update) {
                        step.events.push(AgentEvent::Plan { entries });
                    }
                }
                if update["sessionUpdate"] == "tool_call" && self.hidden_call(update) {
                    if self.hidden_calls.len() < MAX_PENDING {
                        self.hidden_calls.insert(id);
                    }
                    return step;
                }
                if self.hidden_calls.contains(&id) {
                    if ended {
                        self.hidden_calls.remove(&id);
                    }
                    return step;
                }
                let locations = || -> Vec<String> {
                    rows(&update["locations"])
                        .take(16)
                        .filter_map(|v| path(&v["path"]))
                        .collect()
                };
                if update["sessionUpdate"] == "tool_call" {
                    let kind =
                        serde_json::from_value(update["kind"].clone()).unwrap_or(ToolKind::Other);
                    let (title, locations) = (small(&update["title"]), locations());
                    let (title, kind) = if agy {
                        self.agy_row(update, title, kind, &locations)
                    } else {
                        (title, kind)
                    };
                    // The whole command line, for the approval card and the
                    // turn-end gallery (both agy servers: `rawInput.CommandLine`).
                    let command = (agy && kind == ToolKind::Execute)
                        .then(|| update["rawInput"]["CommandLine"].as_str())
                        .flatten()
                        .map(clip_command);
                    if !ended
                        && (self.open_rows.len() < MAX_PENDING || self.open_rows.contains_key(&id))
                    {
                        self.open_rows.insert(
                            id.clone(),
                            Row {
                                title: title.clone(),
                                kind,
                                locations: locations.clone(),
                                command: command.clone(),
                                has_content: false,
                                status,
                                background: false,
                            },
                        );
                    }
                    step.events.push(AgentEvent::ToolCall {
                        id: id.clone(),
                        kind,
                        title,
                        locations,
                        status,
                        cross_turn: false,
                        command,
                    });
                    // Every Antigravity call's arguments, whole or not at all,
                    // so an opened row can show them (`toolSummary`, a file's
                    // `Description`, …). Same budget as claude's.
                    let input = &update["rawInput"];
                    if agy
                        && input.as_object().is_some_and(|o| !o.is_empty())
                        && serde_json::to_vec(input).is_ok_and(|v| v.len() <= 32 * 1024)
                    {
                        step.events.push(AgentEvent::ToolRenderData {
                            id: id.clone(),
                            name: identifier(&update["name"]),
                            input: Some(input.clone()),
                            output: None,
                        });
                    }
                } else if self.open_rows.contains_key(&id) {
                    // ACP's update replaces whichever of these it carries;
                    // the row is re-emitted (clients upsert by id, as for
                    // codex's file-change rows) only when what it shows moved.
                    let renamed_title = update["title"]
                        .as_str()
                        .filter(|t| !t.trim().is_empty())
                        .map(|_| small(&update["title"]));
                    let renamed_kind =
                        serde_json::from_value::<ToolKind>(update["kind"].clone()).ok();
                    // An empty list never erases the paths the row showed:
                    // an edit's files are what the turn says it wrote.
                    let renamed_locations = locations();
                    let row = &self.open_rows[&id];
                    let locations_now = if renamed_locations.is_empty() {
                        row.locations.clone()
                    } else {
                        renamed_locations
                    };
                    let (title, kind) = match (renamed_title, renamed_kind) {
                        (None, None) => (row.title.clone(), row.kind),
                        (title, kind) => {
                            let title = title.unwrap_or_else(|| row.title.clone());
                            let kind = kind.unwrap_or(row.kind);
                            if agy {
                                self.agy_row(update, title, kind, &locations_now)
                            } else {
                                (title, kind)
                            }
                        }
                    };
                    let row = self.open_rows.get_mut(&id).expect("checked above");
                    let moved =
                        title != row.title || kind != row.kind || locations_now != row.locations;
                    row.title = title;
                    row.kind = kind;
                    row.locations = locations_now;
                    if moved {
                        step.events.push(AgentEvent::ToolCall {
                            id: id.clone(),
                            kind: row.kind,
                            title: row.title.clone(),
                            locations: row.locations.clone(),
                            // A re-emit never finishes the row: the update
                            // below carries the terminal status.
                            status: if ended {
                                ToolStatus::InProgress
                            } else {
                                status
                            },
                            cross_turn: false,
                            command: row.command.clone(),
                        });
                    }
                }
                let content = tool_content(&update["content"], self.kind).or_else(|| {
                    ended
                        .then(|| raw_shell_output(&update["rawOutput"]))
                        .flatten()
                        .and_then(|output| match output {
                            ToolContent::Output { text, truncated } if agy => {
                                let text = agy_shell_text(&text);
                                (!text.is_empty() || truncated)
                                    .then_some(ToolContent::Output { text, truncated })
                            }
                            other => Some(other),
                        })
                });
                if ended {
                    let row = self.open_rows.remove(&id);
                    if row.is_some_and(|row| row.background) {
                        self.reported = Some(std::time::Instant::now());
                    }
                } else if let Some(row) = self.open_rows.get_mut(&id) {
                    row.has_content |= content.is_some();
                    row.status = status;
                }
                step.events.push(AgentEvent::ToolCallUpdate {
                    id,
                    status,
                    content,
                });
            }
            "available_commands_update" => {
                // Not `unique_rows`: that reads `MAX_CHOICES` (64) rows, the
                // bound for a picker's choices, and a command list is longer
                // (Cursor sends about 78). The shared catalog bound applies
                // instead; the scan itself stops after a few times that.
                let mut seen = HashSet::new();
                self.commands = crate::model::cap_slash_catalog(
                    update["availableCommands"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .take(4 * SLASH_COMMANDS_CAP)
                        .filter(|c| {
                            c["name"].as_str().is_some_and(|name| {
                                !name.is_empty()
                                    && name.len() <= 128
                                    && !name.chars().any(char::is_control)
                                    && seen.insert(name.to_owned())
                            })
                        })
                        .map(|c| SlashCommand {
                            name: small(&c["name"]),
                            description: small(&c["description"]),
                            skill_path: None,
                        }),
                );
                if self.grok_modes {
                    self.list_grok_modes(&mut step);
                    self.resume(&mut step);
                }
                if !self.grok_modes {
                    step.events.push(self.catalog());
                }
            }
            "config_option_update" => {
                let before_model = self.model.clone();
                let before_mode = self.mode.clone();
                self.set_config(&update["configOptions"]);
                if self.model != before_model {
                    if let Some(value) = self.model.clone() {
                        self.model = before_model;
                        self.changed("model", value, false, &mut step);
                    }
                }
                if self.mode != before_mode {
                    if let Some(value) = self.mode.clone() {
                        self.changed("mode", value, false, &mut step);
                    }
                }
                step.events.extend(self.config_state(false).events);
            }
            "plan" => {
                self.flush_into(&mut step);
                let entries = rows(&update["entries"])
                    .take(64)
                    .map(|e| PlanEntry {
                        content: small(&e["content"]),
                        status: match e["status"].as_str() {
                            Some("completed") => PlanStatus::Done,
                            Some("in_progress") => PlanStatus::InProgress,
                            _ => PlanStatus::Todo,
                        },
                        id: None,
                        active_form: None,
                        description: None,
                        owner: None,
                        blocked_by: Vec::new(),
                    })
                    .collect();
                step.events.push(AgentEvent::Plan { entries });
            }
            // While launched with `--dangerously-skip-permissions` /
            // `--force`, the server still reports its native mode; keep
            // Full access shown until the session relaunches without it.
            "current_mode_update" if !self.launch_bypass_active => {
                self.mode = Some(small(&update["currentModeId"]));
                step.events.push(AgentEvent::ModeChanged {
                    mode_id: self.mode.clone().unwrap(),
                    chosen: false,
                });
            }
            _ => {}
        }
        step
    }
    fn drain_pending(&mut self) -> Vec<AgentEvent> {
        let mut events: Vec<_> = self
            .asks
            .drain()
            .map(|(request_id, _)| AgentEvent::PermissionResolved {
                request_id,
                option_id: "cancelled".into(),
            })
            .collect();
        let mut step = DriverStep::default();
        self.withdraw_questions(false, &mut step);
        // An answered turn that only waited was not cut off.
        if self.waiting() {
            self.finish_rested(&mut step);
        }
        // No scheduled task outlives the process, nor comes back with
        // `session/resume` (Pass 92).
        let lost = self.schedules.jobs();
        if !lost.is_empty() {
            let named: Vec<String> = lost
                .iter()
                .take(3)
                .map(|job| format!("“{}”", truncate_label(&job.prompt, 120)))
                .collect();
            let more = match lost.len() - named.len() {
                0 => String::new(),
                n => format!(" and {n} more"),
            };
            step.events.push(AgentEvent::Notice {
                text: format!(
                    "Scheduled work ended with the agent's process: {}{more}",
                    named.join(", ")
                ),
            });
            self.schedules = Schedules::default();
            step.events.push(self.schedule_event());
        }
        events.append(&mut step.events);
        if let Some(steer) = self.steer.take() {
            self.queue.push_front(steer.item);
        }
        self.interject_wait = None;
        // Grok's held interjections die with its process unread.
        for held in self.grok_held.drain(..).rev() {
            self.queue.push_front(held.item);
        }
        self.grok_sampling = false;
        events.extend(
            self.queue
                .drain(..)
                .flat_map(|q| {
                    // A silent head never had a bubble to settle.
                    let head = (!q.silent).then_some(q.id);
                    head.into_iter()
                        .chain(q.joined.into_iter().map(|(id, _)| id))
                })
                .map(|id| AgentEvent::UserMessageUpdate {
                    id,
                    state: UserMessageState::Dropped,
                }),
        );
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn mapper() -> AcpMapper {
        AcpMapper::new("session".into(), &json!({}), &json!({}), "")
    }
    fn commands(m: &mut AcpMapper, names: &[&str]) -> DriverStep {
        let list: Vec<_> = names.iter().map(|n| json!({"name":n})).collect();
        m.on_frame(&json!({"method":"session/update","params":{"sessionId":"session","update":{"sessionUpdate":"available_commands_update","availableCommands":list}}}))
    }
    fn mode_events(step: &DriverStep) -> Vec<(String, bool)> {
        step.events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::ModeChanged { mode_id, chosen } => Some((mode_id.clone(), *chosen)),
                _ => None,
            })
            .collect()
    }
    #[test]
    fn grok_offers_always_approve_while_its_command_is_listed() {
        let mut m = mapper();
        m.offer_grok_modes(GROK.kind);
        assert!(m.modes.is_empty());
        let step = commands(&mut m, &["compact", "always-approve"]);
        assert_eq!(
            m.modes.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["default", "always-approve"]
        );
        assert_eq!(m.mode.as_deref(), Some("default"));
        assert!(step.events.iter().any(|e| matches!(e, AgentEvent::Capabilities { capabilities } if capabilities.commands.contains(&"set_mode".into()))));
        // Init carried no mode: the listing reads the current one back.
        assert_eq!(mode_events(&step), [("default".to_string(), false)]);
        // Picking the mode already current sends nothing and still reads back.
        let step = m.on_command(AgentCommand::SetMode {
            mode_id: "default".into(),
        });
        assert!(step.outbound.is_empty());
        assert_eq!(mode_events(&step), [("default".to_string(), true)]);

        let step = m.on_command(AgentCommand::SetMode {
            mode_id: "always-approve".into(),
        });
        assert_eq!(step.outbound[0]["method"], "session/prompt");
        assert_eq!(
            step.outbound[0]["params"]["prompt"][0]["text"],
            "/always-approve on"
        );
        // No turn, no user message: the switch is not conversation.
        assert!(step.events.is_empty());
        // The switch is a prompt: a send meanwhile waits behind it.
        let queued = send(&mut m, "hi");
        assert!(queued.outbound.is_empty());
        assert!(queued
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::UserMessage { queued: true, .. })));
        let acked = m.on_frame(&json!({"id":step.outbound[0]["id"],"result":{"stopReason":"end_turn","_meta":{"totalTokens":0}}}));
        assert_eq!(mode_events(&acked), [("always-approve".to_string(), true)]);
        assert_eq!(acked.outbound[0]["params"]["prompt"][0]["text"], "hi");
        assert!(m.turn.is_some());
        m.on_frame(&json!({"id":acked.outbound[0]["id"],"result":{"stopReason":"end_turn"}}));

        // Tokens were billed: Grok read the text as a message, not a command.
        let step = m.on_command(AgentCommand::SetMode {
            mode_id: "default".into(),
        });
        assert_eq!(
            step.outbound[0]["params"]["prompt"][0]["text"],
            "/always-approve off"
        );
        let acked = m.on_frame(&json!({"id":step.outbound[0]["id"],"result":{"stopReason":"end_turn","_meta":{"totalTokens":120}}}));
        assert!(mode_events(&acked).is_empty());
        assert!(m.always_approve);

        // A cancelled prompt ran nothing; an error frees the session too.
        let step = m.on_command(AgentCommand::SetMode {
            mode_id: "default".into(),
        });
        let acked = m.on_frame(&json!({"id":step.outbound[0]["id"],"result":{"stopReason":"cancelled","_meta":{"totalTokens":0}}}));
        assert!(mode_events(&acked).is_empty());
        assert!(m.always_approve);
        let step = m.on_command(AgentCommand::SetMode {
            mode_id: "default".into(),
        });
        send(&mut m, "after");
        let acked = m.on_frame(&json!({"id":step.outbound[0]["id"],"error":{"message":"nope"}}));
        assert!(acked
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::Error { .. })));
        assert_eq!(acked.outbound[0]["params"]["prompt"][0]["text"], "after");

        // The command disappears: so does the control.
        commands(&mut m, &["compact"]);
        assert!(m.modes.is_empty());
        assert!(!m.caps.commands.contains(&"set_mode".into()));
    }
    #[test]
    fn grok_always_approve_waits_for_the_turn_and_for_the_command_list() {
        let mut m = mapper();
        m.offer_grok_modes(GROK.kind);
        // A restore at the handshake precedes the command list, and is not a pick.
        m.restoring = true;
        let step = m.on_command(AgentCommand::SetMode {
            mode_id: "always-approve".into(),
        });
        m.restoring = false;
        assert!(step.outbound.is_empty());
        let step = commands(&mut m, &["always-approve"]);
        assert_eq!(
            step.outbound[0]["params"]["prompt"][0]["text"],
            "/always-approve on"
        );
        let acked =
            m.on_frame(&json!({"id":step.outbound[0]["id"],"result":{"_meta":{"totalTokens":0}}}));
        assert_eq!(mode_events(&acked), [("always-approve".to_string(), false)]);

        // Mid-turn, the switch is held until the turn's prompt returns.
        let turn = send(&mut m, "hi");
        let step = m.on_command(AgentCommand::SetMode {
            mode_id: "default".into(),
        });
        assert!(step.outbound.is_empty());
        assert!(step
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::Notice { .. })));
        // A message queued behind the turn goes out after the switch, not with it.
        send(&mut m, "next");
        let done =
            m.on_frame(&json!({"id":turn.outbound[0]["id"],"result":{"stopReason":"end_turn"}}));
        assert_eq!(done.outbound.len(), 1);
        assert_eq!(
            done.outbound[0]["params"]["prompt"][0]["text"],
            "/always-approve off"
        );
        let acked = m.on_frame(&json!({"id":done.outbound[0]["id"],"result":{"stopReason":"end_turn","_meta":{"totalTokens":0}}}));
        assert_eq!(mode_events(&acked), [("default".to_string(), true)]);
        assert_eq!(acked.outbound[0]["params"]["prompt"][0]["text"], "next");

        // A restore of the mode already current is silent: no prompt, no pick.
        let mut fresh = mapper();
        fresh.offer_grok_modes(GROK.kind);
        fresh.restoring = true;
        fresh.on_command(AgentCommand::SetMode {
            mode_id: "default".into(),
        });
        fresh.restoring = false;
        let step = commands(&mut fresh, &["always-approve"]);
        assert!(step.outbound.is_empty());
        assert_eq!(mode_events(&step), [("default".to_string(), false)]);

        // Other adapters, and a session with its own modes, are untouched.
        let mut agy = mapper();
        agy.offer_grok_modes(ANTIGRAVITY.kind);
        commands(&mut agy, &["always-approve"]);
        assert!(agy.modes.is_empty());
    }
    #[test]
    fn usage_update_is_the_context_window_for_any_agent() {
        let mut m = mapper();
        let step = m.on_frame(&json!({"method":"session/update","params":{"sessionId":"session","update":{
            "sessionUpdate":"usage_update","used":53000,"size":200000,"cost":{"amount":0.4,"currency":"USD"}}}}));
        assert!(matches!(
            &step.events[..],
            [AgentEvent::ContextUsage { total_tokens: 53000, max_tokens: 200000, percentage, auto_compact_at: None }] if (*percentage - 26.5).abs() < 0.01
        ));
        // A report without a size says nothing.
        let step = m.on_frame(
            &json!({"method":"session/update","params":{"sessionId":"session","update":{
            "sessionUpdate":"usage_update","used":53000}}}),
        );
        assert!(step.events.is_empty());
    }
    /// `agy acp` 1.5.18 (Pass 65): the prompt response carries the turn's
    /// tokens, cached reads apart from `inputTokens`.
    #[test]
    fn a_prompt_response_usage_is_the_turns_tokens() {
        let mut m = AcpMapper::new(
            "session".into(),
            &json!({}),
            &json!({}),
            ANTIGRAVITY_CLI.kind,
        );
        let turn = send(&mut m, "hi");
        let done = m.on_frame(&json!({"id":turn.outbound[0]["id"],"result":{"stopReason":"end_turn",
            "usage":{"inputTokens":15600,"outputTokens":420,"cachedReadTokens":15632,"cachedWriteTokens":0,"thoughtTokens":327,"totalTokens":31652}}}));
        assert!(
            done.events.iter().any(|e| matches!(e, AgentEvent::TurnCompleted { usage, .. }
                if usage.input_tokens == 31232 && usage.output_tokens == 420 && usage.total_tokens == 31652)),
            "{:?}",
            done.events
        );
        // A response without usage (Grok, Cursor) reports nothing.
        let turn = send(&mut m, "again");
        let done =
            m.on_frame(&json!({"id":turn.outbound[0]["id"],"result":{"stopReason":"end_turn"}}));
        assert!(done
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::TurnCompleted { usage, .. }
            if *usage == Usage::default())));
    }
    /// ACP `session_info_update {title}` names the conversation (`agy acp`
    /// after its first prompt; Grok and Cursor send it too).
    #[test]
    fn session_info_title_names_the_conversation() {
        let mut m = mapper();
        let step = m.on_frame(
            &json!({"method":"session/update","params":{"sessionId":"session","update":{
            "sessionUpdate":"session_info_update","title":"  Request To Reply Pong "}}}),
        );
        assert!(
            matches!(&step.events[..], [AgentEvent::SessionTitle { title }] if title == "Request To Reply Pong")
        );
        let step = m.on_frame(
            &json!({"method":"session/update","params":{"sessionId":"session","update":{
            "sessionUpdate":"session_info_update","title":""}}}),
        );
        assert!(step.events.is_empty());
    }
    #[test]
    fn grok_reports_its_context_and_credit_window_after_a_turn() {
        let mut m = AcpMapper::new("session".into(), &json!({}), &json!({}), GROK.kind);
        let turn = send(&mut m, "hi");
        let done =
            m.on_frame(&json!({"id":turn.outbound[0]["id"],"result":{"stopReason":"end_turn"}}));
        let asked: Vec<_> = done
            .outbound
            .iter()
            .map(|f| f["method"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(asked, ["_x.ai/session/info", "_x.ai/billing"]);
        assert_eq!(done.outbound[0]["params"]["sessionId"], "session");
        // Live 1.0.46 shapes.
        let info = m.on_frame(&json!({"id":done.outbound[0]["id"],"result":{"result":{
            "sessionId":"session","context":{"used":20721,"total":256000,"usagePct":8}}}}));
        assert!(matches!(
            &info.events[..],
            [AgentEvent::ContextUsage {
                total_tokens: 20721,
                max_tokens: 256000,
                ..
            }]
        ));
        let billing = json!({"config":{"creditUsagePercent":81.5,"currentPeriod":{
            "type":"USAGE_PERIOD_TYPE_WEEKLY","start":"2026-10-12T22:01:10+00:00","end":"2026-10-19T22:01:10+00:00"}},
            "subscription_tier":"SuperGrok Lite"});
        let step = m.on_frame(&json!({"id":done.outbound[1]["id"],"result":billing}));
        match &step.events[..] {
            [AgentEvent::RateLimit {
                utilization,
                label,
                resets_at,
                limit_reached,
                windows,
            }] => {
                assert!((utilization - 81.5).abs() < 0.01);
                assert_eq!(label.as_deref(), Some("weekly limit"));
                assert_eq!(resets_at.as_deref(), Some("2026-10-19T22:01:10+00:00"));
                assert!(!limit_reached);
                assert_eq!(windows.len(), 1);
            }
            other => panic!("expected one RateLimit, got {other:?}"),
        }
        // The next turn's unchanged read journals nothing; a refused read
        // (an older Grok) is silent.
        let turn = send(&mut m, "again");
        let done =
            m.on_frame(&json!({"id":turn.outbound[0]["id"],"result":{"stopReason":"end_turn"}}));
        let same = m.on_frame(&json!({"id":done.outbound[1]["id"],"result":billing}));
        assert!(same.events.is_empty(), "{:?}", same.events);
        let refused = m
            .on_frame(&json!({"id":done.outbound[0]["id"],"error":{"code":-32601,"message":"no"}}));
        assert!(refused.events.is_empty(), "{:?}", refused.events);
        // A read Grok never answers is not asked again until it is.
        let turn = send(&mut m, "third");
        let done =
            m.on_frame(&json!({"id":turn.outbound[0]["id"],"result":{"stopReason":"end_turn"}}));
        assert_eq!(done.outbound.len(), 2);
        let turn = send(&mut m, "fourth");
        let again =
            m.on_frame(&json!({"id":turn.outbound[0]["id"],"result":{"stopReason":"end_turn"}}));
        assert!(
            again
                .outbound
                .iter()
                .all(|f| !f["method"].as_str().unwrap_or("").starts_with("_x.ai/")),
            "{:?}",
            again.outbound
        );
    }
    #[test]
    fn other_acp_agents_ask_nothing_after_a_turn() {
        let mut m = AcpMapper::new("session".into(), &json!({}), &json!({}), ANTIGRAVITY.kind);
        let turn = send(&mut m, "hi");
        let done =
            m.on_frame(&json!({"id":turn.outbound[0]["id"],"result":{"stopReason":"end_turn"}}));
        assert!(done
            .outbound
            .iter()
            .all(|f| !f["method"].as_str().unwrap_or("").starts_with("_x.ai/")));
    }
    fn send(mapper: &mut AcpMapper, text: &str) -> DriverStep {
        mapper.on_command(AgentCommand::Send {
            blocks: vec![ContentBlock::Text { text: text.into() }],
        })
    }
    fn permission(id: Value) -> Value {
        json!({"jsonrpc":"2.0","id":id,"method":"session/request_permission","params":{
            "sessionId":"session","toolCall":{"toolCallId":"tool","title":"write file"},
            "options":[{"optionId":"yes","name":"Allow once","kind":"allow_once"},{"optionId":"no","name":"Reject","kind":"reject_once"}]
        }})
    }
    #[test]
    fn fork_is_quiet_and_context_is_sent_once_with_real_prompt() {
        let mut m = mapper();
        m.portable_context = Some("historical copper".into());
        assert!(m.pending.is_empty());
        assert!(m.tick().outbound.is_empty());
        let step = send(&mut m, "continue");
        assert_eq!(
            step.outbound[0]["params"]["prompt"][0]["text"],
            "historical copper"
        );
        assert_eq!(step.outbound[0]["params"]["prompt"][1]["text"], "continue");
        assert!(step
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::UserMessage {text, ..} if text == "continue")));
        let id = step.outbound[0]["id"].clone();
        m.on_frame(&json!({"id":id,"result":{"stopReason":"end_turn"}}));
        assert_eq!(
            send(&mut m, "again").outbound[0]["params"]["prompt"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
    /// agy keeps 192,000 bytes of a prompt's text and cuts the rest off the
    /// end (live, 2026-12-10): a long fork's copy once pushed the user's own
    /// message past the cut. Fitted, both fit, and the newest row stays.
    #[test]
    fn a_fork_copy_is_fitted_under_antigravitys_prompt_cap() {
        use crate::model::{FORK_OMISSION_ROW, FORK_TRANSCRIPT_BEGIN, FORK_TRANSCRIPT_END};
        let rows: Vec<String> = (0..300)
            .map(|n| {
                format!(
                    r#"{{"role":"user","content":"row {n} {}"}}"#,
                    "z".repeat(900)
                )
            })
            .collect();
        let context = format!(
            "frame\n{FORK_TRANSCRIPT_BEGIN}{}{FORK_TRANSCRIPT_END}",
            rows.join("\n")
        );
        assert!(context.len() > AGY_PROMPT_TEXT_CAP);
        let words = "w".repeat(20_000);
        let mut m = mapper();
        m.adopt(&ANTIGRAVITY_CLI);
        m.portable_context = Some(context.clone());
        let step = send(&mut m, &words);
        let prompt = step.outbound[0]["params"]["prompt"]
            .as_array()
            .unwrap()
            .clone();
        let sent = prompt[0]["text"].as_str().unwrap();
        assert!(sent.len() + words.len() + PROMPT_CAP_MARGIN <= AGY_PROMPT_TEXT_CAP);
        assert!(sent.contains("row 0 ") && sent.contains("row 299 "));
        assert!(sent.contains(FORK_OMISSION_ROW));
        assert_eq!(prompt[1]["text"], words);
        // The whole copy is kept for a retry; only this prompt was fitted.
        assert_eq!(m.portable_context.as_deref(), Some(context.as_str()));

        // An agent with no known cap gets the copy as it is.
        let mut grok = mapper();
        grok.adopt(&GROK);
        grok.portable_context = Some(context.clone());
        let step = send(&mut grok, "go");
        assert_eq!(step.outbound[0]["params"]["prompt"][0]["text"], context);
    }
    /// A first message too long to carry the copy goes alone, and the copy
    /// stays held for the next message instead of being marked consumed.
    #[test]
    fn a_copy_that_did_not_fit_waits_for_the_next_message() {
        use crate::model::{FORK_TRANSCRIPT_BEGIN, FORK_TRANSCRIPT_END};
        let context = format!(
            "frame\n{FORK_TRANSCRIPT_BEGIN}{}{FORK_TRANSCRIPT_END}",
            r#"{"role":"user","content":"old"}"#
        );
        let mut m = mapper();
        m.adopt(&ANTIGRAVITY_CLI);
        m.portable_context = Some(context.clone());
        let huge = "h".repeat(AGY_PROMPT_TEXT_CAP);
        let step = send(&mut m, &huge);
        let prompt = step.outbound[0]["params"]["prompt"].as_array().unwrap();
        assert_eq!(prompt.len(), 1, "the message alone");
        assert!(step
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::Notice { .. })));
        let id = step.outbound[0]["id"].clone();
        let reply = m.on_frame(&json!({"method":"session/update","params":{"sessionId":"session","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"ok"}}}}));
        assert!(!reply
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::ForkContextConsumed)));
        m.on_frame(&json!({"id":id,"result":{"stopReason":"end_turn"}}));
        let next = send(&mut m, "short");
        assert_eq!(next.outbound[0]["params"]["prompt"][0]["text"], context);
        let id = next.outbound[0]["id"].clone();
        let done = m.on_frame(&json!({"id":id,"result":{"stopReason":"end_turn"}}));
        assert!(done
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::ForkContextConsumed)));
    }
    #[test]
    fn rejected_first_prompt_keeps_context_until_provider_accepts_it() {
        let mut m = mapper();
        m.portable_context = Some("history".into());
        let first = send(&mut m, "continue");
        let rejected = m.on_frame(
            &json!({"id":first.outbound[0]["id"],"error":{"code":-32603,"message":"retry later"}}),
        );
        assert!(!rejected
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::ForkContextConsumed)));
        let retry = send(&mut m, "retry");
        assert_eq!(retry.outbound[0]["params"]["prompt"][0]["text"], "history");
        let accepted = m.on_frame(&json!({"method":"session/update","params":{"sessionId":"session","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"answer"}}}}));
        assert!(accepted
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::ForkContextConsumed)));
        m.on_frame(&json!({"id":retry.outbound[0]["id"],"error":{"message":"connection lost after answering"}}));
        assert_eq!(
            send(&mut m, "again").outbound[0]["params"]["prompt"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
    #[test]
    fn catalogs_deduplicate_provider_ids_and_tool_content_fits_journal() {
        let mut m = mapper();
        m.set_config(&json!([{"id":"model","category":"model","type":"select","currentValue":"a","options":[{"value":"a","name":"A"},{"value":"a","name":"duplicate"},{"value":"","name":"invalid"}]}]));
        assert_eq!(m.models.len(), 1);
        assert!(
            !m.caps.custom_model,
            "catalog selection does not grant arbitrary model IDs"
        );
        let step = m.on_frame(&json!({"method":"session/update","params":{"sessionId":"session","update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"help"},{"name":"help"},{"name":""}]}}}));
        assert_eq!(m.commands.len(), 1);
        assert!(serde_json::to_vec(&step.events[0]).unwrap().len() < 256 * 1024);
        // A command list is not a 64-row picker: Cursor's ~78 commands all
        // arrive, and a longer list stops at the shared catalog bound.
        let listed = |n: usize| -> Vec<Value> {
            (0..n)
                .map(|i| json!({"name": format!("command-{i}"), "description": "does a thing"}))
                .collect()
        };
        let update = |list: Vec<Value>| json!({"method":"session/update","params":{"sessionId":"session","update":{"sessionUpdate":"available_commands_update","availableCommands":list}}});
        m.on_frame(&update(listed(78)));
        assert_eq!(m.commands.len(), 78);
        assert_eq!(m.commands[77].name, "command-77");
        let step = m.on_frame(&update(listed(5000)));
        assert_eq!(m.commands.len(), crate::model::SLASH_COMMANDS_CAP);
        for event in &step.events {
            assert!(serde_json::to_vec(event).unwrap().len() < 256 * 1024);
        }
        let hostile = "\0".repeat(64 * 1024);
        let content =
            vec![json!({"type":"diff","path":"file","oldText":hostile,"newText":hostile}); 64];
        let step = m.on_frame(&json!({"method":"session/update","params":{"sessionId":"session","update":{"sessionUpdate":"tool_call_update","toolCallId":"tool","content":content}}}));
        for event in step.events {
            assert!(serde_json::to_vec(&event).unwrap().len() < 256 * 1024);
        }
    }
    #[test]
    fn permission_preserves_wire_identity_and_only_offered_choices() {
        let mut m = mapper();
        let step = m.on_frame(&permission(json!(17)));
        let AgentEvent::PermissionRequest { request_id, .. } = &step.events[0] else {
            panic!()
        };
        let id = request_id.clone();
        let cmd = |option: &str| AgentCommand::Permission {
            request_id: id.clone(),
            option_id: option.into(),
            feedback: None,
            destination: None,
        };
        assert!(m.on_command(cmd("invented")).outbound.is_empty());
        let answer = m.on_command(cmd("no"));
        assert_eq!(answer.outbound[0]["id"], 17);
        assert_eq!(answer.outbound[0]["result"]["outcome"]["optionId"], "no");
        assert!(m.on_command(cmd("yes")).outbound.is_empty());
    }
    #[test]
    fn cancel_resolves_asks_and_waits_for_provider_before_next_prompt() {
        let mut m = mapper();
        let first = send(&mut m, "first");
        m.on_frame(&permission(json!("ask")));
        send(&mut m, "queued");
        let step = m.on_command(AgentCommand::Interrupt);
        assert_eq!(
            step.outbound[0]["result"]["outcome"]["outcome"],
            "cancelled"
        );
        assert!(!step
            .outbound
            .iter()
            .any(|v| v["method"] == "session/prompt"));
        let ended =
            m.on_frame(&json!({"id":first.outbound[0]["id"],"result":{"stopReason":"cancelled"}}));
        assert!(ended.events.iter().any(|e| matches!(
            e,
            AgentEvent::TurnAborted {
                interrupted: true,
                ..
            }
        )));
        assert_eq!(ended.outbound[0]["params"]["prompt"][0]["text"], "queued");
    }
    #[test]
    fn send_now_sends_every_waiting_message_as_one_prompt() {
        let mut m = mapper();
        let first = send(&mut m, "first");
        let ids: Vec<String> = ["second", "third", "fourth"]
            .iter()
            .map(|text| {
                let step = send(&mut m, text);
                let AgentEvent::UserMessage { id: Some(id), .. } = &step.events[0] else {
                    panic!()
                };
                id.clone()
            })
            .collect();
        assert!(m
            .on_command(AgentCommand::SendNow { id: "stale".into() })
            .outbound
            .is_empty());
        // Pressed on the last one: all three still go, in the order sent.
        m.on_command(AgentCommand::SendNow { id: ids[2].clone() });
        // Withdrawing one of the batch before it goes leaves the others.
        let step = m.on_command(AgentCommand::CancelQueued { id: ids[1].clone() });
        assert!(step.events.iter().any(|e| matches!(
            e,
            AgentEvent::UserMessageUpdate { id, state: UserMessageState::Cancelled } if *id == ids[1]
        )));
        let ended =
            m.on_frame(&json!({"id":first.outbound[0]["id"],"result":{"stopReason":"cancelled"}}));
        let prompt = &ended.outbound[0]["params"]["prompt"];
        assert_eq!(prompt[0]["text"], "second");
        assert_eq!(prompt[1]["text"], "fourth");
        assert_eq!(prompt.as_array().unwrap().len(), 2);
        let sent: Vec<&String> = ended
            .events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::UserMessageUpdate {
                    id,
                    state: UserMessageState::Sent,
                } => Some(id),
                _ => None,
            })
            .collect();
        assert_eq!(sent, vec![&ids[0], &ids[2]]);
        assert!(m.queue.is_empty());
    }
    #[test]
    fn config_uses_provider_readback_and_removes_disappeared_controls() {
        let mut m = mapper();
        m.set_config(&json!([{"id":"model","type":"select","category":"model","currentValue":"a","options":[{"value":"a","name":"A"},{"value":"b","name":"B"}]},
            {"id":"effort","type":"select","category":"thought_level","currentValue":"high","options":[{"value":"high","name":"high"}]}]));
        let cmd = m.on_command(AgentCommand::SetModel {
            model_id: "b".into(),
        });
        let step=m.on_frame(&json!({"id":cmd.outbound[0]["id"],"result":{"configOptions":[{"id":"model","type":"select","category":"model","currentValue":"a","options":[{"value":"a","name":"A"}]}]}}));
        assert!(step
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::ModelSwitched {to,..} if to=="a")));
        assert!(!m.caps.commands.contains(&"set_effort".into()));
        assert!(m.models[0].efforts.is_empty());
    }
    #[test]
    fn teardown_drops_queue_and_resolves_pending_permission() {
        let mut m = mapper();
        send(&mut m, "first");
        send(&mut m, "second");
        m.on_frame(&permission(json!(1)));
        let events = m.drain_pending();
        assert!(events.iter().any(|e| matches!(
            e,
            AgentEvent::UserMessageUpdate {
                state: UserMessageState::Dropped,
                ..
            }
        )));
        assert!(events
            .iter()
            .any(|e| matches!(e, AgentEvent::PermissionResolved { .. })));
        assert!(m.drain_pending().is_empty());
    }
    #[test]
    fn capabilities_do_not_invent_controls_or_accept_foreign_sessions() {
        let mut m = mapper();
        assert!(!m.caps.image_input);
        assert!(!m.caps.commands.contains(&"set_model".into()));
        let mut frame = permission(json!(1));
        frame["params"]["sessionId"] = json!("foreign");
        let step = m.on_frame(&frame);
        assert!(step.events.is_empty());
        assert_eq!(
            step.outbound[0]["result"]["outcome"]["outcome"],
            "cancelled"
        );
    }

    /// Shapes probed from `cursor-agent acp` 2026.10.14-941492e while signed
    /// out (PROTOCOL.md, ACP › Cursor); its documented modes are agent,
    /// plan and ask. Nothing beyond what the session advertises is offered.
    #[test]
    fn cursor_offers_only_what_its_session_advertises() {
        let init = json!({"protocolVersion":1,"agentCapabilities":{"loadSession":true,"promptCapabilities":{"image":true,"audio":false,"embeddedContext":false},"sessionCapabilities":{"list":{}}},"authMethods":[{"id":"cursor_login"}]});
        let session = json!({"sessionId":"session","modes":{"currentModeId":"agent","availableModes":[{"id":"agent","name":"Agent"},{"id":"plan","name":"Plan"},{"id":"ask","name":"Ask"}]}});
        let mut m = AcpMapper::new("session".into(), &init, &session, CURSOR.kind);
        m.offer_grok_modes(CURSOR.kind);
        assert!(!m.grok_modes);
        assert!(m.caps.image_input);
        assert!(m.caps.commands.contains(&"set_mode".into()));
        assert!(!m.caps.commands.contains(&"set_model".into()));
        assert!(!m.caps.custom_model);
        let ids: Vec<_> = m.modes.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["agent", "plan", "ask"]);
        let step = m.on_command(AgentCommand::SetMode {
            mode_id: "plan".into(),
        });
        assert_eq!(step.outbound[0]["method"], "session/set_mode");
        let step = m.on_command(AgentCommand::SetMode {
            mode_id: "yolo".into(),
        });
        assert!(step.outbound.is_empty());
    }

    #[test]
    fn cursor_blocking_extensions_are_refused_with_a_visible_reason() {
        let mut m = mapper();
        let step = m.on_frame(&json!({"jsonrpc":"2.0","id":7,"method":"cursor/ask_question","params":{"toolCallId":"t","title":"Pick","questions":[]}}));
        assert_eq!(step.outbound[0]["error"]["code"], -32601);
        assert!(step
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::Notice { text }
                if text.contains("was declined") && text.contains("terminal view"))));
        let step =
            m.on_frame(&json!({"jsonrpc":"2.0","id":8,"method":"fs/read_text_file","params":{}}));
        assert_eq!(step.outbound[0]["error"]["code"], -32601);
        assert!(step.events.is_empty());
    }

    #[test]
    fn only_a_signed_out_answer_becomes_the_sign_in_hint() {
        let failure = |error: Value| RpcError {
            message: cap_output(error["message"].as_str().unwrap_or("ACP request failed")).0,
            error,
        };
        let hint = CURSOR.sign_in_hint();
        assert!(
            crate::model::sign_in_failure(&hint),
            "the hint is itself a cue"
        );
        // The probed signed-out answers.
        for error in [
            json!({"code":-32000,"message":"Authentication required","data":{"message":"Authentication required. Please run 'agent login' first"}}),
            json!({"code":-32602,"message":"Invalid params","data":{"message":"Failed to open browser for login. Please visit: https://cursor.com/loginDeepControl?challenge=x"}}),
        ] {
            assert_eq!(CURSOR.authenticate_error(failure(error.clone())), hint);
            // Other agents never borrow Cursor's advice.
            assert_ne!(GROK.authenticate_error(failure(error)), hint);
        }
        // A crash, a transport failure or an unrelated error keeps its own words.
        assert_eq!(
            CURSOR.authenticate_error(transport("ACP exited during initialization")),
            "ACP exited during initialization"
        );
        assert_eq!(
            CURSOR.authenticate_error(failure(
                json!({"code":-32603,"message":"Internal error: ECONNRESET"})
            )),
            "Internal error: ECONNRESET"
        );
        assert_eq!(
            CURSOR.authenticate_error(failure(
                json!({"code":-32602,"message":"Invalid params","data":{"message":"methodId must be a string"}})
            )),
            "Invalid params"
        );
        assert_eq!(Driver::executable(&CURSOR), "cursor-agent");
        assert_eq!(Driver::executable(&GROK), "grok");
    }

    fn consent(tools: Option<&[&str]>) -> crate::driver::McpAutoApprove {
        crate::driver::McpAutoApprove {
            server: "chimaera".into(),
            tools: tools.map(|t| t.iter().map(|s| s.to_string()).collect()),
        }
    }
    fn update(update: Value) -> Value {
        json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"session","update":update}})
    }
    fn ask(id: u64, tool_call: Value, options: Value) -> Value {
        json!({"jsonrpc":"2.0","id":id,"method":"session/request_permission","params":{"sessionId":"session","toolCall":tool_call,"options":options}})
    }
    fn selected(step: &DriverStep, id: u64, option: &str) -> bool {
        step.events.is_empty()
            && step.outbound.len() == 1
            && step.outbound[0]["id"] == id
            && step.outbound[0]["result"]["outcome"]
                == json!({"outcome":"selected","optionId":option})
    }
    /// One reply selecting `option` for ask `id`, whatever events ride it.
    fn selected_with(step: &DriverStep, id: u64, option: &str) -> bool {
        step.outbound.len() == 1
            && step.outbound[0]["id"] == id
            && step.outbound[0]["result"]["outcome"]
                == json!({"outcome":"selected","optionId":option})
    }
    fn surfaced(step: &DriverStep) -> bool {
        step.outbound.is_empty()
            && matches!(
                step.events.as_slice(),
                [AgentEvent::PermissionRequest { .. }]
            )
    }

    /// The embedder's consent, answered in each agent's live-captured shape
    /// (PROTOCOL.md Pass 45): a listed chimaera tool runs with no
    /// PermissionRequest, answered with the offered allow_once (never
    /// allow_always); an unlisted tool, another server, a reworded title
    /// and an ordinary tool call still surface; without a consent nothing
    /// is answered.
    #[test]
    fn antigravity_pre_approval_reads_the_mcp_meta_and_the_title() {
        let mut m = mapper();
        m.kind = ANTIGRAVITY.kind;
        m.mcp_auto_approve = Some(consent(Some(&["notify", "open_browser"])));
        // agy-acp 1.2.1, captured 2026-10-15.
        let options = json!([{"optionId":"allow_always","name":"Allow Always","kind":"allow_always"},{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"deny","name":"Deny","kind":"reject_once"}]);
        let call = |title: &str, server: &str, tool: &str| {
            json!({"toolCallId":"cab0087fdc5748f3b428d0cc480cd5a7","kind":"other","status":"pending","title":title,"content":[],
                "rawInput":{"arguments":{"text":"hello from probe"},"text":"hello from probe"},
                "_meta":{"mcp":{"tool":tool,"server":server},"is_mcp_tool_call":true}})
        };
        let step = m.on_frame(&ask(
            0,
            call("chimaera_notify", "chimaera", "notify"),
            options.clone(),
        ));
        assert!(selected(&step, 0, "allow"), "{:?}", step.events);
        assert!(m.asks.is_empty());
        assert!(surfaced(&m.on_frame(&ask(
            1,
            call("chimaera_list_terminals", "chimaera", "list_terminals"),
            options.clone()
        ))));
        // Another server's tool of a listed name.
        assert!(surfaced(&m.on_frame(&ask(
            2,
            call("other_notify", "other", "notify"),
            options.clone()
        ))));
        // The structured fields say notify but the title doesn't: no match.
        assert!(surfaced(&m.on_frame(&ask(
            3,
            call("chimaera_list_terminals", "chimaera", "notify"),
            options.clone()
        ))));
        // A shell command is never an MCP call.
        assert!(surfaced(&m.on_frame(&ask(
            4,
            json!({"toolCallId":"t","kind":"execute","title":"ls","rawInput":{"command":"ls"}}),
            options.clone()
        ))));
        // Whole-server consent: the structured server match alone.
        m.mcp_auto_approve = Some(consent(None));
        let step = m.on_frame(&ask(
            5,
            call("chimaera_list_terminals", "chimaera", "list_terminals"),
            options.clone(),
        ));
        assert!(selected(&step, 5, "allow"));
        assert!(surfaced(&m.on_frame(&ask(
            6,
            call("other_notify", "other", "notify"),
            options.clone()
        ))));
        // No allow_once offered: surface rather than pick a standing grant.
        let only_always = json!([{"optionId":"allow_always","name":"Allow Always","kind":"allow_always"},{"optionId":"deny","name":"Deny","kind":"reject_once"}]);
        assert!(surfaced(&m.on_frame(&ask(
            7,
            call("chimaera_notify", "chimaera", "notify"),
            only_always
        ))));
        // No consent at all.
        m.mcp_auto_approve = None;
        assert!(surfaced(&m.on_frame(&ask(
            8,
            call("chimaera_notify", "chimaera", "notify"),
            options
        ))));
    }

    #[test]
    fn grok_pre_approval_reads_the_use_tool_input_and_the_title() {
        let mut m = mapper();
        m.kind = GROK.kind;
        m.mcp_auto_approve = Some(consent(Some(&["notify"])));
        // grok 1.0.46, captured 2026-10-15.
        let options = json!([{"optionId":"always-allow","name":"always allow","kind":"allow_always"},{"optionId":"allow-once","name":"allow once","kind":"allow_once"},{"optionId":"reject-once","name":"reject once","kind":"reject_once"}]);
        let call = |title: &str, name: &str| {
            json!({"toolCallId":"call-a49db86c-3bb4-445f-887b-27c3370ef139-1","kind":"other","title":title,
                "rawInput":{"variant":"UseTool","tool_name":name,"tool_input":{"text":"hello from probe"}},
                "_meta":{"x.ai/tool":{"version":1,"name":"use_tool","kind":"use_tool","namespace":"grok_build","label":"Use Tool","read_only":false}}})
        };
        let step = m.on_frame(&ask(
            0,
            call("chimaera__notify", "chimaera__notify"),
            options.clone(),
        ));
        assert!(selected(&step, 0, "allow-once"), "{:?}", step.events);
        assert!(surfaced(&m.on_frame(&ask(
            1,
            call("chimaera__list_terminals", "chimaera__list_terminals"),
            options.clone()
        ))));
        assert!(surfaced(&m.on_frame(&ask(
            2,
            call("other__notify", "other__notify"),
            options.clone()
        ))));
        // A title that disagrees with the structured name.
        assert!(surfaced(&m.on_frame(&ask(
            3,
            call("chimaera__notify", "chimaera__list_terminals"),
            options.clone()
        ))));
        // Grok's own plan tool is not a use_tool frame.
        assert!(surfaced(&m.on_frame(&ask(
            4,
            json!({"toolCallId":"t","title":"chimaera__notify","rawInput":{"variant":"UseTool","tool_name":"chimaera__notify"},"_meta":{"x.ai/tool":{"kind":"plan"}}}),
            options.clone()
        ))));
        // Whole-server consent still needs the structured server.
        m.mcp_auto_approve = Some(consent(None));
        assert!(selected(
            &m.on_frame(&ask(
                5,
                call("chimaera__list_terminals", "chimaera__list_terminals"),
                options.clone()
            )),
            5,
            "allow-once"
        ));
        assert!(surfaced(&m.on_frame(&ask(
            6,
            call("other__notify", "other__notify"),
            options
        ))));
    }

    #[test]
    fn cursor_pre_approval_needs_the_preceding_update_and_the_title_to_agree() {
        let mut m = mapper();
        m.kind = CURSOR.kind;
        m.mcp_auto_approve = Some(consent(Some(&["notify"])));
        // cursor-agent 2026.10.14-941492e, captured 2026-10-15: the id
        // carries a newline; the request's toolCall has no rawInput.
        let id = "call-dff99f2e-b536-4ea5-82b2-409a16e88c4c-1\nfc_77bc5181-0275-9386-833a-574b551b67aa_0";
        let options = json!([{"optionId":"allow-once","name":"Allow once","kind":"allow_once"},{"optionId":"allow-always","name":"Allow always","kind":"allow_always"},{"optionId":"reject-once","name":"Reject","kind":"reject_once"}]);
        let named = |id: &str, provider: &str, tool: &str| {
            update(
                json!({"sessionUpdate":"tool_call_update","toolCallId":id,"title":format!("{provider}: {tool}"),
                "rawInput":{"providerIdentifier":provider,"toolName":tool,"args":{"text":"hello from probe"}}}),
            )
        };
        let request = |n: u64, id: &str, title: &str| {
            ask(
                n,
                json!({"toolCallId":id,"title":title,"kind":"other","status":"pending",
                "content":[{"type":"content","content":{"type":"text","text":"```json\n{\n  \"text\": \"hello from probe\"\n}\n```"}}]}),
                options.clone(),
            )
        };
        // The row opens as "MCP: tool", then the update names the call.
        m.on_frame(&update(json!({"sessionUpdate":"tool_call","toolCallId":id,"title":"MCP: tool","kind":"other","status":"pending","rawInput":{}})));
        m.on_frame(&named(id, "chimaera", "notify"));
        let step = m.on_frame(&request(0, id, "chimaera-notify: notify"));
        assert!(selected(&step, 0, "allow-once"), "{:?}", step.events);
        // The same id, completed: a later request for it surfaces.
        m.on_frame(&update(json!({"sessionUpdate":"tool_call_update","toolCallId":id,"status":"completed","rawOutput":{"success":true}})));
        assert!(surfaced(&m.on_frame(&request(
            1,
            id,
            "chimaera-notify: notify"
        ))));
        // A title alone never matches: no update named the call.
        assert!(surfaced(&m.on_frame(&request(
            2,
            "call-x",
            "chimaera-notify: notify"
        ))));
        // The update and the title disagree.
        m.on_frame(&named("call-y", "chimaera", "list_terminals"));
        assert!(surfaced(&m.on_frame(&request(
            3,
            "call-y",
            "chimaera-notify: notify"
        ))));
        // Unlisted, and another provider's tool of the listed name.
        m.on_frame(&named("call-z", "chimaera", "list_terminals"));
        assert!(surfaced(&m.on_frame(&request(
            4,
            "call-z",
            "chimaera-list_terminals: list_terminals"
        ))));
        m.on_frame(&named("call-w", "other", "notify"));
        assert!(surfaced(&m.on_frame(&request(
            5,
            "call-w",
            "other-notify: notify"
        ))));
        // A turn's end forgets what it named.
        m.on_frame(&named("call-v", "chimaera", "notify"));
        let prompt = send(&mut m, "go");
        m.on_frame(&json!({"id":prompt.outbound[0]["id"],"result":{"stopReason":"end_turn"}}));
        assert!(m.mcp_calls.is_empty());
        assert!(surfaced(&m.on_frame(&request(
            6,
            "call-v",
            "chimaera-notify: notify"
        ))));
    }

    /// Cursor and Grok name an MCP call only on the `tool_call_update`
    /// after the row opens (PROTOCOL.md Pass 45): the row is re-emitted
    /// under the new title, once per change, and never finished by it.
    #[test]
    fn a_renaming_update_retitles_the_row() {
        let rows = |step: &DriverStep| -> Vec<(String, ToolKind, ToolStatus)> {
            step.events
                .iter()
                .filter_map(|e| match e {
                    AgentEvent::ToolCall {
                        title,
                        kind,
                        status,
                        ..
                    } => Some((title.clone(), *kind, *status)),
                    _ => None,
                })
                .collect()
        };
        // cursor-agent 2026.10.14-941492e, captured 2026-10-15.
        let mut m = mapper();
        m.kind = CURSOR.kind;
        let id = "call-dff99f2e-b536-4ea5-82b2-409a16e88c4c-1\nfc_77bc5181-0275-9386-833a-574b551b67aa_0";
        let opened = m.on_frame(&update(json!({"sessionUpdate":"tool_call","toolCallId":id,"title":"MCP: tool","kind":"other","status":"pending","rawInput":{}})));
        assert_eq!(
            rows(&opened),
            [("MCP: tool".into(), ToolKind::Other, ToolStatus::Pending)]
        );
        let named = m.on_frame(&update(json!({"sessionUpdate":"tool_call_update","toolCallId":id,"title":"chimaera: notify",
            "rawInput":{"providerIdentifier":"chimaera","toolName":"notify","args":{"text":"hello from probe"}}})));
        assert_eq!(
            rows(&named),
            [(
                "chimaera: notify".into(),
                ToolKind::Other,
                ToolStatus::InProgress
            )]
        );
        assert!(
            matches!(named.events.last(), Some(AgentEvent::ToolCallUpdate { id: i, .. }) if i == id)
        );
        // The same title again, a status-only update, or an empty location
        // list: no re-emit.
        let again = m.on_frame(&update(
            json!({"sessionUpdate":"tool_call_update","toolCallId":id,
            "title":"chimaera: notify","locations":[]}),
        ));
        assert!(rows(&again).is_empty());
        let done = m.on_frame(&update(json!({"sessionUpdate":"tool_call_update","toolCallId":id,"status":"completed","rawOutput":{"success":true}})));
        assert!(rows(&done).is_empty() && m.open_rows.is_empty());

        // grok 1.0.46: opens as its `use_tool` tool, renamed (kind and
        // all) by the update; a rename landing with the completion re-emits
        // in progress and the update finishes it. Titles stay capped.
        let mut m = mapper();
        m.kind = GROK.kind;
        let id = "call-a49db86c-3bb4-445f-887b-27c3370ef139-1";
        m.on_frame(&update(json!({"sessionUpdate":"tool_call","toolCallId":id,"title":"use_tool","kind":"other","status":"pending",
            "rawInput":{"tool_name":"chimaera__notify","tool_input":{"text":"hello from probe"}},
            "_meta":{"x.ai/tool":{"version":1,"name":"use_tool","kind":"use_tool","namespace":"grok_build","label":"Use Tool","read_only":false}}})));
        let named = m.on_frame(&update(json!({"sessionUpdate":"tool_call_update","toolCallId":id,"title":"chimaera__notify","kind":"other","status":"in_progress"})));
        assert_eq!(
            rows(&named),
            [(
                "chimaera__notify".into(),
                ToolKind::Other,
                ToolStatus::InProgress
            )]
        );
        let long = "x".repeat(400);
        let done = m.on_frame(&update(json!({"sessionUpdate":"tool_call_update","toolCallId":id,"title":long,"kind":"fetch","status":"completed"})));
        let renamed = rows(&done);
        assert_eq!(renamed.len(), 1);
        assert!(renamed[0].0.len() < 200 && renamed[0].1 == ToolKind::Fetch);
        assert_eq!(renamed[0].2, ToolStatus::InProgress);
        assert!(matches!(
            done.events.last(),
            Some(AgentEvent::ToolCallUpdate {
                status: ToolStatus::Completed,
                ..
            })
        ));
        // An unknown call, or one whose row ended, is never conjured.
        let stray = m.on_frame(&update(
            json!({"sessionUpdate":"tool_call_update","toolCallId":id,"title":"late"}),
        ));
        assert!(rows(&stray).is_empty());
        // A turn's end forgets the open rows.
        m.on_frame(&update(json!({"sessionUpdate":"tool_call","toolCallId":"open","title":"search_tool","kind":"other","status":"pending"})));
        assert_eq!(m.open_rows.len(), 1);
        let prompt = send(&mut m, "go");
        m.on_frame(&json!({"id":prompt.outbound[0]["id"],"result":{"stopReason":"end_turn"}}));
        assert!(m.open_rows.is_empty());
    }

    /// Cursor's to-do list is the plan card (PROTOCOL.md Pass 45): the
    /// captured `cursor/update_todos` request draws a Plan level-set and is
    /// answered with the documented accepted outcome; `merge: true` upserts
    /// by id; a cancelled item leaves the card; the agent's own
    /// `updateTodos` rows draw nothing.
    #[test]
    fn cursor_update_todos_draws_the_plan_card_and_is_accepted() {
        let mut m = mapper();
        m.kind = CURSOR.kind;
        let id = "call-e7813dbd-f14c-4d36-9bc1-581803d671d3-1\nfc_20676f0e-24ad-9ed8-8c29-cde7d2c8d719_0";
        // The tool rows around the list: hidden, their updates too.
        let opened = m.on_frame(&update(json!({"sessionUpdate":"tool_call","toolCallId":id,"title":"Update TODOs","kind":"other","status":"pending","rawInput":{"_toolName":"updateTodos"}})));
        assert!(opened.events.is_empty(), "{:?}", opened.events);
        let updated = m.on_frame(&update(json!({"sessionUpdate":"tool_call_update","toolCallId":id,"title":"Update TODOs: inspect, draft, verify",
            "rawInput":{"_toolName":"updateTodos","todos":[{"id":"inspect","content":"inspect","status":"TODO_STATUS_IN_PROGRESS","createdAt":"1792051486990","updatedAt":"1792051488874","dependencies":[]}]}})));
        assert!(updated.events.is_empty(), "{:?}", updated.events);
        let done = m.on_frame(&update(
            json!({"sessionUpdate":"tool_call_update","toolCallId":id,"status":"completed"}),
        ));
        assert!(done.events.is_empty() && m.hidden_calls.is_empty());
        // The captured request, verbatim.
        let step = m.on_frame(&json!({"jsonrpc":"2.0","id":0,"method":"cursor/update_todos","params":{"toolCallId":id,
            "todos":[{"id":"inspect","content":"inspect","status":"pending"},{"id":"draft","content":"draft","status":"pending"},{"id":"verify","content":"verify","status":"pending"}],"merge":false}}));
        let [AgentEvent::Plan { entries }] = step.events.as_slice() else {
            panic!("{:?}", step.events);
        };
        assert_eq!(
            entries
                .iter()
                .map(|e| (e.id.as_deref().unwrap(), e.status))
                .collect::<Vec<_>>(),
            [
                ("inspect", PlanStatus::Todo),
                ("draft", PlanStatus::Todo),
                ("verify", PlanStatus::Todo)
            ]
        );
        assert_eq!(step.outbound[0]["id"], 0);
        assert_eq!(step.outbound[0]["result"]["outcome"]["outcome"], "accepted");
        assert_eq!(
            step.outbound[0]["result"]["outcome"]["todos"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        // merge: true upserts by id and keeps the order of first sight.
        let step = m.on_frame(&json!({"jsonrpc":"2.0","id":1,"method":"cursor/update_todos","params":{"toolCallId":id,
            "todos":[{"id":"verify","content":"verify it","status":"cancelled"},{"id":"inspect","content":"inspect","status":"completed"},{"id":"ship","content":"ship","status":"in_progress"}],"merge":true}}));
        let [AgentEvent::Plan { entries }] = step.events.as_slice() else {
            panic!("{:?}", step.events);
        };
        assert_eq!(
            entries
                .iter()
                .map(|e| (e.content.as_str(), e.status))
                .collect::<Vec<_>>(),
            [
                ("inspect", PlanStatus::Done),
                ("draft", PlanStatus::Todo),
                ("ship", PlanStatus::InProgress)
            ]
        );
        let echoed = &step.outbound[0]["result"]["outcome"]["todos"];
        assert_eq!(
            echoed[2],
            json!({"id":"verify","content":"verify it","status":"cancelled"})
        );
        assert_eq!(echoed.as_array().unwrap().len(), 4);
        // A notification-shaped delivery (the documented form) draws too and
        // gets no reply; the list stays bounded.
        let mut many: Vec<Value> = (0..200)
            .map(|i| json!({"id":format!("t{i}"),"content":"x","status":"pending"}))
            .collect();
        many.push(json!({"id":"","content":"no id","status":"pending"}));
        let step = m.on_frame(&json!({"jsonrpc":"2.0","method":"cursor/update_todos","params":{"toolCallId":id,"todos":many,"merge":false}}));
        assert!(step.outbound.is_empty());
        let [AgentEvent::Plan { entries }] = step.events.as_slice() else {
            panic!("{:?}", step.events);
        };
        assert_eq!(entries.len(), PLAN_TASKS_CAP);
    }

    /// Grok's own plan tool rows (`todo_write`, `_meta["x.ai/tool"].kind ==
    /// "plan"`) draw nothing; its list arrives as the `plan` update, which
    /// still draws the card.
    #[test]
    fn grok_plan_tool_rows_are_hidden_and_the_plan_update_draws() {
        let mut m = mapper();
        m.kind = GROK.kind;
        let id = "call-d033afac-0960-49db-8ea6-4c820319112a-0";
        let opened = m.on_frame(&update(json!({"sessionUpdate":"tool_call","toolCallId":id,"title":"todo_write",
            "rawInput":{"todos":[{"id":"inspect","content":"inspect","status":"in_progress"}],"merge":false},
            "_meta":{"x.ai/tool":{"version":1,"name":"todo_write","kind":"plan","namespace":"grok_build","label":"Plan","read_only":false}}})));
        assert!(opened.events.is_empty(), "{:?}", opened.events);
        let updated = m.on_frame(&update(json!({"sessionUpdate":"tool_call_update","toolCallId":id,"kind":"think","title":"Updating plan","status":"completed"})));
        assert!(updated.events.is_empty() && m.hidden_calls.is_empty());
        let step = m.on_frame(&update(json!({"sessionUpdate":"plan","entries":[{"content":"inspect","priority":"medium","status":"in_progress"},{"content":"draft","priority":"medium","status":"pending"}]})));
        assert!(
            matches!(step.events.as_slice(), [AgentEvent::Plan { entries }] if entries.len() == 2)
        );
        // An ordinary tool row still draws.
        let step = m.on_frame(&update(json!({"sessionUpdate":"tool_call","toolCallId":"call-2","title":"use_tool","rawInput":{"tool_name":"chimaera__notify","tool_input":{}},
            "_meta":{"x.ai/tool":{"kind":"use_tool"}}})));
        assert!(matches!(
            step.events.first(),
            Some(AgentEvent::ToolCall { .. })
        ));
    }

    /// Grok 1.0.70 against an unused week, captured 2026-11-04: proto3 JSON
    /// omits the zero `creditUsagePercent`, so the period alone means 0%.
    #[test]
    fn grok_billing_without_a_percent_reads_an_unused_period() {
        let live = json!({"config":{"currentPeriod":{"type":"USAGE_PERIOD_TYPE_WEEKLY",
            "start":"2026-11-02T22:01:10.278537+00:00","end":"2026-11-09T22:01:10.278537+00:00"},
            "onDemandCap":{"val":0},"onDemandUsed":{"val":0},"prepaidBalance":{"val":0},
            "isUnifiedBillingUser":true,"billingPeriodStart":"2026-11-02T22:01:10.278537+00:00",
            "billingPeriodEnd":"2026-11-09T22:01:10.278537+00:00"},"subscription_tier":"SuperGrok Lite"});
        let (windows, reached) = grok_billing_usage(&live);
        assert!(!reached);
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].label, "weekly limit");
        assert_eq!(windows[0].utilization, 0.0);
        assert_eq!(
            windows[0].resets_at.as_deref(),
            Some("2026-11-09T22:01:10.278537+00:00")
        );
        // No period, no percent: nothing to show (an older or refused read).
        assert!(grok_billing_usage(&json!({"config":{}})).0.is_empty());
        assert!(grok_billing_usage(&json!({})).0.is_empty());
    }

    /// agy-acp 1.4.5's catalog (captured 2026-11-04): a model family plus a
    /// separate `thinking_level`. A pick remembered from 1.2.1's combined ids
    /// restores as both values, quietly, the level only once the model's
    /// answer is in (sent together, agy's model change reset the level).
    #[test]
    fn a_combined_model_id_restores_as_model_and_thinking_level() {
        let config = |model: &str, level: &str| {
            json!([
            {"id":"model","name":"Model","category":"model","type":"select","currentValue":model,
             "options":[{"value":"gemini-4-argon","name":"Gemini 4 Argon"},{"value":"gemini-3.8-flash","name":"Gemini 3.8 Flash"}]},
            {"id":"thinking_level","name":"Thinking Level","category":"thought_level","type":"select","currentValue":level,
             "options":[{"value":"low","name":"Low"},{"value":"medium","name":"Medium"},{"value":"high","name":"High"}]},
            {"id":"mode","name":"Session Mode","category":"mode","type":"select","currentValue":"default",
             "options":[{"value":"default","name":"Default"},{"value":"auto_edit","name":"Auto Edit"},{"value":"yolo","name":"YOLO"}]}])
        };
        let set = |step: &DriverStep| -> Vec<(Value, Value)> {
            step.outbound
                .iter()
                .map(|f| {
                    assert_eq!(f["method"], "session/set_config_option");
                    (
                        f["params"]["configId"].clone(),
                        f["params"]["value"].clone(),
                    )
                })
                .collect()
        };
        let no_notice = |step: &DriverStep| {
            assert!(
                !step
                    .events
                    .iter()
                    .any(|e| matches!(e, AgentEvent::Notice { .. })),
                "{:?}",
                step.events
            )
        };
        let mut m = mapper();
        m.set_config(&config("gemini-3.8-flash", "high"));
        m.restoring = true;
        let model = m.on_command(AgentCommand::SetModel {
            model_id: "gemini-4-argon-low".into(),
        });
        m.restoring = false;
        no_notice(&model);
        assert_eq!(set(&model), [(json!("model"), json!("gemini-4-argon"))]);
        let answered = m.on_frame(&json!({"id":model.outbound[0]["id"],
            "result":{"configOptions":config("gemini-4-argon","high")}}));
        no_notice(&answered);
        assert_eq!(set(&answered), [(json!("thinking_level"), json!("low"))]);
        let level = m.on_frame(&json!({"id":answered.outbound[0]["id"],
            "result":{"configOptions":config("gemini-4-argon","low")}}));
        // A restore is not a pick, for the level either.
        assert!(level.events.iter().any(|e| matches!(e,
            AgentEvent::EffortState { effort: Some(l), chosen: false, .. } if l == "low")));
        assert!(!level
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::EffortState { chosen: true, .. })));

        // A level picked while a model change is unanswered waits for it,
        // and the latest pick wins.
        let model = m.on_command(AgentCommand::SetModel {
            model_id: "gemini-3.8-flash".into(),
        });
        for effort_id in ["medium", "high"] {
            let held = m.on_command(AgentCommand::SetEffort {
                effort_id: effort_id.into(),
            });
            assert!(held.outbound.is_empty() && held.events.is_empty());
        }
        let refused = m.on_frame(
            &json!({"id":model.outbound[0]["id"],"error":{"code":-32603,"message":"no"}}),
        );
        assert_eq!(set(&refused), [(json!("thinking_level"), json!("high"))]);

        // Either half unknown is still not offered.
        for unknown in ["gemini-9-low", "gemini-4-argon-ultra", "gemini"] {
            let step = m.on_command(AgentCommand::SetModel {
                model_id: unknown.into(),
            });
            assert!(step.outbound.is_empty(), "{unknown}");
            assert!(
                matches!(step.events[..], [AgentEvent::Notice { .. }]),
                "{unknown}"
            );
        }
    }

    /// A level with a hyphen of its own still splits, and a level change
    /// also waits behind a `session/set_model` model change.
    #[test]
    fn thinking_level_split_and_hold_cover_every_model_change() {
        let mut m = mapper();
        m.set_config(&json!([
            {"id":"model","category":"model","type":"select","currentValue":"m-x",
             "options":[{"value":"m-x","name":"X"},{"value":"m-y","name":"Y"}]},
            {"id":"level","category":"thought_level","type":"select","currentValue":"low",
             "options":[{"value":"low","name":"Low"},{"value":"extra-high","name":"Extra high"}]}]));
        let model = m.on_command(AgentCommand::SetModel {
            model_id: "m-y-extra-high".into(),
        });
        assert_eq!(model.outbound[0]["params"]["value"], "m-y");
        let answered = m.on_frame(&json!({"id":model.outbound[0]["id"],"result":{}}));
        assert_eq!(answered.outbound[0]["params"]["configId"], "level");
        assert_eq!(answered.outbound[0]["params"]["value"], "extra-high");

        // Models listed outside configOptions change by `session/set_model`.
        let session = json!({"models":{"availableModels":[{"modelId":"a"},{"modelId":"b"}],"currentModelId":"a"},
            "configOptions":[{"id":"level","category":"thought_level","type":"select","currentValue":"low",
             "options":[{"value":"low","name":"Low"},{"value":"high","name":"High"}]}]});
        let mut m = AcpMapper::new("session".into(), &json!({}), &session, "");
        let model = m.on_command(AgentCommand::SetModel {
            model_id: "b".into(),
        });
        assert_eq!(model.outbound[0]["method"], "session/set_model");
        let held = m.on_command(AgentCommand::SetEffort {
            effort_id: "high".into(),
        });
        assert!(held.outbound.is_empty());
        let answered = m.on_frame(&json!({"id":model.outbound[0]["id"],"result":{}}));
        assert_eq!(answered.outbound[0]["method"], "session/set_config_option");
        assert_eq!(answered.outbound[0]["params"]["value"], "high");
    }

    /// A finished shell call that carries its output only in `rawOutput`
    /// (frames captured 2026-11-04) draws that output on the row.
    #[test]
    fn shell_output_comes_from_raw_output_when_content_is_absent() {
        let output = |step: &DriverStep| match step.events.last() {
            Some(AgentEvent::ToolCallUpdate {
                status: ToolStatus::Completed,
                content: Some(ToolContent::Output { text, .. }),
                ..
            }) => text.clone(),
            other => panic!("expected a completed row with output, got {other:?}"),
        };
        // agy-acp 1.4.5
        let mut m = mapper();
        let id = "d597df073fc54e419fd71e6f776397c8";
        m.on_frame(&update(json!({"toolCallId":id,"title":"touch probe-file.txt && echo hi","kind":"execute",
            "status":"pending","rawInput":{"CommandLine":"touch probe-file.txt && echo hi"},"sessionUpdate":"tool_call"})));
        m.on_frame(&update(
            json!({"toolCallId":id,"kind":"execute","status":"in_progress",
            "title":"touch probe-file.txt && echo hi","sessionUpdate":"tool_call_update"}),
        ));
        let done = m.on_frame(&update(json!({"toolCallId":id,"status":"completed","rawOutput":{
            "commandLine":"touch probe-file.txt && echo hi","workingDir":"/tmp/w","exitCode":0,"exit_code":0,
            "combinedOutput":"hi\r\n","formatted_output":"hi\r\n"},"sessionUpdate":"tool_call_update"})));
        assert_eq!(output(&done), "hi\r\n");

        // cursor-agent 2026.10.22-27dcf5f, with stderr appended.
        let mut m = mapper();
        m.kind = CURSOR.kind;
        let id = "call-6ad532a1-b8f6-4648-a10b-d5650c7ba563-0\nfc_d6b24cd1-c5e2-914b-8ea9-8ca4a374f363_0";
        m.on_frame(&update(json!({"sessionUpdate":"tool_call","toolCallId":id,
            "title":"`touch probe-file.txt && echo hi`","kind":"execute","status":"pending",
            "rawInput":{"command":"touch probe-file.txt && echo hi"}})));
        let done = m.on_frame(&update(
            json!({"sessionUpdate":"tool_call_update","toolCallId":id,
            "status":"completed","rawOutput":{"exitCode":0,"stdout":"hi\n","stderr":""}}),
        ));
        assert_eq!(output(&done), "hi\n");
        let id = "second";
        m.on_frame(&update(
            json!({"sessionUpdate":"tool_call","toolCallId":id,"title":"`ls nope`",
            "kind":"execute","status":"pending"}),
        ));
        let done = m.on_frame(&update(json!({"sessionUpdate":"tool_call_update","toolCallId":id,
            "status":"failed","rawOutput":{"exitCode":1,"stdout":"partial\n","stderr":"ls: nope: No such file\n"}})));
        assert!(matches!(
            done.events.last(),
            Some(AgentEvent::ToolCallUpdate {
                status: ToolStatus::Failed,
                content: Some(ToolContent::Output { text, .. }),
                ..
            }) if text == "partial\nls: nope: No such file\n"
        ));

        // Content wins when present; an MCP result and an empty stream add nothing.
        let mut m = mapper();
        let done = m.on_frame(&update(json!({"sessionUpdate":"tool_call_update","toolCallId":"g",
            "status":"completed","content":[{"type":"content","content":{"type":"text","text":"hi\n"}}],
            "rawOutput":{"combinedOutput":"other"}})));
        assert_eq!(output(&done), "hi\n");
        for raw in [
            json!({"success":true}),
            json!({"exitCode":0,"stdout":"","stderr":""}),
        ] {
            let done = m.on_frame(&update(
                json!({"sessionUpdate":"tool_call_update","toolCallId":"m",
                "status":"completed","rawOutput":raw}),
            ));
            assert!(matches!(
                done.events.last(),
                Some(AgentEvent::ToolCallUpdate { content: None, .. })
            ));
        }
        // An unfinished update never reads rawOutput.
        let running = m.on_frame(&update(
            json!({"sessionUpdate":"tool_call_update","toolCallId":"r",
            "status":"in_progress","rawOutput":{"combinedOutput":"partial"}}),
        ));
        assert!(matches!(
            running.events.last(),
            Some(AgentEvent::ToolCallUpdate { content: None, .. })
        ));
    }

    /// An `agy acp` mapper (`ANTIGRAVITY_CLI`): forms and steers on.
    fn agy_cli() -> AcpMapper {
        let mut m = AcpMapper::new("session".into(), &json!({}), &json!({}), ANTIGRAVITY.kind);
        m.cwd = "/work/ws".into();
        m.adopt(&ANTIGRAVITY_CLI);
        m
    }
    fn agy_standalone() -> AcpMapper {
        let mut m = AcpMapper::new("session".into(), &json!({}), &json!({}), ANTIGRAVITY.kind);
        m.cwd = "/work/ws".into();
        m
    }
    /// The live `elicitation/create` of agy 1.5.12 (Pass 62): one single and
    /// one multi-select question, each with its free-text companion.
    fn two_questions(id: &str) -> Value {
        json!({"jsonrpc":"2.0","id":id,"method":"elicitation/create","params":{"sessionId":"session","toolCallId":"call_1","mode":"form","message":"The agent has 2 questions.","requestedSchema":{"type":"object","properties":{
            "q1":{"type":"string","title":"Which language should the service use?","oneOf":[{"const":"1","title":"Rust"},{"const":"2","title":"Go"}]},
            "q1_other":{"type":"string","title":"Other","description":"Optional free-form answer to: Which language should the service use?"},
            "q2":{"type":"array","title":"Which features do you want?","items":{"anyOf":[{"const":"1","title":"Auth"},{"const":"2","title":"Billing"},{"const":"3","title":"Search"}]}},
            "q2_other":{"type":"string","title":"Other","description":"Optional free-form answer to: Which features do you want?"}}}}})
    }
    fn answer(request_id: &str, answers: &[(&str, &[&str])]) -> AgentCommand {
        AgentCommand::Answer {
            request_id: request_id.into(),
            answers: answers
                .iter()
                .map(|(q, a)| (q.to_string(), a.iter().map(|s| s.to_string()).collect()))
                .collect(),
        }
    }
    fn question_request(step: &DriverStep) -> (String, Vec<Question>) {
        match step.events.as_slice() {
            [AgentEvent::QuestionRequest {
                request_id,
                questions,
                expires_at_ms: None,
            }] => (request_id.clone(), questions.clone()),
            other => panic!("expected one QuestionRequest, got {other:?}"),
        }
    }
    #[test]
    fn agy_form_questions_become_a_question_card_and_answer_by_const() {
        let mut m = agy_cli();
        assert!(m.caps.commands.contains(&"answer".into()));
        send(&mut m, "ask me");
        let (id, questions) = question_request(&m.on_frame(&two_questions("1")));
        assert_eq!(questions.len(), 2);
        assert_eq!(
            questions[0].question,
            "Which language should the service use?"
        );
        assert_eq!(questions[0].options[1].label, "Go");
        assert!(!questions[0].multi_select && questions[1].multi_select);
        // Picks map back to the consts; a label that is no option is free text.
        let step = m.on_command(answer(
            &id,
            &[("q1", &["Go"]), ("q2", &["Auth", "Search", "Vector DB"])],
        ));
        assert_eq!(
            step.outbound[0],
            json!({"jsonrpc":"2.0","id":"1","result":{"action":"accept","content":{"q1":"2","q2":["1","3"],"q2_other":"Vector DB"}}})
        );
        assert!(
            matches!(&step.events[..], [AgentEvent::QuestionResolved { answers, .. }] if answers["q2"].len() == 3)
        );
        // Free text alone rides `q<N>_other`.
        let (id, _) = question_request(&m.on_frame(&two_questions("2")));
        let step = m.on_command(answer(&id, &[("q1", &["Chimaera Prime"])]));
        assert_eq!(
            step.outbound[0]["result"],
            json!({"action":"accept","content":{"q1_other":"Chimaera Prime"}})
        );
        // Nothing chosen anywhere cancels, and the card resolves empty.
        let (id, _) = question_request(&m.on_frame(&two_questions("3")));
        let step = m.on_command(answer(&id, &[]));
        assert_eq!(step.outbound[0]["result"], json!({"action":"cancel"}));
        assert!(
            matches!(&step.events[..], [AgentEvent::QuestionResolved { answers, .. }] if answers.is_empty())
        );
        // A stale answer resolves with a notice and sends nothing.
        let step = m.on_command(answer(&id, &[("q1", &["Go"])]));
        assert!(step.outbound.is_empty());
        assert!(step
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::Notice { .. })));
    }
    #[test]
    fn open_agy_questions_are_cancelled_by_interrupt_turn_end_and_exit() {
        let mut m = agy_cli();
        let first = send(&mut m, "ask me");
        m.on_frame(&two_questions("1"));
        let step = m.on_command(AgentCommand::Interrupt);
        assert_eq!(
            step.outbound[0],
            json!({"jsonrpc":"2.0","id":"1","result":{"action":"cancel"}})
        );
        assert_eq!(step.outbound[1]["method"], "session/cancel");
        assert!(step.events.iter().any(
            |e| matches!(e, AgentEvent::QuestionResolved { answers, .. } if answers.is_empty())
        ));
        m.on_frame(&json!({"id":first.outbound[0]["id"],"result":{"stopReason":"cancelled"}}));

        let turn = send(&mut m, "again");
        m.on_frame(&two_questions("2"));
        let done =
            m.on_frame(&json!({"id":turn.outbound[0]["id"],"result":{"stopReason":"end_turn"}}));
        assert!(done
            .outbound
            .iter()
            .any(|f| f["id"] == "2" && f["result"]["action"] == "cancel"));
        assert!(m.questions.is_empty());

        send(&mut m, "third");
        m.on_frame(&two_questions("3"));
        let events = m.drain_pending();
        assert!(events
            .iter()
            .any(|e| matches!(e, AgentEvent::QuestionResolved { .. })));
    }
    #[test]
    fn other_agy_forms_use_the_form_card_or_are_declined() {
        let mut m = agy_cli();
        let form = |id: &str, schema: Value| json!({"jsonrpc":"2.0","id":id,"method":"elicitation/create","params":{"sessionId":"session","mode":"form","message":"Configure","requestedSchema":schema}});
        let step = m.on_frame(&form("1", json!({"type":"object","required":["n"],"properties":{"n":{"type":"integer","minimum":0}}})));
        let request_id = match &step.events[..] {
            [AgentEvent::ElicitationRequest {
                request_id, server, ..
            }] => {
                assert_eq!(server, "Antigravity");
                request_id.clone()
            }
            other => panic!("{other:?}"),
        };
        let step = m.on_command(AgentCommand::Elicitation {
            request_id,
            action: crate::elicitation::ElicitationAction::Accept,
            content: json!({"n": 3}),
        });
        assert_eq!(
            step.outbound[0]["result"],
            json!({"action":"accept","content":{"n":3}})
        );
        // A schema the normalizer cannot show, and a non-form mode: declined.
        let step = m.on_frame(&form("2", json!({"type":"object","properties":{"x":{"type":"object","properties":{"y":{"type":"object"}}}}})));
        let declined = |step: &DriverStep, id: &str| {
            step.outbound == [json!({"jsonrpc":"2.0","id":id,"result":{"action":"decline"}})]
        };
        assert!(
            step.events.is_empty() || declined(&step, "2"),
            "{:?}",
            step.events
        );
        let mut url = form("3", json!({}));
        url["params"]["mode"] = json!("url");
        assert!(declined(&m.on_frame(&url), "3"));
        // A question shape with a stray property is not guessed at.
        let mut odd = two_questions("4");
        odd["params"]["requestedSchema"]["properties"]["extra"] = json!({"type":"string"});
        let step = m.on_frame(&odd);
        assert!(!step
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::QuestionRequest { .. })));
        // An adapter that never advertised forms refuses them as before.
        let mut standalone = agy_standalone();
        let step = standalone.on_frame(&two_questions("5"));
        assert_eq!(step.outbound[0]["error"]["code"], -32601);
    }
    /// agy-acp 1.4.5's question, live (Pass 62).
    fn interaction(id: u64) -> Value {
        json!({"jsonrpc":"2.0","id":id,"method":"session/request_permission","params":{"sessionId":"session","toolCall":{"toolCallId":"interaction_7eee9b3f","status":"pending","title":"Which color do you prefer?","rawInput":{}},
            "options":[{"optionId":"1","name":"Red","kind":"allow_once"},{"optionId":"2","name":"Green","kind":"allow_once"},{"optionId":"3","name":"Blue","kind":"allow_once"}]}})
    }
    #[test]
    fn standalone_interaction_is_a_question_and_free_text_follows_as_a_prompt() {
        let mut m = agy_standalone();
        let turn = send(&mut m, "ask me");
        let row = m.on_frame(&update(json!({"sessionUpdate":"tool_call","toolCallId":"interaction_7eee9b3f","title":"Which color do you prefer?","status":"pending","rawInput":{}})));
        assert!(
            row.events.is_empty(),
            "the card is the row: {:?}",
            row.events
        );
        let (id, questions) = question_request(&m.on_frame(&interaction(2)));
        assert_eq!(
            questions[0]
                .options
                .iter()
                .map(|o| o.label.as_str())
                .collect::<Vec<_>>(),
            ["Red", "Green", "Blue"]
        );
        let step = m.on_command(answer(&id, &[("q1", &["Green"])]));
        assert!(selected(
            &DriverStep {
                outbound: step.outbound.clone(),
                ..Default::default()
            },
            2,
            "2"
        ));
        let done = m.on_frame(&update(json!({"sessionUpdate":"tool_call_update","toolCallId":"interaction_7eee9b3f","status":"completed","rawOutput":"Response received"})));
        assert!(done.events.is_empty());

        // Free text: the request is cancelled, and the text goes as the next
        // prompt with no bubble of its own (the card shows it).
        let (id, _) = question_request(&m.on_frame(&interaction(3)));
        let step = m.on_command(answer(&id, &[("q1", &["Purple"])]));
        assert_eq!(
            step.outbound[0]["result"],
            json!({"outcome":{"outcome":"cancelled"}})
        );
        assert!(
            matches!(&step.events[..], [AgentEvent::QuestionResolved { answers, .. }] if answers["q1"] == ["Purple"])
        );
        let ended =
            m.on_frame(&json!({"id":turn.outbound[0]["id"],"result":{"stopReason":"end_turn"}}));
        let prompt = &ended.outbound[0]["params"]["prompt"][0]["text"];
        assert!(prompt.as_str().unwrap().contains("Purple"), "{prompt}");
        assert!(!ended.events.iter().any(|e| matches!(
            e,
            AgentEvent::UserMessage { .. } | AgentEvent::UserMessageUpdate { .. }
        )));
        assert!(ended
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::TurnStarted { .. })));

        // Anything short of the exact shape stays an approval.
        let mut approval = interaction(4);
        approval["params"]["toolCall"]["kind"] = json!("execute");
        assert!(matches!(
            &m.on_frame(&approval).events[..],
            [AgentEvent::PermissionRequest { .. }]
        ));
        let mut mixed = interaction(5);
        mixed["params"]["options"][2]["kind"] = json!("reject_once");
        assert!(matches!(
            &m.on_frame(&mixed).events[..],
            [AgentEvent::PermissionRequest { .. }]
        ));
        // Grok never reads it as a question.
        let mut grok = AcpMapper::new("session".into(), &json!({}), &json!({}), GROK.kind);
        assert!(matches!(
            &grok.on_frame(&interaction(6)).events[..],
            [AgentEvent::PermissionRequest { .. }]
        ));
    }
    /// An `agy acp` question whose schema has no `q1_other`: nothing carries
    /// typed text in the form.
    fn closed_question(id: &str) -> Value {
        json!({"jsonrpc":"2.0","id":id,"method":"elicitation/create","params":{"sessionId":"session","toolCallId":"call_1","mode":"form","message":"The agent has 1 question.","requestedSchema":{"type":"object","properties":{
            "q1":{"type":"string","title":"Which language should the service use?","oneOf":[{"const":"1","title":"Rust"},{"const":"2","title":"Go"}]}}}}})
    }
    fn resolved(step: &DriverStep) -> HashMap<String, Vec<String>> {
        step.events
            .iter()
            .find_map(|e| match e {
                AgentEvent::QuestionResolved { answers, .. } => Some(answers.clone()),
                _ => None,
            })
            .expect("the question resolves")
    }
    fn fill_queue(m: &mut AcpMapper) {
        while m.queue.len() < MAX_PENDING {
            m.queue.push_back(Queued::new(
                fresh_uuid(),
                vec![ContentBlock::Text {
                    text: "waiting".into(),
                }],
            ));
        }
    }
    #[test]
    fn agy_form_typed_text_without_a_field_follows_as_a_prompt() {
        let mut m = agy_cli();
        let turn = send(&mut m, "ask me");
        // Typed text alone withdraws the question and goes as the next
        // prompt, which the card shows as the reply.
        let (id, _) = question_request(&m.on_frame(&closed_question("1")));
        let step = m.on_command(answer(&id, &[("q1", &["Zig"])]));
        assert_eq!(step.outbound[0]["result"], json!({"action":"cancel"}));
        assert_eq!(resolved(&step)["q1"], ["Zig"]);
        let ended =
            m.on_frame(&json!({"id":turn.outbound[0]["id"],"result":{"stopReason":"end_turn"}}));
        let prompt = ended.outbound[0]["params"]["prompt"][0]["text"]
            .as_str()
            .unwrap();
        assert!(
            prompt.contains("Which language should the service use?") && prompt.contains("Zig"),
            "{prompt}"
        );
        assert!(!ended.events.iter().any(|e| matches!(
            e,
            AgentEvent::UserMessage { .. } | AgentEvent::UserMessageUpdate { .. }
        )));

        // Beside a pick the text has no way in: the pick alone goes, and the
        // card shows only the pick.
        let (id, _) = question_request(&m.on_frame(&closed_question("2")));
        let step = m.on_command(answer(&id, &[("q1", &["Go", "Zig"])]));
        assert_eq!(
            step.outbound,
            [json!({"jsonrpc":"2.0","id":"2","result":{"action":"accept","content":{"q1":"2"}}})]
        );
        assert_eq!(resolved(&step)["q1"], ["Go"]);
        assert!(m.queue.is_empty());

        // A full queue cannot take the text: the question is withdrawn and
        // resolves unanswered, with a notice.
        let (id, _) = question_request(&m.on_frame(&closed_question("3")));
        fill_queue(&mut m);
        let step = m.on_command(answer(&id, &[("q1", &["Zig"])]));
        assert_eq!(step.outbound[0]["result"], json!({"action":"cancel"}));
        assert!(resolved(&step).is_empty());
        assert!(step
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::Notice { .. })));
    }
    #[test]
    fn agy_form_reports_only_what_it_sent() {
        let mut m = agy_cli();
        send(&mut m, "ask me");
        // A single-choice field takes one pick; a label repeated counts once.
        let (id, _) = question_request(&m.on_frame(&two_questions("1")));
        let step = m.on_command(answer(
            &id,
            &[("q1", &["Go", "Rust"]), ("q2", &["Auth", "Auth"])],
        ));
        assert_eq!(
            step.outbound[0]["result"],
            json!({"action":"accept","content":{"q1":"2","q2":["1"]}})
        );
        let answers = resolved(&step);
        assert_eq!(answers["q1"], ["Go"]);
        assert_eq!(answers["q2"], ["Auth"]);
    }
    #[test]
    fn standalone_interaction_reports_only_what_it_sent() {
        let mut m = agy_standalone();
        send(&mut m, "ask me");
        // A pick beside typed text: the pick is the reply, the text is not.
        let (id, _) = question_request(&m.on_frame(&interaction(2)));
        let step = m.on_command(answer(&id, &[("q1", &["Green", "Purple"])]));
        assert_eq!(
            step.outbound[0]["result"],
            json!({"outcome":{"outcome":"selected","optionId":"2"}})
        );
        assert_eq!(resolved(&step)["q1"], ["Green"]);
        assert!(m.queue.is_empty());
        // Typed text a full queue cannot take resolves unanswered.
        let (id, _) = question_request(&m.on_frame(&interaction(3)));
        fill_queue(&mut m);
        let step = m.on_command(answer(&id, &[("q1", &["Purple"])]));
        assert_eq!(
            step.outbound[0]["result"],
            json!({"outcome":{"outcome":"cancelled"}})
        );
        assert!(resolved(&step).is_empty());
        assert!(step
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::Notice { .. })));
    }
    fn tool_row(step: &DriverStep) -> (String, ToolKind, Option<String>) {
        step.events
            .iter()
            .find_map(|e| match e {
                AgentEvent::ToolCall {
                    title,
                    kind,
                    command,
                    ..
                } => Some((title.clone(), *kind, command.clone())),
                _ => None,
            })
            .expect("a ToolCall")
    }
    #[test]
    fn antigravity_rows_name_their_file_role_or_tool() {
        let mut m = agy_cli();
        send(&mut m, "go");
        let call = |m: &mut AcpMapper, id: &str, extra: Value| {
            let mut u = json!({"sessionUpdate":"tool_call","toolCallId":id,"status":"in_progress"});
            u.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            m.on_frame(&update(u))
        };
        let read = call(
            &mut m,
            "r",
            json!({"name":"read_file","kind":"read","title":"File notes.txt","locations":[{"path":"/work/ws/sub/notes.txt"}],"rawInput":{"Path":"/work/ws/sub/notes.txt"}}),
        );
        assert_eq!(tool_row(&read).0, "Read: sub/notes.txt");
        assert!(read.events.iter().any(|e| matches!(e, AgentEvent::ToolRenderData { name: Some(n), input: Some(_), .. } if n == "read_file")));
        let edit = call(
            &mut m,
            "e",
            json!({"name":"edit_file","kind":"edit","title":"File notes.txt","locations":[{"path":"/work/ws/notes.txt"}]}),
        );
        assert_eq!(tool_row(&edit).0, "Edit: notes.txt");
        let outside = call(
            &mut m,
            "w",
            json!({"name":"write_file","kind":"edit","title":"File ../../../../home/u/.gemini/brain/x/implementation_plan.md","locations":[{"path":"/home/u/.gemini/brain/x/implementation_plan.md"}]}),
        );
        assert_eq!(tool_row(&outside).0, "Write: implementation_plan.md");
        let agent = call(
            &mut m,
            "a",
            json!({"name":"invoke_subagent","kind":"other","title":"Run invoke_subagent","rawInput":{"Prompt":"Count the lines\nthen report","Role":"Line Counter","TypeName":"research"}}),
        );
        assert_eq!(tool_row(&agent).0, "Agent: Line Counter");
        assert_eq!(tool_row(&agent).1, ToolKind::Agent);
        // The kind holds when agy's update says `other` again.
        let again = m.on_frame(&update(json!({"sessionUpdate":"tool_call_update","toolCallId":"a","name":"invoke_subagent","kind":"other","title":"Run invoke_subagent","status":"in_progress","rawInput":{"Role":"Line Counter"}})));
        assert!(
            !again
                .events
                .iter()
                .any(|e| matches!(e, AgentEvent::ToolCall { .. })),
            "{:?}",
            again.events
        );
        let other = call(
            &mut m,
            "t",
            json!({"name":"manage_task","kind":"other","title":"Run manage_task"}),
        );
        assert_eq!(tool_row(&other).0, "manage_task");
        let shell = call(
            &mut m,
            "x",
            json!({"name":"run_command","kind":"execute","title":"ls -la","rawInput":{"CommandLine":"ls -la","toolSummary":"List workspace files"}}),
        );
        assert_eq!(
            tool_row(&shell),
            ("ls -la".into(), ToolKind::Execute, Some("ls -la".into()))
        );
        assert!(shell.events.iter().any(|e| matches!(e, AgentEvent::ToolRenderData { input: Some(i), .. } if i["toolSummary"] == "List workspace files")));
        // The standalone server's titles reach the same names, and its
        // "Running edit_file" update does not rename the row back.
        let mut s = agy_standalone();
        send(&mut s, "go");
        let view = call(
            &mut s,
            "v",
            json!({"kind":"read","title":"Running view_file","locations":[{"path":"/work/ws/notes.txt"}],"rawInput":{"file_path":"/work/ws/notes.txt"}}),
        );
        assert_eq!(tool_row(&view).0, "Read: notes.txt");
        let edit = call(
            &mut s,
            "s",
            json!({"kind":"edit","title":"Run edit_file?","status":"pending","locations":[{"path":"/work/ws/notes.txt","line":4}],"rawInput":{"TargetFile":"/work/ws/notes.txt","Description":"Append zeta"}}),
        );
        assert_eq!(tool_row(&edit).0, "Edit: notes.txt");
        let running = s.on_frame(&update(json!({"sessionUpdate":"tool_call_update","toolCallId":"s","kind":"edit","status":"in_progress","title":"Running edit_file","locations":[{"path":"/work/ws/notes.txt"}]})));
        assert!(!running
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolCall { .. })));
        // Grok and Cursor rows keep the agent's own title.
        let mut g = AcpMapper::new("session".into(), &json!({}), &json!({}), GROK.kind);
        send(&mut g, "go");
        let row = call(
            &mut g,
            "g",
            json!({"kind":"read","title":"Running view_file","locations":[{"path":"/work/ws/notes.txt"}]}),
        );
        assert_eq!(tool_row(&row).0, "Running view_file");
        assert!(!row
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolRenderData { .. })));
    }
    #[test]
    fn agy_question_and_plan_calls_draw_no_row() {
        let mut m = agy_cli();
        send(&mut m, "go");
        for frame in [
            json!({"sessionUpdate":"tool_call","toolCallId":"q","name":"ask_question","kind":"other","title":"Run ask_question","status":"in_progress","rawInput":{"questions":[]}}),
            json!({"sessionUpdate":"tool_call","toolCallId":"p","name":"mcp_chimaera_update_plan","kind":"other","title":"Run mcp_chimaera_update_plan","status":"in_progress","rawInput":{"advance":true}}),
            json!({"sessionUpdate":"tool_call","toolCallId":"p2","kind":"other","title":"chimaera_update_plan","status":"pending","_meta":{"mcp":{"server":"chimaera","tool":"update_plan"},"is_mcp_tool_call":true}}),
            json!({"sessionUpdate":"tool_call_update","toolCallId":"q","status":"completed"}),
        ] {
            let step = m.on_frame(&update(frame));
            assert!(step.events.is_empty(), "{:?}", step.events);
        }
        // Another server's update_plan, or chimaera's notify, still draws.
        let step = m.on_frame(&update(json!({"sessionUpdate":"tool_call","toolCallId":"n","name":"mcp_chimaera_notify","kind":"other","title":"Run mcp_chimaera_notify","status":"in_progress"})));
        assert_eq!(tool_row(&step).0, "mcp_chimaera_notify");
    }
    /// Chimaera's `open_items` draws no row on Antigravity (both MCP-call
    /// shapes) or Grok (its `use_tool` shape): the daemon journals the
    /// items, and the Open card is the whole surface.
    #[test]
    fn chimaera_open_items_calls_draw_no_row() {
        let mut m = agy_cli();
        send(&mut m, "go");
        for frame in [
            json!({"sessionUpdate":"tool_call","toolCallId":"o","name":"mcp_chimaera_open_items","kind":"other","title":"Run mcp_chimaera_open_items","status":"in_progress","rawInput":{"items":[]}}),
            json!({"sessionUpdate":"tool_call","toolCallId":"o2","kind":"other","title":"chimaera_open_items","status":"pending","_meta":{"mcp":{"server":"chimaera","tool":"open_items"},"is_mcp_tool_call":true}}),
            json!({"sessionUpdate":"tool_call_update","toolCallId":"o","status":"completed"}),
        ] {
            let step = m.on_frame(&update(frame));
            assert!(step.events.is_empty(), "{:?}", step.events);
        }
        let mut m = mapper();
        m.kind = GROK.kind;
        let id = "call-open-items-1";
        let opened = m.on_frame(&update(json!({"sessionUpdate":"tool_call","toolCallId":id,"title":"use_tool","kind":"other","status":"pending",
            "rawInput":{"tool_name":"chimaera__open_items","tool_input":{"items":[]}},
            "_meta":{"x.ai/tool":{"version":1,"name":"use_tool","kind":"use_tool","namespace":"grok_build","label":"Use Tool","read_only":false}}})));
        assert!(opened.events.is_empty(), "{:?}", opened.events);
        let done = m.on_frame(&update(json!({"sessionUpdate":"tool_call_update","toolCallId":id,"title":"chimaera__open_items","kind":"other","status":"completed"})));
        assert!(done.events.is_empty() && m.hidden_calls.is_empty());
        // Grok's other chimaera tools still draw.
        let step = m.on_frame(&update(json!({"sessionUpdate":"tool_call","toolCallId":"n","title":"use_tool","rawInput":{"tool_name":"chimaera__notify","tool_input":{}},
            "_meta":{"x.ai/tool":{"kind":"use_tool"}}})));
        assert!(matches!(
            step.events.first(),
            Some(AgentEvent::ToolCall { .. })
        ));
    }
    #[test]
    fn agy_acp_mcp_calls_are_pre_approved_in_their_own_shape() {
        let mut m = agy_cli();
        m.mcp_auto_approve = Some(consent(Some(&["update_plan", "notify"])));
        let options = json!([{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"deny","name":"Deny","kind":"reject_once"}]);
        let call = |name: &str, title: &str| json!({"toolCallId":"c","name":name,"kind":"other","status":"pending","title":title,"rawInput":{"text":"hi","toolSummary":"x"}});
        assert!(selected(
            &m.on_frame(&ask(
                1,
                call("mcp_chimaera_notify", "Run mcp_chimaera_notify"),
                options.clone()
            )),
            1,
            "allow"
        ));
        // A title that disagrees, an unlisted tool or another server asks.
        assert!(surfaced(&m.on_frame(&ask(
            2,
            call("mcp_chimaera_notify", "Run something_else"),
            options.clone()
        ))));
        assert!(surfaced(&m.on_frame(&ask(
            3,
            call("mcp_chimaera_spawn_agent", "Run mcp_chimaera_spawn_agent"),
            options.clone()
        ))));
        assert!(surfaced(&m.on_frame(&ask(
            4,
            call("mcp_other_notify", "Run mcp_other_notify"),
            options
        ))));
    }
    #[test]
    fn agy_shell_output_loses_its_preamble_and_a_nonzero_exit_fails() {
        assert_eq!(agy_shell_text("Created At: 2026-11-26T02:49:32-08:00\nCompleted At: 2026-11-26T02:49:32-08:00\nCommand exited with code 0.\n\nCommand output:\ntotal 8\r\nnotes.txt\r\n"), "total 8\nnotes.txt\n");
        assert_eq!(
            agy_shell_text("Command exited with code 0.\n\nCommand output:\nfirst-marker\r\n"),
            "first-marker\n"
        );
        // Anything else is the command's own text.
        assert_eq!(
            agy_shell_text("Command exited with code zero.\n\nCommand output:\nx"),
            "Command exited with code zero.\n\nCommand output:\nx"
        );
        assert_eq!(
            agy_shell_text("Created At: soon\nhello"),
            "Created At: soon\nhello"
        );
        let mut m = agy_cli();
        send(&mut m, "go");
        m.on_frame(&update(json!({"sessionUpdate":"tool_call","toolCallId":"x","name":"run_command","kind":"execute","title":"git log","status":"in_progress","rawInput":{"CommandLine":"git log"}})));
        let text = "Created At: a\nCompleted At: b\nCommand exited with code 128.\n\nCommand output:\nfatal: no commits\r\n";
        let done = m.on_frame(&update(json!({"sessionUpdate":"tool_call_update","toolCallId":"x","status":"completed","kind":"execute","title":"git log","rawOutput":{"output":text,"exit_code":128},"content":[{"type":"content","content":{"type":"text","text":text}}]})));
        assert!(
            matches!(done.events.last(), Some(AgentEvent::ToolCallUpdate { status: ToolStatus::Failed, content: Some(ToolContent::Output { text, .. }), .. }) if text == "fatal: no commits\n"),
            "{:?}",
            done.events
        );
        // Cursor keeps its status whatever the exit code says.
        let mut c = AcpMapper::new("session".into(), &json!({}), &json!({}), CURSOR.kind);
        let done = c.on_frame(&update(json!({"sessionUpdate":"tool_call_update","toolCallId":"x","status":"completed","rawOutput":{"exitCode":1,"stdout":"a\r\n"}})));
        assert!(
            matches!(done.events.last(), Some(AgentEvent::ToolCallUpdate { status: ToolStatus::Completed, content: Some(ToolContent::Output { text, .. }), .. }) if text == "a\r\n")
        );
    }
    #[test]
    fn a_permission_carrying_the_change_puts_it_on_the_row_first() {
        let mut m = agy_cli();
        send(&mut m, "go");
        m.on_frame(&update(json!({"sessionUpdate":"tool_call","toolCallId":"e","name":"edit_file","kind":"edit","title":"File notes.txt","status":"in_progress","locations":[{"path":"/work/ws/notes.txt"}]})));
        let diff = json!([{"type":"diff","path":"/work/ws/notes.txt","oldText":"gamma","newText":"gamma\ndelta"}]);
        let request = ask(
            7,
            json!({"toolCallId":"e","name":"edit_file","kind":"edit","status":"pending","title":"File notes.txt","content":diff}),
            json!([{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"deny","name":"Deny","kind":"reject_once"}]),
        );
        let step = m.on_frame(&request);
        match &step.events[..] {
            // The row's own status: a copied-in change never lowers it.
            [AgentEvent::ToolCallUpdate {
                id,
                status: ToolStatus::InProgress,
                content: Some(ToolContent::Diff { new_text, .. }),
            }, AgentEvent::PermissionRequest {
                tool_call_id: Some(tool),
                title,
                ..
            }] => {
                assert_eq!(
                    (id.as_str(), tool.as_str(), title.as_str()),
                    ("e", "e", "Edit: notes.txt")
                );
                assert_eq!(new_text, "gamma\ndelta");
            }
            other => panic!("{other:?}"),
        }
        // A row that already shows its change gets no copy.
        let mut s = agy_standalone();
        send(&mut s, "go");
        s.on_frame(&update(json!({"sessionUpdate":"tool_call","toolCallId":"e","kind":"edit","title":"Run edit_file?","status":"pending","content":diff,"locations":[{"path":"/work/ws/notes.txt"}]})));
        let step = s.on_frame(&request);
        assert!(
            matches!(&step.events[..], [AgentEvent::PermissionRequest { .. }]),
            "{:?}",
            step.events
        );
        // Grok and Cursor rows are left as they are.
        let mut g = AcpMapper::new("session".into(), &json!({}), &json!({}), GROK.kind);
        send(&mut g, "go");
        g.on_frame(&update(json!({"sessionUpdate":"tool_call","toolCallId":"e","kind":"edit","title":"edit","status":"in_progress"})));
        let step = g.on_frame(&request);
        assert!(
            matches!(&step.events[..], [AgentEvent::PermissionRequest { .. }]),
            "{:?}",
            step.events
        );
    }
    #[test]
    fn a_steer_never_wedges_and_a_cancelled_one_joins_what_waits() {
        // At capacity the steer is not sent and waits for the turn's end.
        let mut m = agy_cli();
        let turn = send(&mut m, "job");
        while m.pending.len() < MAX_PENDING {
            let id = m.next_id;
            m.next_id += 1;
            m.pending.insert(id, Pending::GrokBilling);
        }
        assert!(!m.can_steer());
        let mut step = DriverStep::default();
        m.send_steer(
            Queued::new(
                "q".into(),
                vec![ContentBlock::Text {
                    text: "later".into(),
                }],
            ),
            false,
            &mut step,
        );
        assert!(step.outbound.is_empty());
        assert!(
            m.steer.is_none(),
            "a steer that never went out must not hold the session"
        );
        assert_eq!(m.queue.len(), 1);
        m.pending.retain(|_, p| !matches!(p, Pending::GrokBilling));
        let done =
            m.on_frame(&json!({"id":turn.outbound[0]["id"],"result":{"stopReason":"end_turn"}}));
        assert_eq!(done.outbound[0]["params"]["prompt"][0]["text"], "later");

        // Send now while a steer is unsettled: the cancelled steer and the
        // pressed message go together, in the order sent.
        let mut m = agy_cli();
        let turn = send(&mut m, "job");
        let steer = send(&mut m, "first");
        let queued = send(&mut m, "second");
        let pressed = match &queued.events[..] {
            [AgentEvent::UserMessage { id: Some(id), .. }] => id.clone(),
            other => panic!("{other:?}"),
        };
        let now = m.on_command(AgentCommand::SendNow { id: pressed });
        assert!(now.outbound.iter().any(|f| f["method"] == "session/cancel"));
        m.on_frame(&json!({"id":turn.outbound[0]["id"],"result":{"stopReason":"cancelled"}}));
        let back =
            m.on_frame(&json!({"id":steer.outbound[0]["id"],"result":{"stopReason":"cancelled"}}));
        let prompt = back.outbound[0]["params"]["prompt"].as_array().unwrap();
        let texts: Vec<_> = prompt.iter().map(|b| b["text"].as_str().unwrap()).collect();
        assert_eq!(texts, ["first", "second"]);
    }
    #[test]
    fn a_typed_answer_goes_with_a_stopped_turn_and_says_when_it_cannot_go() {
        let mut m = agy_standalone();
        let turn = send(&mut m, "ask me");
        let (id, _) = question_request(&m.on_frame(&interaction(2)));
        m.on_command(answer(&id, &[("q1", &["Purple"])]));
        assert_eq!(m.queue.len(), 1);
        m.on_command(AgentCommand::Interrupt);
        assert!(
            m.queue.is_empty(),
            "a Stop must not bill a turn for the answer"
        );
        let ended =
            m.on_frame(&json!({"id":turn.outbound[0]["id"],"result":{"stopReason":"cancelled"}}));
        assert!(ended.outbound.is_empty());
        // A full queue says the answer could not be sent.
        let mut m = agy_standalone();
        send(&mut m, "ask me");
        for i in 0..64 {
            send(&mut m, &format!("w{i}"));
        }
        let (id, _) = question_request(&m.on_frame(&interaction(3)));
        let step = m.on_command(answer(&id, &[("q1", &["Purple"])]));
        assert!(step.events.iter().any(
            |e| matches!(e, AgentEvent::Notice { text } if text.contains("could not be sent"))
        ));
        // At exit a silent answer settles nothing it never showed.
        let mut m = agy_standalone();
        send(&mut m, "ask me");
        let (id, _) = question_request(&m.on_frame(&interaction(4)));
        m.on_command(answer(&id, &[("q1", &["Purple"])]));
        assert!(!m
            .drain_pending()
            .iter()
            .any(|e| matches!(e, AgentEvent::UserMessageUpdate { .. })));
    }
    #[test]
    fn agy_acp_steers_a_running_turn_and_falls_back_to_the_queue() {
        let mut m = agy_cli();
        assert!(m.caps.commands.contains(&"send_if_running".into()));
        assert!(!agy_standalone()
            .caps
            .commands
            .contains(&"send_if_running".into()));
        let turn = send(&mut m, "long job");
        let first = turn.outbound[0]["id"].clone();
        // Sent mid-turn: a second prompt at once, echoed waiting, not after the turn.
        let steer = send(&mut m, "also banana");
        assert_eq!(steer.outbound[0]["method"], "session/prompt");
        let steer_id = steer.outbound[0]["id"].clone();
        let id = match &steer.events[..] {
            [AgentEvent::UserMessage {
                id: Some(id),
                queued: true,
                after_turn: false,
                ..
            }] => id.clone(),
            other => panic!("{other:?}"),
        };
        // The running prompt answers end_turn: the agent took the message and
        // the steer request is now the turn's active prompt, so a second
        // mid-turn message can steer into the same turn too (Pass 73).
        let handed = m.on_frame(&json!({"id":first,"result":{"stopReason":"end_turn"}}));
        assert!(
            matches!(&handed.events[..], [AgentEvent::UserMessageUpdate { id: key, state: UserMessageState::Sent }] if key == &id),
            "{:?}",
            handed.events
        );
        assert!(m.turn.is_some());
        let steer2 = send(&mut m, "also papaya");
        assert_eq!(steer2.outbound[0]["method"], "session/prompt");
        let steer2_id = steer2.outbound[0]["id"].clone();
        let id2 = match &steer2.events[..] {
            [AgentEvent::UserMessage {
                id: Some(id),
                queued: true,
                after_turn: false,
                ..
            }] => id.clone(),
            other => panic!("{other:?}"),
        };
        // While steer2's hand-off is still unsettled, a third message waits in the queue.
        let waiting = send(&mut m, "then this");
        assert!(waiting.outbound.is_empty());
        let handed2 = m.on_frame(&json!({"id":steer_id,"result":{"stopReason":"end_turn"}}));
        assert!(
            matches!(&handed2.events[..], [AgentEvent::UserMessageUpdate { id: key, state: UserMessageState::Sent }] if key == &id2),
            "{:?}",
            handed2.events
        );
        assert!(m.turn.is_some());
        let done = m.on_frame(&json!({"id":steer2_id,"result":{"stopReason":"end_turn"}}));
        assert!(done
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::TurnCompleted { .. })));
        assert_eq!(done.outbound[0]["params"]["prompt"][0]["text"], "then this");

        // Refused (an approval was opening): it waits for the turn's end.
        let mut m = agy_cli();
        let turn = send(&mut m, "job");
        let steer = send(&mut m, "later please");
        let refused = m.on_frame(&json!({"id":steer.outbound[0]["id"],"error":{"code":-32603,"message":"the running prompt is waiting for a permission or question answer"}}));
        assert!(refused.events.is_empty() && refused.outbound.is_empty());
        let ended =
            m.on_frame(&json!({"id":turn.outbound[0]["id"],"result":{"stopReason":"end_turn"}}));
        assert_eq!(
            ended.outbound[0]["params"]["prompt"][0]["text"],
            "later please"
        );
        // A refused SendIfRunning missed its turn.
        let mut m = agy_cli();
        send(&mut m, "job");
        let step = m.on_command(AgentCommand::SendIfRunning {
            id: "agent-1".into(),
            blocks: vec![ContentBlock::Text { text: "hi".into() }],
        });
        let refused = m.on_frame(&json!({"id":step.outbound[0]["id"],"error":{"message":"busy"}}));
        assert!(
            matches!(&refused.events[..], [AgentEvent::UserMessageUpdate { id, state: UserMessageState::Dropped }] if id == "agent-1")
        );
        // While an approval is open nothing is steered; the standalone never steers.
        let mut m = agy_cli();
        send(&mut m, "job");
        m.on_frame(&permission(json!(3)));
        assert!(send(&mut m, "wait").outbound.is_empty());
        let mut s = agy_standalone();
        send(&mut s, "job");
        let queued = send(&mut s, "wait");
        assert!(queued.outbound.is_empty());
        assert!(matches!(
            &queued.events[..],
            [AgentEvent::UserMessage {
                queued: true,
                after_turn: true,
                ..
            }]
        ));
        assert!(matches!(
            &s.on_command(AgentCommand::SendIfRunning {
                id: "x".into(),
                blocks: vec![]
            })
            .events[..],
            [AgentEvent::UserMessageUpdate {
                state: UserMessageState::Dropped,
                ..
            }]
        ));
    }
    #[test]
    fn antigravity_servers_are_told_apart_by_name_and_version() {
        use std::path::Path;
        assert!(is_agy_standalone_server(Path::new(
            "/a/1.4.5/agy_acp_server.par"
        )));
        assert!(is_agy_standalone_server(Path::new("/x/bin/agy-acp")));
        assert!(!is_agy_standalone_server(Path::new("/x/bin/agy")));
        assert!(agy_version_at_least("1.5.15", AGY_CLI_CHAT_MIN));
        assert!(agy_version_at_least("agy 1.6.0 (abc)", AGY_CLI_CHAT_MIN));
        assert!(!agy_version_at_least("1.5.12", AGY_CLI_CHAT_MIN));
        assert!(!agy_version_at_least("1.5.15-rc1", AGY_CLI_CHAT_MIN));
        assert!(!agy_version_at_least("unknown", AGY_CLI_CHAT_MIN));
        const {
            assert!(
                ANTIGRAVITY_CLI.elicitation
                    && !ANTIGRAVITY.elicitation
                    && !GROK.elicitation
                    && !CURSOR.elicitation
            )
        };
        assert_eq!(ANTIGRAVITY_CLI.kind, ANTIGRAVITY.kind);
    }

    #[cfg(unix)] // the fake agent is a /bin/sh script
    #[tokio::test]
    async fn mcp_registration_retry_preserves_resume_and_the_other_server() {
        let refusals = [
            (
                GROK,
                json!({"code":-32602,"message":"Invalid params",
                    "data":"data did not match any variant of untagged enum McpServer at line 1 column 256"}),
            ),
            (
                CURSOR,
                json!({"code":-32603,"message":"Internal error",
                    "data":[{"code":"invalid_union","path":["mcpServers",0]}]}),
            ),
        ];
        let cwd = chimaera_core::test_support::temp_path("chimaera-acp-mcp-retry");
        std::fs::create_dir_all(&cwd).unwrap();
        let fake = r#"
            read -r request
            printf '%s\n' '{"id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}'
            read -r request
            printf '%s\n' '{"id":2,"result":{}}'
            read -r request
            case "$request" in *'"name":"chimaera"'*) ;; *) exit 1 ;; esac
            printf '%s\n' "$1"
            read -r request
            case "$request" in *'"name":"chimaera"'*) exit 2 ;; esac
            case "$request" in *'"method":"session/load"'*'"name":"other"'*'"sessionId":"native"'*) ;; *) exit 3 ;; esac
            printf '%s\n' '{"id":4,"result":{"sessionId":"native"}}'
        "#;
        for (driver, error) in refusals {
            let child = crate::ndjson::JsonlChild::spawn(
                "/bin/sh",
                &[
                    "-c".into(),
                    fake.into(),
                    "fake-acp".into(),
                    json!({"id":3,"error":error}).to_string(),
                ],
                &cwd,
                &[],
                &[],
            )
            .unwrap();
            let (mut sink, mut stream, guard) = child.split();
            let mut spec = SpawnSpec::new("mcp", Vec::new(), cwd.to_path_buf());
            spec.pinned_native_id = Some("native".into());
            spec.mcp_servers = vec![
                json!({"type":"http","name":"chimaera","url":"http://127.0.0.1:1","headers":[]}),
                json!({"name":"other","command":"other","args":[],"env":[]}),
            ];
            spec.mcp_auto_approve = Some(consent(None));
            let (progress, _events) = tokio::sync::mpsc::channel(8);
            let opened = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                driver.handshake(&mut sink, &mut stream, &spec, &progress),
            )
            .await
            .expect("ACP handshake stalled")
            .unwrap();
            assert!(opened.mapper.mcp_auto_approve.is_none());
            // A later always-approve `session/resume` re-states what was opened.
            assert_eq!(
                opened.mapper.mcp_servers,
                json!([{"name":"other","command":"other","args":[],"env":[]}])
            );
            assert!(opened.initial.iter().flat_map(|step| &step.events).any(|event| {
                matches!(event, AgentEvent::Notice { text } if text.contains("opened this chat without Chimaera MCP tools"))
            }));
            drop(sink);
            guard.shutdown(std::time::Duration::from_secs(1)).await;
        }
    }

    #[test]
    fn mcp_registration_rejects_only_request_errors_about_mcp() {
        for unrelated in [
            json!({"code":-32602,"message":"Invalid params","data":"invalid cwd"}),
            json!({"code":-32603,"data":[{"code":"invalid_union","path":["cwd"]}]}),
            json!({"code":-32603,"data":[{"code":"invalid_union","path":["mcpServers",0]},
                {"code":"invalid_union","path":["cwd"]}]}),
        ] {
            assert!(!rejects_mcp_registration(&unrelated));
        }
    }

    /// `agy acp` 1.5.26 offers only Allow and Deny for an MCP tool, so the
    /// card adds "Allow for this session": choosing it answers the agent's
    /// `allow_once`, and every later ask for that server and tool is
    /// answered the same way without a card. Allow once remembers nothing;
    /// a reworded title, a shell command and an agent's own `allow_always`
    /// get no added option.
    #[test]
    fn mcp_ask_without_lasting_allow_offers_allow_for_this_session() {
        let mut m = agy_cli();
        let perm = |id: u64, server: &str, tool: &str, title: &str| {
            json!({"jsonrpc":"2.0","id":id,"method":"session/request_permission","params":{
                "sessionId":"session",
                "toolCall":{"toolCallId":format!("call_{id}"),"name":"call_mcp_tool","kind":"execute","status":"pending","title":title,
                    "rawInput":{"ServerName":server,"ToolName":tool,"Arguments":{}}},
                "options":[{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"deny","name":"Deny","kind":"reject_once"}]}})
        };
        let options_of = |step: &DriverStep| match step.events.as_slice() {
            [AgentEvent::PermissionRequest { options, .. }] => options.clone(),
            other => panic!("expected one permission request, got {other:?}"),
        };
        let decide = |m: &mut AcpMapper, id: u64, option: &str| {
            m.on_command(AgentCommand::Permission {
                request_id: id.to_string(),
                option_id: option.into(),
                destination: None,
                feedback: None,
            })
        };

        let first = m.on_frame(&perm(
            1,
            "chimaera",
            "browser_click",
            "MCP Tool browser_click",
        ));
        assert!(options_of(&first)
            .iter()
            .any(|o| o.id == SESSION_ALLOW_OPTION
                && o.kind == PermissionOptionKind::AllowAlways
                && o.label == "Allow for this session"));
        let chosen = decide(&mut m, 1, SESSION_ALLOW_OPTION);
        assert!(selected_with(&chosen, 1, "allow"));
        assert!(
            chosen.events.iter().any(|e| matches!(e,
            AgentEvent::PermissionResolved { option_id, .. } if option_id == SESSION_ALLOW_OPTION))
        );

        // The same tool again: answered with no card.
        let again = m.on_frame(&perm(
            2,
            "chimaera",
            "browser_click",
            "MCP Tool browser_click",
        ));
        assert!(again.events.is_empty());
        assert!(selected_with(&again, 2, "allow"));

        // Another tool, or the same name on another server, still asks.
        for (id, server, tool) in [
            (3, "chimaera", "browser_navigate"),
            (4, "other", "browser_click"),
        ] {
            let ask = m.on_frame(&perm(id, server, tool, &format!("MCP Tool {tool}")));
            assert!(ask.outbound.is_empty());
            assert!(options_of(&ask)
                .iter()
                .any(|o| o.id == SESSION_ALLOW_OPTION));
        }
        // Allow once remembers nothing.
        assert!(selected_with(&decide(&mut m, 3, "allow"), 3, "allow"));
        let ask = m.on_frame(&perm(
            5,
            "chimaera",
            "browser_navigate",
            "MCP Tool browser_navigate",
        ));
        assert!(ask.outbound.is_empty());

        // A reworded title is not the pinned shape: no added option, and
        // the allowed tool's consent does not reach it.
        let spoof = m.on_frame(&perm(
            6,
            "chimaera",
            "browser_click",
            "MCP Tool something_else",
        ));
        assert!(spoof.outbound.is_empty());
        assert!(options_of(&spoof)
            .iter()
            .all(|o| o.id != SESSION_ALLOW_OPTION));
        // A shell command gets no added option.
        let shell = m.on_frame(&json!({"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{
            "sessionId":"session","toolCall":{"toolCallId":"call_7","name":"run_command","kind":"execute","title":"ls"},
            "options":[{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"deny","name":"Deny","kind":"reject_once"}]}}));
        assert!(options_of(&shell)
            .iter()
            .all(|o| o.id != SESSION_ALLOW_OPTION));
        // The session option is not answerable on an ask that lacks it.
        let refused = decide(&mut m, 7, SESSION_ALLOW_OPTION);
        assert!(refused.outbound.is_empty() && refused.events.is_empty());

        // Cards already open for the same tool are answered by the same
        // consent; another tool's card stays open.
        let mut m = agy_cli();
        for (id, tool) in [
            (10, "browser_type"),
            (11, "browser_type"),
            (12, "browser_press"),
        ] {
            m.on_frame(&perm(id, "chimaera", tool, &format!("MCP Tool {tool}")));
        }
        let both = decide(&mut m, 10, SESSION_ALLOW_OPTION);
        assert_eq!(both.outbound.len(), 2);
        assert!(both
            .outbound
            .iter()
            .all(|f| f["result"]["outcome"]["optionId"] == "allow"));
        assert!(both.outbound.iter().any(|f| f["id"] == 11));
        assert!(both.events.iter().any(|e| matches!(e,
            AgentEvent::PermissionResolved { request_id, option_id } if request_id == "11" && option_id == "allow")));
        assert!(m.asks.contains_key("12") && !m.asks.contains_key("11"));

        // An agent option carrying the reserved id is dropped, so it can
        // never be chosen as Chimaera's own.
        let mut m = agy_cli();
        let squat = m.on_frame(&json!({"jsonrpc":"2.0","id":20,"method":"session/request_permission","params":{
            "sessionId":"session","toolCall":{"toolCallId":"call_20","name":"run_command","kind":"execute","title":"ls"},
            "options":[{"optionId":SESSION_ALLOW_OPTION,"name":"Sure","kind":"allow_once"},{"optionId":"deny","name":"Deny","kind":"reject_once"}]}}));
        assert!(options_of(&squat)
            .iter()
            .all(|o| o.id != SESSION_ALLOW_OPTION));
        let refused = decide(&mut m, 20, SESSION_ALLOW_OPTION);
        assert!(refused.outbound.is_empty() && m.asks.contains_key("20"));

        // An agent that offers its own lasting allow keeps it (agy-acp 1.2.1).
        let mut legacy = mapper();
        legacy.kind = ANTIGRAVITY.kind;
        let own = legacy.on_frame(&json!({"jsonrpc":"2.0","id":8,"method":"session/request_permission","params":{
            "sessionId":"session","toolCall":{"toolCallId":"c8","kind":"other","status":"pending","title":"chimaera_browser_click",
                "_meta":{"mcp":{"tool":"browser_click","server":"chimaera"},"is_mcp_tool_call":true}},
            "options":[{"optionId":"allow_always","name":"Allow Always","kind":"allow_always"},{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"deny","name":"Deny","kind":"reject_once"}]}}));
        assert!(options_of(&own)
            .iter()
            .all(|o| o.id != SESSION_ALLOW_OPTION));
    }

    /// `agy acp` 1.5.26 wraps client MCP calls in `call_mcp_tool` with
    /// `rawInput {ServerName, ToolName}` and `title: "MCP Tool <ToolName>"`
    /// (Pass 73): pre-approved chimaera tools answer `allow_once` silently,
    /// unlisted tools or mismatched titles still prompt, `update_plan` and
    /// `open_items` draw no row, and ordinary MCP calls format cleanly.
    #[test]
    fn agy_cli_call_mcp_tool_pre_approves_hides_and_formats_rows() {
        let mut m = agy_cli();
        m.mcp_auto_approve = Some(consent(Some(&["notify", "browser_snapshot"])));
        let perm = |server: &str, tool: &str, title: &str| {
            json!({
                "jsonrpc": "2.0",
                "id": "1",
                "method": "session/request_permission",
                "params": {
                    "sessionId": "session",
                    "toolCall": {
                        "toolCallId": "call_1",
                        "name": "call_mcp_tool",
                        "kind": "execute",
                        "status": "pending",
                        "title": title,
                        "rawInput": {
                            "ServerName": server,
                            "ToolName": tool,
                            "Arguments": {}
                        }
                    },
                    "options": [
                        {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                        {"optionId": "deny", "name": "Deny", "kind": "reject_once"}
                    ]
                }
            })
        };
        // Listed chimaera tool with exact pinned title: answered allow_once silently.
        let ok = m.on_frame(&perm("chimaera", "notify", "MCP Tool notify"));
        assert!(ok.events.is_empty());
        assert_eq!(ok.outbound[0]["result"]["outcome"]["optionId"], "allow");
        let snap = m.on_frame(&perm(
            "chimaera",
            "browser_snapshot",
            "MCP Tool browser_snapshot",
        ));
        assert!(snap.events.is_empty());
        assert_eq!(snap.outbound[0]["result"]["outcome"]["optionId"], "allow");

        // Spoofed title, unlisted tool, or foreign server: surfaces a permission card.
        for frame in [
            perm("chimaera", "notify", "MCP Tool something_else"),
            perm("chimaera", "browser_click", "MCP Tool browser_click"),
            perm("other", "notify", "MCP Tool notify"),
        ] {
            let ask = m.on_frame(&frame);
            assert!(ask.outbound.is_empty());
            assert!(matches!(
                ask.events.first(),
                Some(AgentEvent::PermissionRequest { .. })
            ));
        }

        // Hidden chimaera calls (`update_plan`, `open_items`) draw no row.
        for hidden in ["update_plan", "open_items"] {
            let start = m.on_frame(&update(json!({
                "sessionUpdate": "tool_call",
                "toolCallId": format!("h-{hidden}"),
                "name": "call_mcp_tool",
                "kind": "execute",
                "title": format!("MCP Tool {hidden}"),
                "status": "in_progress",
                "rawInput": {"ServerName": "chimaera", "ToolName": hidden, "Arguments": {}}
            })));
            assert!(start.events.is_empty(), "{hidden} start must stay hidden");
            let end = m.on_frame(&update(json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": format!("h-{hidden}"),
                "name": "call_mcp_tool",
                "status": "completed"
            })));
            assert!(end.events.is_empty(), "{hidden} end must stay hidden");
        }

        // Ordinary MCP call row formats as `<server>: <tool>` with `ToolKind::Other`.
        let row = m.on_frame(&update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "m-1",
            "name": "call_mcp_tool",
            "kind": "execute",
            "title": "MCP Tool notify",
            "status": "in_progress",
            "rawInput": {"ServerName": "chimaera", "ToolName": "notify", "Arguments": {"text": "hi"}}
        })));
        assert_eq!(
            tool_row(&row),
            ("chimaera: notify".into(), ToolKind::Other, None)
        );
    }

    /// `agy acp` 1.5.16+ emits its built-in `update_steps` as a `tool_call`
    /// (`rawInput.steps: [{title, status}]`, Pass 73): maps straight to
    /// `AgentEvent::Plan`, omits `skipped` steps, draws no transcript row, and
    /// does not duplicate the plan on the trailing `tool_call_update`.
    #[test]
    fn agy_cli_update_steps_maps_to_plan_card_and_draws_no_row() {
        let mut m = agy_cli();
        let steps = json!([
            {"title": "Inspect wire", "status": "done"},
            {"title": "Wire mapper", "status": "in_progress"},
            {"title": "Drop unused step", "status": "skipped"},
            {"title": "Verify live", "status": "pending"},
            {"title": "Retry failed step", "status": "failed"}
        ]);
        let start = m.on_frame(&update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "call_steps_1",
            "name": "update_steps",
            "kind": "other",
            "title": "Run update_steps",
            "status": "in_progress",
            "rawInput": {"steps": steps}
        })));
        assert_eq!(start.events.len(), 1);
        match &start.events[0] {
            AgentEvent::Plan { entries } => {
                let got: Vec<(&str, PlanStatus)> = entries
                    .iter()
                    .map(|e| (e.content.as_str(), e.status))
                    .collect();
                assert_eq!(
                    got,
                    vec![
                        ("Inspect wire", PlanStatus::Done),
                        ("Wire mapper", PlanStatus::InProgress),
                        ("Verify live", PlanStatus::Todo),
                        ("Retry failed step", PlanStatus::Todo),
                    ]
                );
            }
            other => panic!("expected Plan, got {other:?}"),
        }
        // Trailing completion update emits neither a duplicate Plan nor a tool row.
        let end = m.on_frame(&update(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "call_steps_1",
            "name": "update_steps",
            "status": "completed",
            "rawInput": {"steps": steps}
        })));
        assert!(end.events.is_empty());
    }

    /// Launch-gated Full access (#527): `ANTIGRAVITY_CLI` and `CURSOR` append
    /// `ACP_BYPASS_MODE` ("Full access") beside their native modes, and when
    /// `launch_bypass_active` is set, `Init`, `config_option_update`, and
    /// `current_mode_update` keep Full access shown instead of snapping back.
    #[test]
    fn acp_launch_bypass_advertises_full_access_and_pins_mode_when_active() {
        let session = json!({
            "sessionId": "session",
            "modes": {
                "currentModeId": "default",
                "availableModes": [
                    {"id": "default", "name": "Default"},
                    {"id": "auto", "name": "Auto"},
                    {"id": "plan", "name": "Plan"}
                ]
            },
            "configOptions": [{
                "id": "mode",
                "category": "mode",
                "type": "select",
                "currentValue": "default",
                "options": [
                    {"value": "default", "name": "Default"},
                    {"value": "auto", "name": "Auto"},
                    {"value": "plan", "name": "Plan"}
                ]
            }]
        });
        let mut m = AcpMapper::new("session".into(), &json!({}), &session, ANTIGRAVITY_CLI.kind);
        m.launch_bypass_active = true;
        m.adopt(&ANTIGRAVITY_CLI);
        let ids: Vec<_> = m.modes.iter().map(|mode| mode.id.as_str()).collect();
        assert_eq!(ids, ["default", "auto", "plan", ACP_BYPASS_MODE]);
        assert_eq!(
            m.modes.last().map(|mode| mode.label.as_str()),
            Some(NO_PROMPT_MODE_LABEL)
        );
        assert_eq!(m.mode.as_deref(), Some(ACP_BYPASS_MODE));

        // Server's native `current_mode_update` does not drop Full access.
        let upd = m.on_frame(&update(json!({
            "sessionUpdate": "current_mode_update",
            "currentModeId": "default"
        })));
        assert!(upd.events.is_empty());
        assert_eq!(m.mode.as_deref(), Some(ACP_BYPASS_MODE));

        // `config_option_update` keeps Full access listed and active.
        let cfg = m.on_frame(&update(json!({
            "sessionUpdate": "config_option_update",
            "configOptions": session["configOptions"]
        })));
        assert!(!cfg
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::ModeChanged { .. })));
        assert_eq!(m.mode.as_deref(), Some(ACP_BYPASS_MODE));
        assert!(m.modes.iter().any(|mode| mode.id == ACP_BYPASS_MODE));
    }

    /// Grok with its interject switch on, as it ships once the unprobed
    /// cases have run live (Pass 85).
    const GROK_INTERJECTS: AcpAdapter = AcpAdapter {
        interjects: true,
        ..GROK
    };
    /// A Grok 1.0.106 session as the handshake leaves it: `session/resume`
    /// advertised, the always-approve command listed, opened in `/work/ws`
    /// with one MCP server, interjecting.
    fn grok() -> AcpMapper {
        let init = json!({"agentCapabilities":{"loadSession":true,
            "promptCapabilities":{"image":true,"audio":false,"embeddedContext":true},
            "sessionCapabilities":{"list":{},"resume":{},"close":{}}}});
        let mut m = AcpMapper::new("session".into(), &init, &json!({}), GROK.kind);
        m.cwd = "/work/ws".into();
        m.mcp_servers =
            json!([{"type":"http","name":"chimaera","url":"http://127.0.0.1:1/mcp","headers":[]}]);
        m.adopt(&GROK_INTERJECTS);
        m.offer_grok_modes(GROK.kind);
        commands(&mut m, &["compact", "always-approve"]);
        m
    }
    /// The shipped Grok does not interject yet: a mid-turn message waits
    /// for the turn's end, and agents' messages are not offered mid-turn.
    #[test]
    fn shipped_grok_queues_mid_turn_messages() {
        let mut m = AcpMapper::new("session".into(), &json!({}), &json!({}), GROK.kind);
        m.adopt(&GROK);
        assert!(!m.caps.commands.contains(&"send_if_running".into()));
        let turn = send(&mut m, "job");
        let later = send(&mut m, "later");
        assert!(later.outbound.is_empty());
        let ended =
            m.on_frame(&json!({"id":turn.outbound[0]["id"],"result":{"stopReason":"end_turn"}}));
        let next = ended
            .outbound
            .iter()
            .find(|f| f["method"] == "session/prompt")
            .expect("the message goes as the next prompt");
        assert_eq!(next["params"]["prompt"][0]["text"], "later");
    }
    /// The interject's echo and answer can both come after the turn ended
    /// (live order: turn end, echo, answer): the message is Grok's, and what
    /// queued behind it goes at once. An answer that never comes is waited
    /// for a bounded time; two messages with one text keep their own echoes.
    #[test]
    fn grok_interject_answered_after_the_turn_never_stalls_the_queue() {
        let mut m = grok();
        let turn = send(&mut m, "job");
        let steer = send(&mut m, "first");
        let behind = send(&mut m, "second");
        assert!(behind.outbound.is_empty());
        let ended =
            m.on_frame(&json!({"id":turn.outbound[0]["id"],"result":{"stopReason":"end_turn"}}));
        assert!(ended
            .outbound
            .iter()
            .all(|f| f["method"] != "session/prompt"));
        let echoed = m.on_frame(&interjection("first"));
        let next = echoed
            .outbound
            .iter()
            .find(|f| f["method"] == "session/prompt")
            .expect("the queue moves on the echo");
        assert_eq!(next["params"]["prompt"][0]["text"], "second");
        assert_eq!(next["params"]["prompt"].as_array().unwrap().len(), 1);
        let answered = m.on_frame(
            &json!({"id":steer.outbound[0]["id"],"result":{"result":{"status":"queued"}}}),
        );
        assert!(answered.outbound.is_empty() && answered.events.is_empty());

        // No answer at all: after the bounded wait it is held, never re-sent.
        let mut m = grok();
        let turn = send(&mut m, "job");
        let steer = send(&mut m, "first");
        send(&mut m, "second");
        m.on_frame(&json!({"id":turn.outbound[0]["id"],"result":{"stopReason":"end_turn"}}));
        let since = m.interject_wait.expect("waiting for the answer");
        assert!(m.interject_watchdog(since).outbound.is_empty());
        let moved = m.interject_watchdog(since + INTERJECT_ANSWER_WAIT);
        let next = moved
            .outbound
            .iter()
            .find(|f| f["method"] == "session/prompt")
            .expect("the queue moves on");
        assert_eq!(next["params"]["prompt"][0]["text"], "second");
        assert!(m.steer.is_none() && m.grok_held.len() == 1);
        let late = m.on_frame(
            &json!({"id":steer.outbound[0]["id"],"result":{"result":{"status":"queued"}}}),
        );
        assert!(late.outbound.is_empty() && late.events.is_empty());

        // The same text twice: the first's echo after its own answer is its
        // own, and leaves the second in flight.
        let mut m = grok();
        send(&mut m, "job");
        let one = send(&mut m, "again");
        m.on_frame(&json!({"id":one.outbound[0]["id"],"result":{"result":{"status":"queued"}}}));
        let two = send(&mut m, "again");
        assert_eq!(two.outbound[0]["method"], "_x.ai/interject");
        m.on_frame(&interjection("again"));
        assert!(m.steer.is_some() && m.grok_held.len() == 1);
        m.on_frame(&interjection("again"));
        assert!(m.steer.is_none() && m.grok_held.len() == 2);
    }
    fn interjection(text: &str) -> Value {
        json!({"jsonrpc":"2.0","method":"_x.ai/session/interjection","params":{"sessionId":"session","text":text}})
    }
    fn chunk(kind: &str, text: &str) -> Value {
        update(json!({"sessionUpdate":kind,"content":{"type":"text","text":text}}))
    }
    fn response_completed() -> Value {
        json!({"jsonrpc":"2.0","method":"_x.ai/session_notification","params":{"sessionId":"session",
            "update":{"sessionUpdate":"response_completed","usage":{"input_tokens":1,"output_tokens":1}}}})
    }
    fn sent_ids(step: &DriverStep) -> Vec<String> {
        step.events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::UserMessageUpdate {
                    id,
                    state: UserMessageState::Sent,
                } => Some(id.clone()),
                _ => None,
            })
            .collect()
    }
    fn echo_id(step: &DriverStep) -> String {
        match &step.events[..] {
            [AgentEvent::UserMessage {
                id: Some(id),
                queued: true,
                after_turn: false,
                ..
            }] => id.clone(),
            other => panic!("{other:?}"),
        }
    }
    /// Live 1.0.106 (Pass 85): `_x.ai/interject {sessionId, text}` while a
    /// turn runs answers `{result: {status: "queued"}}` and Grok echoes the
    /// text as `_x.ai/session/interjection`; the next model call reads it.
    #[test]
    fn grok_interjects_a_running_turn_and_falls_back_to_the_queue() {
        let mut m = grok();
        assert!(m.caps.commands.contains(&"send_if_running".into()));
        let turn = send(&mut m, "Run exactly `sleep 10`, then reply FIRST.");
        let steer = send(&mut m, "Also end your reply with the word MANGO.");
        assert_eq!(steer.outbound.len(), 1);
        assert_eq!(steer.outbound[0]["method"], "_x.ai/interject");
        assert_eq!(
            steer.outbound[0]["params"],
            json!({"sessionId":"session","text":"Also end your reply with the word MANGO."})
        );
        let id = echo_id(&steer);
        // The echo only acknowledges the queueing: taken during the shell
        // call (no model call streaming), the bubble stays queued.
        let echoed = m.on_frame(&interjection("Also end your reply with the word MANGO."));
        assert!(echoed.events.is_empty());
        assert!(m.steer.is_none() && m.grok_held.len() == 1);
        let answered = m.on_frame(
            &json!({"jsonrpc":"2.0","id":steer.outbound[0]["id"],"result":{"result":{"status":"queued"}}}),
        );
        assert!(answered.events.is_empty() && answered.outbound.is_empty());
        // The next model call reads it (live: its first thought names it).
        let read = m.on_frame(&chunk("agent_thought_chunk", "The user wants"));
        assert_eq!(sent_ids(&read), [id]);
        assert!(m.grok_held.is_empty());
        m.on_frame(&response_completed());
        // The same turn ends: no prompt of the interjection's own follows.
        let done =
            m.on_frame(&json!({"id":turn.outbound[0]["id"],"result":{"stopReason":"end_turn"}}));
        assert!(done
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::TurnCompleted { .. })));
        assert!(done
            .outbound
            .iter()
            .all(|f| f["method"] != "session/prompt"));
        assert!(m.steer.is_none() && m.queue.is_empty());

        // Taken while the final reply streams: that model call did not read
        // it; the one after its `response_completed` does.
        let mut m = grok();
        let turn = send(&mut m, "count to 300");
        m.on_frame(&chunk("agent_message_chunk", "1 2 3"));
        let steer = send(&mut m, "then MANGO");
        let id = echo_id(&steer);
        m.on_frame(&json!({"id":steer.outbound[0]["id"],"result":{"result":{"status":"queued"}}}));
        assert!(m
            .on_frame(&chunk("agent_message_chunk", " 4 5"))
            .events
            .is_empty());
        assert!(m.on_frame(&response_completed()).events.is_empty());
        let read = m.on_frame(&chunk("agent_thought_chunk", "MANGO"));
        assert_eq!(sent_ids(&read), [id]);
        m.on_frame(&json!({"id":turn.outbound[0]["id"],"result":{"stopReason":"end_turn"}}));

        // Stopped after Grok took it: Grok keeps it for the next prompt, so
        // it is never sent again; the next turn's model call reads it.
        let mut m = grok();
        let turn = send(&mut m, "job");
        m.on_frame(&chunk("agent_message_chunk", "working"));
        let steer = send(&mut m, "first");
        let first = echo_id(&steer);
        m.on_frame(&interjection("first"));
        m.on_command(AgentCommand::Interrupt);
        let stopped =
            m.on_frame(&json!({"id":turn.outbound[0]["id"],"result":{"stopReason":"cancelled"}}));
        assert!(sent_ids(&stopped).is_empty());
        assert!(stopped
            .outbound
            .iter()
            .all(|f| f["method"] != "session/prompt"));
        assert!(m.queue.is_empty() && m.grok_held.len() == 1);
        let next = send(&mut m, "second");
        let texts: Vec<_> = next.outbound[0]["params"]["prompt"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["text"].as_str().unwrap())
            .collect();
        assert_eq!(texts, ["second"], "never sent twice");
        let read = m.on_frame(&chunk("agent_thought_chunk", "first, then second"));
        assert_eq!(sent_ids(&read), [first]);

        // Another client's interjection with other text is not ours.
        let mut m = grok();
        send(&mut m, "job");
        send(&mut m, "mine");
        assert!(m.on_frame(&interjection("theirs")).events.is_empty());
        assert!(m.steer.is_some() && m.grok_held.is_empty());

        // The turn ends before Grok answers the interject: the next prompt
        // waits for that answer, which says Grok holds it.
        let mut m = grok();
        let turn = send(&mut m, "job");
        let steer = send(&mut m, "late");
        let queued = send(&mut m, "after");
        assert!(queued.outbound.is_empty());
        let ended =
            m.on_frame(&json!({"id":turn.outbound[0]["id"],"result":{"stopReason":"end_turn"}}));
        assert!(ended
            .outbound
            .iter()
            .all(|f| f["method"] != "session/prompt"));
        let answered = m.on_frame(
            &json!({"id":steer.outbound[0]["id"],"result":{"result":{"status":"queued"}}}),
        );
        let next = answered
            .outbound
            .iter()
            .find(|f| f["method"] == "session/prompt")
            .expect("the queued message goes once the answer is in");
        assert_eq!(next["params"]["prompt"][0]["text"], "after");
        assert_eq!(next["params"]["prompt"].as_array().unwrap().len(), 1);
        // A held interjection dies with the process, settled.
        let left = m.drain_pending();
        assert!(left.iter().any(|e| matches!(
            e,
            AgentEvent::UserMessageUpdate {
                state: UserMessageState::Dropped,
                ..
            }
        )));

        // An answer other than "queued" is a refusal too.
        let mut m = grok();
        let turn = send(&mut m, "job");
        let steer = send(&mut m, "x");
        m.on_frame(
            &json!({"id":steer.outbound[0]["id"],"result":{"result":{"status":"rejected"}}}),
        );
        assert!(m.steer.is_none() && m.queue.len() == 1);
        m.on_frame(&json!({"id":turn.outbound[0]["id"],"result":{"stopReason":"end_turn"}}));

        // An image cannot ride an interjection: it keeps the queue.
        let mut m = grok();
        send(&mut m, "job");
        let image = m.on_command(AgentCommand::Send {
            blocks: vec![
                ContentBlock::Text { text: "see".into() },
                ContentBlock::Image {
                    media_type: "image/png".into(),
                    data: "AAAA".into(),
                    path: None,
                },
            ],
        });
        assert!(image.outbound.is_empty());
        assert!(matches!(
            &image.events[..],
            [AgentEvent::UserMessage {
                queued: true,
                after_turn: true,
                ..
            }]
        ));
        // ... and a SendIfRunning with one misses the turn at once.
        let dropped = m.on_command(AgentCommand::SendIfRunning {
            id: "agent-1".into(),
            blocks: vec![ContentBlock::Image {
                media_type: "image/png".into(),
                data: "AAAA".into(),
                path: None,
            }],
        });
        assert!(
            matches!(&dropped.events[..], [AgentEvent::UserMessageUpdate { id, state: UserMessageState::Dropped }] if id == "agent-1")
        );

        // A SendIfRunning interjects; refused, it is dropped, never queued.
        let mut m = grok();
        send(&mut m, "job");
        let step = m.on_command(AgentCommand::SendIfRunning {
            id: "agent-2".into(),
            blocks: vec![ContentBlock::Text { text: "hi".into() }],
        });
        assert_eq!(step.outbound[0]["method"], "_x.ai/interject");
        let refused = m.on_frame(&json!({"id":step.outbound[0]["id"],"error":{"message":"busy"}}));
        assert!(
            matches!(&refused.events[..], [AgentEvent::UserMessageUpdate { id, state: UserMessageState::Dropped }] if id == "agent-2")
        );
        assert!(m.queue.is_empty());

        // While an approval is open nothing interjects; idle, a send is a turn.
        let mut m = grok();
        send(&mut m, "job");
        m.on_frame(&permission(json!(3)));
        assert!(send(&mut m, "wait").outbound.is_empty());
        let mut m = grok();
        assert_eq!(
            send(&mut m, "hello").outbound[0]["method"],
            "session/prompt"
        );
        // Other agents' interjection echoes are not read as one.
        let mut c = AcpMapper::new("session".into(), &json!({}), &json!({}), CURSOR.kind);
        c.adopt(&CURSOR);
        send(&mut c, "job");
        assert!(send(&mut c, "wait").outbound.is_empty());
        assert!(c.on_frame(&interjection("wait")).events.is_empty());
    }
    /// Live 1.0.106 (Pass 85): `session/resume {sessionId, cwd, mcpServers,
    /// _meta: {yoloMode}}` on the open session switches always-approve, mid-turn
    /// too, answered at once; `_x.ai/sessions/changed` reports `yolo`.
    #[test]
    fn grok_always_approve_switches_by_resume_without_waiting_for_the_turn() {
        let mut m = grok();
        let turn = send(&mut m, "job");
        let step = m.on_command(AgentCommand::SetMode {
            mode_id: "always-approve".into(),
        });
        assert!(
            step.events.is_empty(),
            "no between-turns notice: {:?}",
            step.events
        );
        assert_eq!(step.outbound.len(), 1);
        assert_eq!(step.outbound[0]["method"], "session/resume");
        assert_eq!(
            step.outbound[0]["params"],
            json!({"sessionId":"session","cwd":"/work/ws",
                "mcpServers":[{"type":"http","name":"chimaera","url":"http://127.0.0.1:1/mcp","headers":[]}],
                "_meta":{"yoloMode":true}})
        );
        // A report while the switch is out says nothing.
        let early = m.on_frame(
            &json!({"method":"_x.ai/sessions/changed","params":{"upserted":[
            {"sessionId":"session","yolo":false,"activity":"working"}],"removed":[]}}),
        );
        assert!(early.events.is_empty());
        // Picking the same target again sends nothing more.
        let again = m.on_command(AgentCommand::SetMode {
            mode_id: "always-approve".into(),
        });
        assert!(again.outbound.is_empty() && again.events.is_empty());
        let acked = m.on_frame(&json!({"id":step.outbound[0]["id"],"result":{"models":{},"configOptions":[],"_meta":{}}}));
        assert_eq!(mode_events(&acked), [("always-approve".to_string(), true)]);
        assert!(m.always_approve);
        // The turn was never held up.
        let done =
            m.on_frame(&json!({"id":turn.outbound[0]["id"],"result":{"stopReason":"end_turn"}}));
        assert!(done
            .outbound
            .iter()
            .all(|f| f["method"] != "session/prompt"));
        // Grok's own report is the state once nothing is in flight; another
        // session's row is not this one's.
        let other = m.on_frame(
            &json!({"method":"_x.ai/sessions/changed","params":{"upserted":[
            {"sessionId":"other","yolo":false}],"removed":[]}}),
        );
        assert!(other.events.is_empty());
        let same = m.on_frame(
            &json!({"method":"_x.ai/sessions/changed","params":{"upserted":[
            {"sessionId":"session","yolo":true,"activity":"idle"}],"removed":[]}}),
        );
        assert!(same.events.is_empty());
        let flipped = m.on_frame(
            &json!({"method":"_x.ai/sessions/changed","params":{"upserted":[
            {"sessionId":"session","yolo":false,"activity":"idle"}],"removed":[]}}),
        );
        assert_eq!(mode_events(&flipped), [("default".to_string(), false)]);
        assert!(!m.always_approve);

        // A Grok that refuses the switch falls back to the prompt, which
        // waits for the turn, and keeps it for every later pick.
        let mut m = grok();
        let turn = send(&mut m, "job");
        let step = m.on_command(AgentCommand::SetMode {
            mode_id: "always-approve".into(),
        });
        let refused = m.on_frame(&json!({"id":step.outbound[0]["id"],"error":{"code":-32601,"message":"Method not found"}}));
        assert!(refused.outbound.is_empty());
        assert!(refused
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::Notice { text } if text.contains("between turns"))));
        assert!(!m.yolo_resume);
        let done =
            m.on_frame(&json!({"id":turn.outbound[0]["id"],"result":{"stopReason":"end_turn"}}));
        let slash = done
            .outbound
            .iter()
            .find(|f| f["method"] == "session/prompt")
            .expect("the prompt goes once the turn ends");
        assert_eq!(slash["params"]["prompt"][0]["text"], "/always-approve on");
        let acked = m.on_frame(
            &json!({"id":slash["id"],"result":{"stopReason":"end_turn","_meta":{"totalTokens":0}}}),
        );
        assert_eq!(mode_events(&acked), [("always-approve".to_string(), true)]);
        // The prompt leaves Grok's report at `yolo: false`: not read now.
        let report = m.on_frame(
            &json!({"method":"_x.ai/sessions/changed","params":{"upserted":[
            {"sessionId":"session","yolo":false}],"removed":[]}}),
        );
        assert!(report.events.is_empty());
        assert!(m.always_approve);

        // A Grok without `session/resume` uses the prompt from the start.
        let mut m = AcpMapper::new("session".into(), &json!({}), &json!({}), GROK.kind);
        m.adopt(&GROK);
        m.offer_grok_modes(GROK.kind);
        commands(&mut m, &["always-approve"]);
        let step = m.on_command(AgentCommand::SetMode {
            mode_id: "always-approve".into(),
        });
        assert_eq!(step.outbound[0]["method"], "session/prompt");

        // A restore before the command list waits for it, then resumes.
        let init = json!({"agentCapabilities":{"sessionCapabilities":{"resume":{}}}});
        let mut m = AcpMapper::new("session".into(), &init, &json!({}), GROK.kind);
        m.adopt(&GROK);
        m.offer_grok_modes(GROK.kind);
        m.restoring = true;
        let held = m.on_command(AgentCommand::SetMode {
            mode_id: "always-approve".into(),
        });
        m.restoring = false;
        assert!(held.outbound.is_empty());
        let listed = commands(&mut m, &["always-approve"]);
        let resume = listed
            .outbound
            .iter()
            .find(|f| f["method"] == "session/resume")
            .expect("the restore goes out once listed");
        assert_eq!(resume["params"]["_meta"]["yoloMode"], true);
        let acked = m.on_frame(&json!({"id":resume["id"],"result":{}}));
        assert_eq!(mode_events(&acked), [("always-approve".to_string(), false)]);

        // A restore of the default states it too: a reopened session never
        // runs on whatever Grok kept.
        let mut m = grok();
        m.restoring = true;
        let restore = m.on_command(AgentCommand::SetMode {
            mode_id: "default".into(),
        });
        m.restoring = false;
        assert_eq!(restore.outbound[0]["method"], "session/resume");
        assert_eq!(restore.outbound[0]["params"]["_meta"]["yoloMode"], false);

        // Any other failure keeps the switch: reported, the pick reads back
        // the state that holds, and the next pick tries the resume again.
        let mut m = grok();
        let step = m.on_command(AgentCommand::SetMode {
            mode_id: "always-approve".into(),
        });
        let failed = m.on_frame(&json!({"id":step.outbound[0]["id"],"error":{"code":-32603,"message":"Internal error"}}));
        assert!(failed
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::Error { fatal: false, .. })));
        assert_eq!(mode_events(&failed), [("default".to_string(), true)]);
        assert!(failed.outbound.is_empty());
        assert!(m.yolo_resume && !m.always_approve);
        let retry = m.on_command(AgentCommand::SetMode {
            mode_id: "always-approve".into(),
        });
        assert_eq!(retry.outbound[0]["method"], "session/resume");
    }
    /// Live 1.0.106 (Pass 85): Grok's turn tokens ride `result._meta.usage`,
    /// `inputTokens` holding the cached reads already.
    #[test]
    fn grok_turn_usage_comes_from_the_prompt_meta() {
        let mut m = grok();
        let turn = send(&mut m, "hi");
        let done = m.on_frame(&json!({"jsonrpc":"2.0","id":turn.outbound[0]["id"],"result":{"stopReason":"end_turn","_meta":{
            "totalTokens":21013,"modelId":"grok-4.7","inputTokens":20919,"outputTokens":87,"cachedReadTokens":20736,"reasoningTokens":83,
            "usage":{"inputTokens":41719,"outputTokens":134,"totalTokens":41853,"cachedReadTokens":22272,"cacheCreationTokens":0,
                "reasoningTokens":108,"modelCalls":2,"apiDurationMs":3484,"costUsdTicks":508340000,"numTurns":1}}}}));
        assert!(
            done.events.iter().any(|e| matches!(e, AgentEvent::TurnCompleted { usage, .. }
                if usage.input_tokens == 41719 && usage.output_tokens == 134 && usage.total_tokens == 41853)),
            "{:?}",
            done.events
        );
        // Other agents' `_meta` is never read as usage.
        let mut c = AcpMapper::new("session".into(), &json!({}), &json!({}), CURSOR.kind);
        let turn = send(&mut c, "hi");
        let done = c.on_frame(&json!({"id":turn.outbound[0]["id"],"result":{"stopReason":"end_turn","_meta":{"usage":{"inputTokens":5,"outputTokens":5}}}}));
        assert!(done.events.iter().any(
            |e| matches!(e, AgentEvent::TurnCompleted { usage, .. } if *usage == Usage::default())
        ));
        assert_eq!(
            grok_turn_usage(&json!({"inputTokens":10,"outputTokens":2})).map(|u| u.total_tokens),
            Some(12)
        );
        assert!(grok_turn_usage(&json!({})).is_none());
    }
    /// Live 1.0.106 (Pass 85): `_x.ai/session/info` reports the threshold Grok
    /// compacts at, as a percentage of the window.
    #[test]
    fn grok_context_carries_its_auto_compact_threshold() {
        let mut m = grok();
        let turn = send(&mut m, "hi");
        let done =
            m.on_frame(&json!({"id":turn.outbound[0]["id"],"result":{"stopReason":"end_turn"}}));
        let info = done
            .outbound
            .iter()
            .find(|f| f["method"] == "_x.ai/session/info")
            .unwrap();
        let step = m.on_frame(&json!({"id":info["id"],"result":{"result":{"sessionId":"session","context":{
            "used":21975,"total":256000,"compactionCount":0,"usagePct":9,"autoCompactThresholdPercent":80}}}}));
        let billing = done
            .outbound
            .iter()
            .find(|f| f["method"] == "_x.ai/billing")
            .unwrap();
        m.on_frame(&json!({"id":billing["id"],"error":{"message":"no"}}));
        assert!(
            matches!(
                &step.events[..],
                [AgentEvent::ContextUsage {
                    total_tokens: 21975,
                    max_tokens: 256000,
                    auto_compact_at: Some(204800),
                    ..
                }]
            ),
            "{:?}",
            step.events
        );
        // An absent or nonsensical percentage reports no threshold.
        for pct in [json!(null), json!(0), json!(250), json!("80")] {
            let turn = send(&mut m, "again");
            let done = m
                .on_frame(&json!({"id":turn.outbound[0]["id"],"result":{"stopReason":"end_turn"}}));
            let info = done
                .outbound
                .iter()
                .find(|f| f["method"] == "_x.ai/session/info")
                .unwrap();
            let step = m.on_frame(&json!({"id":info["id"],"result":{"result":{"context":{
                "used":1,"total":1000,"autoCompactThresholdPercent":pct}}}}));
            assert!(
                matches!(
                    &step.events[..],
                    [AgentEvent::ContextUsage {
                        auto_compact_at: None,
                        ..
                    }]
                ),
                "{pct}: {:?}",
                step.events
            );
            let billing = done
                .outbound
                .iter()
                .find(|f| f["method"] == "_x.ai/billing")
                .unwrap();
            m.on_frame(&json!({"id":billing["id"],"error":{"message":"no"}}));
        }
    }
    /// Live 1.5.28 (Pass 85): a command that printed nothing.
    #[test]
    fn agy_shell_without_output_draws_none() {
        assert_eq!(
            agy_shell_text("Command exited with code 0.\n\nNo output from the command."),
            ""
        );
        assert_eq!(
            agy_shell_text("Created At: a\nCompleted At: b\nCommand exited with code 1.\n\nNo output from the command.\n"),
            ""
        );
        // A command whose own output says so keeps it.
        assert_eq!(
            agy_shell_text(
                "Command exited with code 0.\n\nCommand output:\nNo output from the command."
            ),
            "No output from the command."
        );
        assert_eq!(
            agy_shell_text("Command exited with code 0.\n\nNo output from the command. But more"),
            "Command exited with code 0.\n\nNo output from the command. But more"
        );
        // Lines ended in `\r\n`, as a Windows agy may write them.
        assert_eq!(
            agy_shell_text("Created At: a\r\nCompleted At: b\r\nCommand exited with code 0.\r\n\r\nNo output from the command.\r\n"),
            ""
        );
        assert_eq!(
            agy_shell_text("Command exited with code 2.\r\n\r\nCommand output:\r\nboom\r\n"),
            "boom\n"
        );
        let mut m = agy_cli();
        send(&mut m, "go");
        m.on_frame(&update(json!({"sessionUpdate":"tool_call","toolCallId":"x","name":"run_command","kind":"execute","title":"touch a","status":"in_progress","rawInput":{"CommandLine":"touch a"}})));
        let text = "Command exited with code 0.\n\nNo output from the command.";
        let done = m.on_frame(&update(json!({"sessionUpdate":"tool_call_update","toolCallId":"x","status":"completed","kind":"execute","title":"touch a","rawOutput":{"output":text,"exit_code":0},"content":[{"type":"content","content":{"type":"text","text":text}}]})));
        assert!(
            matches!(
                done.events.last(),
                Some(AgentEvent::ToolCallUpdate {
                    status: ToolStatus::Completed,
                    content: None,
                    ..
                })
            ),
            "{:?}",
            done.events
        );
    }

    // ---- agy schedules (Pass 92): the frames and their order are agy
    // 1.6.1's, captured live 2026-12-31; ids and prompts are shortened.

    fn says(m: &mut AcpMapper, text: &str) -> DriverStep {
        says_as(m, &fresh_uuid(), text)
    }
    fn says_as(m: &mut AcpMapper, message: &str, text: &str) -> DriverStep {
        m.on_frame(&update(
            json!({"sessionUpdate":"agent_message_chunk","messageId":message,
            "content":{"type":"text","text":text}}),
        ))
    }
    /// The report that ends each model call: `Some` = the prompt's running
    /// output count, `None` = a run with no prompt open.
    fn reports(m: &mut AcpMapper, output: Option<u64>) -> DriverStep {
        let mut frame = json!({"sessionUpdate":"usage_update","used":12000,"size":1000000});
        if let Some(output) = output {
            frame["_meta"] = json!({"antigravity":{"turnUsage":{"inputTokens":100,"outputTokens":output,
                "cachedReadTokens":0,"cachedWriteTokens":0,"thoughtTokens":0,"totalTokens":100 + output}}});
        }
        m.on_frame(&update(frame))
    }
    fn schedules(m: &mut AcpMapper, id: &str, input: Value) -> DriverStep {
        m.on_frame(&update(json!({"sessionUpdate":"tool_call","toolCallId":id,"name":"schedule",
            "args":input,"rawInput":input,"status":"in_progress","kind":"other","title":"Run schedule"})))
    }
    fn schedule_ends(m: &mut AcpMapper, id: &str, status: &str) -> DriverStep {
        m.on_frame(&update(
            json!({"sessionUpdate":"tool_call_update","toolCallId":id,
            "name":"schedule","status":status,"title":"Run schedule"}),
        ))
    }
    fn cron(prompt: &str) -> Value {
        json!({"CronExpression":"* * * * *","ExactTiming":true,"IsDaemon":false,"MaxIterations":2,"Prompt":prompt})
    }
    fn answers(m: &mut AcpMapper, prompt: &DriverStep, reason: &str, output: u64) -> DriverStep {
        m.on_frame(
            &json!({"jsonrpc":"2.0","id":prompt.outbound[0]["id"],"result":{"stopReason":reason,
            "usage":{"inputTokens":100,"outputTokens":output,"totalTokens":100 + output}}}),
        )
    }
    /// The tick that finds the turn quiet for long enough.
    fn quiet(m: &mut AcpMapper) -> DriverStep {
        m.show_rest(std::time::Instant::now() + REST_SHOWN_AFTER)
    }
    /// The turn lifecycle of a step, in order.
    fn life(step: &DriverStep) -> Vec<String> {
        step.events
            .iter()
            .filter_map(|e| {
                Some(match e {
                    AgentEvent::TurnStarted { .. } => "started".into(),
                    AgentEvent::TurnCompleted { usage, .. } => {
                        format!("completed {}", usage.output_tokens)
                    }
                    AgentEvent::TurnAborted { interrupted, .. } => format!("aborted {interrupted}"),
                    AgentEvent::TurnWaiting { waiting, .. } => format!("waiting {waiting}"),
                    AgentEvent::TurnCause { kind, detail, .. } => {
                        format!("{kind} {}", detail.as_deref().unwrap_or("-"))
                    }
                    AgentEvent::Schedule { jobs, .. } => format!("jobs {}", jobs.len()),
                    AgentEvent::UserMessage { queued, .. } => format!("user queued={queued}"),
                    _ => return None,
                })
            })
            .collect()
    }
    /// A prompt whose one tool call set a cron, answered and now waiting.
    fn waiting_on_cron(m: &mut AcpMapper) -> DriverStep {
        let prompt = send(m, "every minute");
        reports(m, Some(209));
        schedules(m, "cron", cron("tick"));
        says(m, "SET");
        reports(m, Some(220));
        assert_eq!(life(&quiet(m)), ["waiting true"]);
        prompt
    }
    #[test]
    fn agy_schedule_settles_its_row_and_each_run_is_a_turn() {
        let mut m = agy_cli();
        let prompt = send(&mut m, "every minute");
        assert!(life(&reports(&mut m, Some(209))).is_empty());
        let set = schedules(&mut m, "cron", cron("tick: say TICK"));
        assert!(
            matches!(&set.events[0], AgentEvent::ToolCall { title, status: ToolStatus::Completed, .. }
            if title == "Schedule: Every minute, 2 times · tick: say TICK")
        );
        assert_eq!(life(&set), ["jobs 1"]);
        assert!(m.open_rows.is_empty());
        says(&mut m, "SET");
        assert!(life(&reports(&mut m, Some(220))).is_empty());
        // Not on the report itself: a tool may still follow it.
        assert!(life(&m.show_rest(std::time::Instant::now())).is_empty());
        assert_eq!(life(&quiet(&mut m)), ["waiting true"]);
        assert!(life(&quiet(&mut m)).is_empty(), "said once");

        // A run: the answered turn is over, and this one is its own.
        assert_eq!(
            life(&says(&mut m, "\n\nTICK"))[..2],
            ["completed 220", "started"]
        );
        reports(&mut m, Some(249));
        assert_eq!(life(&quiet(&mut m)), ["waiting true"]);
        // The last run: the call completes, then the reply comes.
        assert_eq!(
            life(&schedule_ends(&mut m, "cron", "completed")),
            ["jobs 0"]
        );
        assert_eq!(
            life(&says(&mut m, "\n\nTICK")),
            ["completed 29", "started", "job tick: say TICK"]
        );
        reports(&mut m, Some(286));
        assert!(
            life(&quiet(&mut m)).is_empty(),
            "nothing is left to wait for"
        );
        assert_eq!(
            life(&answers(&mut m, &prompt, "end_turn", 286)),
            ["completed 37"]
        );
        assert!(m.turn.is_none());
    }
    /// Seen live: "P", the call's report, then "ONG" of the same message.
    #[test]
    fn agy_the_tail_of_an_answer_is_not_a_run() {
        let mut m = agy_cli();
        send(&mut m, "every minute");
        schedules(&mut m, "cron", cron("tick"));
        says_as(&mut m, "step-9", "P");
        reports(&mut m, Some(220));
        assert!(life(&says_as(&mut m, "step-9", "ONG")).is_empty());
        assert_eq!(life(&quiet(&mut m)), ["waiting true"]);
        // Later still, it is not at rest yet after all.
        assert_eq!(life(&says_as(&mut m, "step-9", "!")), ["waiting false"]);
        assert_eq!(life(&quiet(&mut m)), ["waiting true"]);
        assert_eq!(life(&says_as(&mut m, "step-12", "TICK"))[1], "started");
    }
    /// Seen live: the row of a command left in the background stays
    /// `in_progress` until it exits, and the agent then speaks about it.
    #[test]
    fn agy_a_background_command_does_not_hold_the_turn() {
        let mut m = agy_cli();
        send(&mut m, "serve, and check it");
        let command = |status: &str, kind: &str| {
            update(
                json!({"sessionUpdate":kind,"toolCallId":"run","name":"run_command","kind":"execute",
                "title":"serve","status":status,"rawInput":{"CommandLine":"serve"}}),
            )
        };
        m.on_frame(&command("in_progress", "tool_call"));
        reports(&mut m, Some(200));
        schedules(&mut m, "cron", cron("tick"));
        says(&mut m, "SET");
        reports(&mut m, Some(220));
        assert_eq!(life(&quiet(&mut m)), ["waiting true"]);
        m.on_frame(&command("completed", "tool_call_update"));
        // The command, not the schedule, may be why: no cause is named.
        assert_eq!(
            life(&says(&mut m, "It exited.")),
            ["completed 220", "started", "jobs 1"]
        );
        assert!(m.reported.is_none());

        // The same when it ends just before the answer settles.
        m.on_frame(&command("in_progress", "tool_call"));
        reports(&mut m, Some(230));
        m.on_frame(&command("completed", "tool_call_update"));
        assert!(m.reported.is_some());
        // One the agent waited for is no news.
        let mut m = agy_cli();
        send(&mut m, "build");
        m.on_frame(&command("in_progress", "tool_call"));
        m.on_frame(&command("completed", "tool_call_update"));
        assert!(m.reported.is_none());
    }
    /// Seen live: "DELEGATED", then 40 s of a subagent thinking with no
    /// frame at all, then "FINISHED".
    #[test]
    fn agy_a_turn_with_a_subagent_out_is_not_waiting() {
        let mut m = agy_cli();
        delegates(&mut m);
        assert!(life(&says(&mut m, "FINISHED")).is_empty(), "the same turn");
        reports(&mut m, Some(250));
        assert_eq!(life(&quiet(&mut m)), ["waiting true"]);

        // A subagent that runs a command in between changes nothing.
        let mut m = agy_cli();
        delegates(&mut m);
        for (kind, status) in [
            ("tool_call", "in_progress"),
            ("tool_call_update", "completed"),
        ] {
            m.on_frame(&update(json!({"sessionUpdate":kind,"toolCallId":"child:call_1","name":"run_command",
                "kind":"execute","title":"sleep 5","status":status,"rawInput":{"CommandLine":"sleep 5"}})));
        }
        assert!(life(&quiet(&mut m)).is_empty());
        says(&mut m, "FINISHED");
        reports(&mut m, Some(250));
        assert_eq!(life(&quiet(&mut m)), ["waiting true"]);
    }
    /// A report that never comes as a reply of its own holds the turn only
    /// until the session has been silent for long.
    #[test]
    fn agy_a_missed_subagent_report_does_not_hold_the_turn_for_good() {
        let mut m = agy_cli();
        delegates(&mut m);
        let later = |secs| std::time::Instant::now() + std::time::Duration::from_secs(secs);
        assert!(life(&m.show_rest(later(200))).is_empty());
        assert_eq!(life(&m.show_rest(later(301))), ["waiting true"]);
    }
    /// A background command's report is not the subagent's, nor is the
    /// answer to a message that joined the turn.
    #[test]
    fn agy_only_a_subagents_own_report_settles_it() {
        let mut m = agy_cli();
        delegates(&mut m);
        m.reported = Some(std::time::Instant::now());
        says(&mut m, "It exited.");
        reports(&mut m, Some(250));
        assert!(life(&quiet(&mut m)).is_empty(), "the subagent works on");
        says(&mut m, "FINISHED");
        reports(&mut m, Some(300));
        assert_eq!(life(&quiet(&mut m)), ["waiting true"]);
    }
    /// The subagent's command can start before the agent has answered, and is
    /// not a background command of the agent's.
    #[test]
    fn agy_a_subagents_command_is_not_a_background_one() {
        let mut m = agy_cli();
        delegates(&mut m);
        let child = |m: &mut AcpMapper, kind: &str, status: &str| {
            m.on_frame(&update(json!({"sessionUpdate":kind,"toolCallId":"child:call_1","name":"run_command",
                "kind":"execute","title":"sleep 5","status":status,"rawInput":{"CommandLine":"sleep 5"}})));
        };
        child(&mut m, "tool_call", "in_progress");
        reports(&mut m, Some(210));
        child(&mut m, "tool_call_update", "completed");
        assert!(m.reported.is_none());
    }
    /// A turn that set a schedule, started a subagent and answered.
    fn delegates(m: &mut AcpMapper) {
        send(m, "every hour, and count");
        reports(m, Some(100));
        schedules(
            m,
            "cron",
            json!({"CronExpression":"0 3 1 1 *","Prompt":"p"}),
        );
        reports(m, Some(150));
        for (kind, status) in [
            ("tool_call", "in_progress"),
            ("tool_call_update", "completed"),
        ] {
            m.on_frame(&update(json!({"sessionUpdate":kind,"toolCallId":"sub","name":"invoke_subagent",
                "kind":"other","title":"Run invoke_subagent","status":status,"rawInput":{"Role":"Counter"}})));
        }
        says(m, "DELEGATED");
        reports(m, Some(200));
        assert!(life(&quiet(m)).is_empty(), "the subagent works on");
    }
    /// A message sent just as a run ends goes behind the one already queued.
    #[test]
    fn agy_a_queued_message_keeps_its_place_at_a_run_s_end() {
        let mut m = agy_cli();
        let prompt = send(&mut m, "every minute");
        schedules(&mut m, "cron", cron("tick"));
        answers(&mut m, &prompt, "end_turn", 220);
        says(&mut m, "working");
        m.queue.push_back(Queued::new(
            "a".into(),
            vec![ContentBlock::Text {
                text: "first".into(),
            }],
        ));
        reports(&mut m, None);
        let step = send(&mut m, "second");
        let sent: Vec<_> = step
            .outbound
            .iter()
            .filter(|f| f["method"] == "session/prompt")
            .map(|f| f["params"]["prompt"][0]["text"].clone())
            .collect();
        assert_eq!(sent, [json!("first")]);
        assert_eq!(m.queue.len(), 1);
    }
    /// The last words of a prompt that failed open no turn.
    #[test]
    fn agy_a_failed_prompt_s_late_text_starts_nothing() {
        let mut m = agy_cli();
        let prompt = send(&mut m, "go");
        m.on_frame(&json!({"jsonrpc":"2.0","id":prompt.outbound[0]["id"],
            "error":{"code":-32603,"message":"overloaded"}}));
        assert!(life(&says(&mut m, "late")).is_empty());
        assert!(m.turn.is_none());
    }
    /// Send now while a run works with no prompt open: the tasks' `failed`
    /// arrives once the next turn has begun, and is still the Stop's.
    #[test]
    fn agy_a_stopped_task_never_reads_as_failed() {
        let mut m = agy_cli();
        let prompt = send(&mut m, "every minute");
        schedules(&mut m, "cron", cron("tick"));
        answers(&mut m, &prompt, "end_turn", 220);
        assert_eq!(life(&says(&mut m, "working"))[0], "started");
        m.on_command(AgentCommand::Interrupt);
        send(&mut m, "PONG");
        let ended = schedule_ends(&mut m, "cron", "failed");
        assert_eq!(life(&ended), ["jobs 0"]);
        assert!(!ended
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolCallUpdate { .. })));
    }
    /// "Checking now." and the command came from one model call, its report
    /// between them: that report ends nothing.
    #[test]
    fn agy_text_before_a_tool_does_not_end_the_turn() {
        let mut m = agy_cli();
        waiting_on_cron(&mut m);
        says(&mut m, "Checking now.");
        reports(&mut m, Some(300));
        let command = |status: &str, kind: &str| {
            update(
                json!({"sessionUpdate":kind,"toolCallId":"run","name":"run_command","kind":"execute",
                "title":"echo hi","status":status,"rawInput":{"CommandLine":"echo hi"}}),
            )
        };
        assert!(life(&m.on_frame(&command("in_progress", "tool_call"))).is_empty());
        assert!(life(&quiet(&mut m)).is_empty(), "a command is running");
        m.on_frame(&command("completed", "tool_call_update"));
        assert!(life(&quiet(&mut m)).is_empty(), "its result is being read");
        assert!(life(&says(&mut m, "CHECKED")).is_empty(), "the same turn");
        reports(&mut m, Some(320));
        assert_eq!(life(&quiet(&mut m)), ["waiting true"]);

        // A tool later than the display allowed takes the waiting back.
        assert_eq!(
            life(&m.on_frame(&command("in_progress", "tool_call"))),
            ["waiting false"]
        );
        m.on_frame(&command("completed", "tool_call_update"));
        says(&mut m, "ok");
        reports(&mut m, Some(330));
        quiet(&mut m);
        // A run that starts with a tool reports first, then calls it.
        assert!(life(&reports(&mut m, Some(340))).is_empty());
        assert_eq!(
            life(&m.on_frame(&command("in_progress", "tool_call")))[1],
            "started"
        );
    }
    #[test]
    fn a_message_while_agy_waits_goes_out_at_once() {
        let mut m = agy_cli();
        let first = waiting_on_cron(&mut m);
        let second = send(&mut m, "hello");
        assert_eq!(second.outbound[0]["method"], "session/prompt");
        assert_eq!(
            life(&second),
            ["completed 220", "user queued=false", "started"]
        );
        // agy ends the first prompt as the second arrives: nothing ends.
        assert!(answers(&mut m, &first, "end_turn", 220).events.is_empty());
        assert!(m.turn.is_some());
        says(&mut m, "SECOND");
        reports(&mut m, Some(15));
        assert_eq!(
            life(&quiet(&mut m)),
            ["waiting true"],
            "the cron still runs"
        );

        // One held for the turn's end goes when the turn has answered.
        says(&mut m, "TICK");
        let held = m.on_command(AgentCommand::SendAfterTurn {
            blocks: vec![ContentBlock::Text {
                text: "after".into(),
            }],
        });
        assert!(held.outbound.is_empty());
        reports(&mut m, Some(20));
        let went = quiet(&mut m);
        assert_eq!(went.outbound[0]["params"]["prompt"][0]["text"], "after");
        assert_eq!(life(&went), ["completed 5", "started"]);
        // A message for a running turn has none to join while it waits.
        says(&mut m, "ok");
        reports(&mut m, Some(3));
        quiet(&mut m);
        let missed = m.on_command(AgentCommand::SendIfRunning {
            id: "k".into(),
            blocks: vec![ContentBlock::Text { text: "x".into() }],
        });
        assert!(missed.outbound.is_empty());
    }
    #[test]
    fn stop_while_agy_waits_ends_the_schedule_once() {
        let mut m = agy_cli();
        let prompt = waiting_on_cron(&mut m);
        let stop = m.on_command(AgentCommand::Interrupt);
        assert_eq!(stop.outbound[0]["method"], "session/cancel");
        let failed = schedule_ends(&mut m, "cron", "failed");
        assert_eq!(life(&failed), ["jobs 0"]);
        assert_eq!(failed.events.len(), 1, "the settled row keeps its status");
        assert_eq!(
            life(&answers(&mut m, &prompt, "cancelled", 220)),
            ["aborted true"]
        );
        assert!(schedule_ends(&mut m, "cron", "completed").events.is_empty());
        assert!(says(&mut m, "late").events.is_empty());
        assert!(m.turn.is_none());
    }
    /// `IsDaemon: true`: the prompt answers at once and the runs come with
    /// no prompt open and no mark at their end.
    #[test]
    fn agy_daemon_runs_are_turns_with_no_prompt() {
        let mut m = agy_cli();
        let prompt = send(&mut m, "in the background");
        reports(&mut m, Some(174));
        schedules(&mut m, "cron", cron("tock"));
        says(&mut m, "SET");
        reports(&mut m, Some(186));
        assert_eq!(
            life(&answers(&mut m, &prompt, "end_turn", 186)),
            ["completed 186"]
        );
        assert_eq!(life(&says(&mut m, "\n\nChecking now."))[0], "started");
        reports(&mut m, None);
        let row = m.on_frame(&update(json!({"sessionUpdate":"tool_call","toolCallId":"run","name":"run_command",
            "kind":"execute","title":"echo hi","status":"in_progress","rawInput":{"CommandLine":"echo hi"}})));
        assert!(life(&row).is_empty());
        let asked = m.on_frame(&ask(
            1,
            json!({"toolCallId":"run","title":"echo hi"}),
            json!([{"optionId":"allow","name":"Allow","kind":"allow_once"}]),
        ));
        assert!(matches!(
            asked.events[0],
            AgentEvent::PermissionRequest { .. }
        ));
        m.on_command(AgentCommand::Permission {
            request_id: "1".into(),
            option_id: "allow".into(),
            destination: None,
            feedback: None,
        });
        m.on_frame(&update(
            json!({"sessionUpdate":"tool_call_update","toolCallId":"run","status":"completed"}),
        ));

        // A message during a run joins it; the run's own last words and
        // report still come first, and end nothing.
        let joined = send(&mut m, "kill it");
        assert_eq!(joined.outbound[0]["method"], "session/prompt");
        assert_eq!(life(&joined), ["user queued=true"]);
        // Settled at once: an agent's message is tracked until it is.
        assert!(joined.events.iter().any(|e| matches!(
            e,
            AgentEvent::UserMessageUpdate {
                state: UserMessageState::Sent,
                ..
            }
        )));
        assert!(life(&says(&mut m, "CHECKED")).is_empty());
        reports(&mut m, None);
        assert!(life(&quiet(&mut m)).is_empty());
        reports(&mut m, Some(178));
        m.on_frame(&update(json!({"sessionUpdate":"tool_call","toolCallId":"kill","name":"manage_task",
            "kind":"other","title":"Run manage_task","status":"in_progress","rawInput":{"Action":"kill","TaskId":"t"}})));
        m.on_frame(&update(
            json!({"sessionUpdate":"tool_call_update","toolCallId":"kill","status":"completed"}),
        ));
        assert_eq!(
            life(&schedule_ends(&mut m, "cron", "completed")),
            ["jobs 0"]
        );
        assert!(
            life(&says(&mut m, "KILLED")).is_empty(),
            "no run follows a kill"
        );
        reports(&mut m, Some(190));
        assert_eq!(
            life(&answers(&mut m, &joined, "end_turn", 190)),
            ["completed 190"]
        );
    }
    #[test]
    fn stop_reaches_agy_daemon_tasks_between_and_during_runs() {
        let daemon = || {
            let mut m = agy_cli();
            let prompt = send(&mut m, "in the background");
            reports(&mut m, Some(10));
            schedules(&mut m, "cron", cron("tock"));
            says(&mut m, "SET");
            reports(&mut m, Some(12));
            answers(&mut m, &prompt, "end_turn", 12);
            m
        };
        let mut m = daemon();
        let stop = m.on_command(AgentCommand::Interrupt);
        assert_eq!(stop.outbound[0]["method"], "session/cancel");
        assert_eq!(life(&schedule_ends(&mut m, "cron", "failed")), ["jobs 0"]);

        let mut m = daemon();
        says(&mut m, "TOCK");
        let stop = m.on_command(AgentCommand::Interrupt);
        assert_eq!(stop.outbound[0]["method"], "session/cancel");
        assert_eq!(life(&stop), ["aborted true"], "no prompt will say so");
        assert!(says(&mut m, "late").events.is_empty());
        // The chat goes on.
        assert_eq!(life(&send(&mut m, "hi")), ["user queued=false", "started"]);
    }
    #[test]
    fn a_dying_agy_names_the_schedules_it_took_along() {
        let mut m = agy_cli();
        waiting_on_cron(&mut m);
        let step = DriverStep {
            events: m.drain_pending(),
            ..DriverStep::default()
        };
        assert_eq!(life(&step), ["completed 220", "jobs 0"]);
        assert!(step
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::Notice { text }
            if text == "Scheduled work ended with the agent's process: “tick”")));
    }
    #[test]
    fn only_agy_acp_turns_are_read_for_runs() {
        // Without a schedule a report ends nothing, and what comes before
        // the first prompt is history.
        let mut m = agy_cli();
        assert!(says(&mut m, "old").events.is_empty());
        send(&mut m, "hi");
        says(&mut m, "one");
        reports(&mut m, Some(5));
        assert!(life(&quiet(&mut m)).is_empty());
        assert!(life(&says(&mut m, "two")).is_empty());
        // The standalone server's tools keep their own rows.
        let mut m = agy_standalone();
        send(&mut m, "hi");
        let row = schedules(&mut m, "s", cron("p"));
        assert!(matches!(
            row.events[0],
            AgentEvent::ToolCall {
                status: ToolStatus::InProgress,
                ..
            }
        ));
    }
}
