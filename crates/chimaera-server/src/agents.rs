//! Agent sessions: server-side wrapper state over PTY sessions running the
//! interactive `claude` TUI.
//!
//! The PTY engine stays agent-agnostic. For sessions of kind "agent" the
//! server keeps an [`AgentRecord`] keyed by session id: a per-session secret
//! that authorizes Claude Code hook deliveries, the attention state derived
//! from those hooks, and a display title tail-polled from Claude's own
//! transcript records.
//!
//! Hooks are injected via a generated settings file passed to `claude`
//! with `--settings`, using hook type `"http"` (verified against
//! claude 2.1.196): claude POSTs each hook payload as JSON to
//! `/api/v1/agent-events/{sid}?key={secret}` on the daemon's loopback port.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::json;

use crate::AppState;

pub(crate) use crate::agent_state::{apply_title_line, truncate_prompt, AgentKind, AgentRecord};
use crate::agent_state::{
    cleared_by_output, map_event, now_line_update, statusline_usage, subagent_identity,
    touched_file, AgentState,
};

/// Fresh session id in the same format the PTY engine generates.
pub(crate) fn fresh_session_id() -> String {
    format!("s-{}", &chimaera_core::generate_token()[..8])
}

/// Fresh per-session hook secret.
pub(crate) fn fresh_agent_key() -> String {
    chimaera_core::generate_token()[..32].to_string()
}

/// The runtime directory holding per-agent `--settings` / `--mcp-config`
/// files. Hot state (scrubbed from `$XDG_RUNTIME_DIR` by the OS; on Windows
/// by [`sweep_runtime_files_at_start`]); reconstructed on respawn when
/// absent.
fn agents_runtime_dir(runtime: &std::path::Path) -> PathBuf {
    runtime.join("agents")
}

/// Path to a session's generated `--settings` file. The single source for the
/// `{id}-settings.json` convention — the writer ([`write_settings`]) and the
/// respawn reader (`chat::resolve_respawn_inputs`) must agree.
pub(crate) fn settings_path(runtime: &std::path::Path, session_id: &str) -> PathBuf {
    agents_runtime_dir(runtime).join(format!("{session_id}-settings.json"))
}

/// Path to a session's generated `--mcp-config` file. The single source for
/// the `{id}-mcp.json` convention (see [`write_mcp_config`]).
pub(crate) fn mcp_config_path(runtime: &std::path::Path, session_id: &str) -> PathBuf {
    agents_runtime_dir(runtime).join(format!("{session_id}-mcp.json"))
}

/// Path to the quiet portable-fork context Claude reads as an appended system
/// prompt. The bounded transcript belongs in a mode-0600 file rather than argv
/// (which is both world-readable on shared hosts and close to process argument
/// ceilings).
pub(crate) fn fork_context_path(runtime: &std::path::Path, session_id: &str) -> PathBuf {
    agents_runtime_dir(runtime).join(format!("{session_id}-fork-context.txt"))
}

/// Set `path`'s Unix mode (owner-only for anything embedding a secret). On
/// Windows there are no mode bits: the runtime dir sits in the user's
/// profile, whose inherited ACL already grants only that user.
fn set_mode(path: &std::path::Path, mode: u32) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
            .with_context(|| format!("failed to chmod {}", path.display()))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

pub(crate) fn write_fork_context(
    runtime: &std::path::Path,
    session_id: &str,
    context: &str,
) -> anyhow::Result<PathBuf> {
    use std::io::Write;

    let path = fork_context_path(runtime, session_id);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("failed to create {}", dir.display()))?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&path)
        .with_context(|| format!("failed to open {}", path.display()))?;
    set_mode(&path, 0o600)?;
    file.write_all(context.as_bytes())
        .with_context(|| format!("failed to write {}", path.display()))?;
    Ok(path)
}

pub(crate) fn remove_fork_context(runtime: &std::path::Path, session_id: &str) {
    let path = fork_context_path(runtime, session_id);
    if let Err(error) = std::fs::remove_file(&path) {
        if error.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(%error, path = %path.display(), "failed to remove fork context");
        }
    }
}

/// Hook events wired into the generated settings file. Everything the state
/// machine consumes, plus PostToolUse so long tool-free stretches still
/// refresh "running", plus SubagentStart/Stop for the live-subagent roster
/// (payloads carry `agent_id`/`agent_type` — verified claude 2.1.20x).
const HOOK_EVENTS: [&str; 10] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "SubagentStart",
    "SubagentStop",
    "Stop",
    "StopFailure",
    "Notification",
    "SessionEnd",
];

/// Path to a session's generated statusline wrapper script (see
/// [`write_settings`]). Lives next to the settings file that references it,
/// so the two are scrubbed and regenerated together.
pub(crate) fn statusline_script_path(runtime: &std::path::Path, session_id: &str) -> PathBuf {
    let ext = if cfg!(windows) { "ps1" } else { "sh" };
    agents_runtime_dir(runtime).join(format!("{session_id}-statusline.{ext}"))
}

/// Path to a session's statusline auth-header file (mode 0600): it holds the
/// `Authorization: Bearer <key>` line the wrapper's curl reads via `-H @file`.
/// The key rides this file, NOT the curl argv — `/proc/<pid>/cmdline` is
/// world-readable on shared login nodes, so the live curl must never carry
/// the secret as an argument. Same runtime dir / lifecycle as the script.
pub(crate) fn statusline_header_path(runtime: &std::path::Path, session_id: &str) -> PathBuf {
    agents_runtime_dir(runtime).join(format!("{session_id}-statusline.hdr"))
}

/// What follows `{session_id}` in each file name the paths above make (the
/// stamp is the statusline script's own throttle file).
const RUNTIME_FILE_SUFFIXES: [&str; 7] = [
    "-settings.json",
    "-mcp.json",
    "-fork-context.txt",
    "-statusline.sh",
    "-statusline.ps1",
    "-statusline.hdr",
    "-statusline.stamp",
];

/// The session a runtime file name belongs to, if it is one of ours.
pub(crate) fn runtime_file_session(name: &str) -> Option<&str> {
    RUNTIME_FILE_SUFFIXES
        .iter()
        .find_map(|suffix| name.strip_suffix(suffix))
        .filter(|id| !id.is_empty())
}

/// Whether the daemon clears the agents runtime dir itself at start. The OS
/// scrubs the Unix one (`$XDG_RUNTIME_DIR`, `/tmp`); nothing scrubs the
/// Windows one (`%LOCALAPPDATA%\chimaera\run`), where every session would
/// leave its files for good.
const SWEEP_AT_START: bool = cfg!(windows);

/// How long a session's runtime files sit untouched before the startup
/// sweep takes them.
pub(crate) const STALE_RUNTIME_FILE_AGE: Duration = Duration::from_secs(3 * 24 * 60 * 60);

/// The most directory entries one sweep reads: a bound for a pathological
/// folder, far above what days of sessions leave. Past it a session's set
/// may be seen only in part; the next start goes on from there.
const SWEEP_MAX_ENTRIES: usize = 20_000;

/// Clear what earlier daemons' sessions left in the agents runtime dir,
/// where the OS never will ([`SWEEP_AT_START`]). Awaited before the ledger
/// restores sessions, so a restored session finds its files either kept or
/// gone (and writes them anew), never removed under it. `runtime` names the
/// runtime dir (`AppState::runtime_dir_later`); it runs off the reactor,
/// where resolving the dir creates it.
pub(crate) async fn sweep_runtime_files_at_start(
    runtime: impl FnOnce() -> PathBuf + Send + 'static,
) {
    if !SWEEP_AT_START {
        return;
    }
    let swept = tokio::task::spawn_blocking(move || {
        sweep_stale_runtime_files(
            &agents_runtime_dir(&runtime()),
            STALE_RUNTIME_FILE_AGE,
            std::time::SystemTime::now(),
        )
    })
    .await;
    match swept {
        Ok(0) => {}
        Ok(removed) => tracing::info!(removed, "removed stale agent runtime files"),
        Err(error) => tracing::warn!(%error, "the agent runtime sweep failed"),
    }
}

/// Remove the runtime files in `dir` of every session none of whose files
/// changed within `max_age` of `now`; returns how many went. A session's
/// files go together: a respawn reuses the settings and MCP config when both
/// are there, so a refreshed settings file kept beside a removed statusline
/// script would leave the session without its statusline. Names that aren't
/// [`runtime_file_session`]'s, and anything that isn't a plain file, stay.
/// A file that can't be removed (on Windows, one open without delete
/// sharing) is left for the next start.
pub(crate) fn sweep_stale_runtime_files(
    dir: &std::path::Path,
    max_age: Duration,
    now: std::time::SystemTime,
) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    // Per session: its files, and whether any of them is recent. An mtime
    // that can't be read or lies ahead of `now` counts as recent.
    let mut sessions: std::collections::HashMap<String, (Vec<PathBuf>, bool)> =
        std::collections::HashMap::new();
    for entry in entries.take(SWEEP_MAX_ENTRIES).flatten() {
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(runtime_file_session) else {
            continue;
        };
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let recent = meta
            .modified()
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_none_or(|age| age < max_age);
        let (files, any_recent) = sessions.entry(id.to_owned()).or_default();
        files.push(entry.path());
        *any_recent |= recent;
    }
    let mut removed = 0;
    for path in sessions
        .into_values()
        .filter(|(_, any_recent)| !any_recent)
        .flat_map(|(files, _)| files)
    {
        match std::fs::remove_file(&path) {
            Ok(()) => removed += 1,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::debug!(%error, path = %path.display(), "stale runtime file left in place");
            }
        }
    }
    removed
}

/// What a Claude session's generated `--settings` file says about
/// compaction (`chat::claude_compaction`): `enabled` is the conversation's
/// pick, else `agents.autoCompact` On/Off; `at` is `agents.autoCompactAt`.
/// `None` in either leaves the user's own Claude Code settings in charge.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Compaction {
    pub(crate) enabled: Option<bool>,
    pub(crate) at: Option<u8>,
}

/// Write the per-agent Claude Code settings file (hooks -> daemon ingest URL)
/// into the chimaera runtime dir, mode 0600 (it embeds the session secret).
///
/// `theme` merges the scheme-matched theme ("light"/"dark") into the SAME
/// file the hooks ride — verified against claude 2.1.202: a `"theme"` key
/// in a `--settings` file re-themes the TUI. Callers pass `None` when the
/// user's own settings file already sets a theme (respect an explicit
/// choice; only fill the gap).
///
/// `user_statusline` is the user's own `statusLine` config (see
/// `runtimes::claude_user_statusline`): the settings also inject a
/// `statusLine` wrapper script that tees claude's statusline JSON to the
/// ingest route (`?event=statusline` — per-turn model/context/cost for TUI
/// rows) while preserving the user's statusline exactly. Injected under the
/// same condition as the hooks themselves; a user statusLine we cannot
/// reproduce (no single-line command string) wins outright — no injection.
///
/// `mastermind` gates the workspace Mastermind's act-tier MCP tools through
/// claude's own permission system (the dashboard plan §6): `Ask` pre-allows
/// ONLY the read tools (reads never nag; every act call raises claude's
/// native permission prompt), `Auto` pre-allows the whole chimaera server.
/// `None` (every non-mastermind session) writes no permissions block. A
/// running claude never re-reads this file, so a mode change re-creates the
/// session (the PUT mastermind route) rather than editing in place.
#[allow(clippy::too_many_arguments)] // one arg per optional key, like the argv builders
pub(crate) fn write_settings(
    runtime: &std::path::Path,
    session_id: &str,
    key: &str,
    port: u16,
    theme: Option<&str>,
    user_statusline: Option<&serde_json::Value>,
    mastermind: Option<crate::workspaces::MastermindMode>,
    plugin_tools: &[String],
    compaction: Compaction,
) -> anyhow::Result<PathBuf> {
    let url = format!("http://127.0.0.1:{port}/api/v1/agent-events/{session_id}?key={key}");
    let hook = json!({ "type": "http", "url": url, "timeout": 10 });
    let mut hooks = serde_json::Map::new();
    for event in HOOK_EVENTS {
        hooks.insert(event.to_string(), json!([{ "hooks": [hook] }]));
    }
    let mut settings = json!({ "hooks": hooks });
    if let Some(theme) = theme {
        settings["theme"] = json!(theme);
    }
    // The conversation's pick, else `agents.autoCompact` On/Off
    // (`chat::claude_auto_compact`): the flag layer outranks the user's and
    // the project's settings for this session only (claude 2.1.302, Pass 50).
    // `None` (Agent default) leaves the user's own setting in charge.
    if let Some(enabled) = compaction.enabled {
        settings["autoCompactEnabled"] = json!(enabled);
    }
    // The threshold rides the flag layer's `env`, which the CLI copies into
    // its process environment over an inherited value and the user's and
    // project's `env` (2.1.310, Pass 55), for this session only.
    if let Some(percent) = compaction.at {
        settings["env"] =
            json!({ chimaera_agent::claude::AUTOCOMPACT_PCT_VAR: percent.to_string() });
    }
    // Every session pre-allows the prompt-free tools (`notify`, the
    // read-only document tools); a Mastermind adds its tier's gate on top.
    let mut allow: Vec<String> = crate::mcp::ALWAYS_ALLOWED_TOOLS
        .iter()
        .map(|t| format!("mcp__chimaera__{t}"))
        .collect();
    match mastermind {
        // The shared read-tool list (mcp.rs) — codex's ask-mode argv is
        // generated from the same one, so the two harness gates agree.
        Some(crate::workspaces::MastermindMode::Ask) => allow.extend(
            crate::mcp::MASTERMIND_READ_TOOLS
                .iter()
                .map(|t| format!("mcp__chimaera__{t}")),
        ),
        Some(crate::workspaces::MastermindMode::Auto) => allow = vec!["mcp__chimaera".into()],
        None => {}
    }
    // The workspace's extras at spawn (`plugins::spawn_allow`): tools of
    // workbench plugins active there (the user switched them on; each card
    // says it adds them) and agent communication's while it is on. Auto
    // already allows the whole server; an ask-first Mastermind's sends keep
    // their prompt.
    if mastermind != Some(crate::workspaces::MastermindMode::Auto) {
        let ask = mastermind == Some(crate::workspaces::MastermindMode::Ask);
        allow.extend(
            plugin_tools
                .iter()
                .filter(|t| !(ask && *t == crate::comms::SEND_TOOL))
                .map(|t| format!("mcp__chimaera__{t}")),
        );
    }
    settings["permissions"] = json!({ "allow": allow });
    if let Some(passthrough) = statusline_passthrough(user_statusline) {
        let script =
            write_statusline_script(runtime, session_id, key, port, passthrough.as_deref())?;
        settings["statusLine"] =
            json!({ "type": "command", "command": statusline_command(&script) });
        // Mirror the user's padding so their statusline spacing is unchanged.
        if let Some(padding) = user_statusline.and_then(|s| s.get("padding")) {
            settings["statusLine"]["padding"] = padding.clone();
        }
    }

    let path = settings_path(runtime, session_id);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("failed to create {}", dir.display()))?;
    }
    std::fs::write(&path, serde_json::to_vec_pretty(&settings)?)
        .with_context(|| format!("failed to write {}", path.display()))?;
    set_mode(&path, 0o600)?;
    Ok(path)
}

/// The settings `statusLine.command` running the wrapper. Unix: the script
/// path, shell-quoted (claude runs it through a shell, and a user-set state
/// home may carry whitespace). Windows: Windows PowerShell running the
/// `.ps1` — present on every Windows, and the same string parses in
/// PowerShell, `cmd.exe` and Git Bash, whichever claude uses.
fn statusline_command(script: &str) -> String {
    if cfg!(windows) {
        format!(
            "powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"{script}\""
        )
    } else {
        sh_quote(script)
    }
}

/// Write an Antigravity terminal's session settings (`agy --settings <file>`,
/// "settings for this session only, never saved"; mode 0600, the wrapper it
/// names holds the session key's header file): the same statusLine wrapper
/// a Claude TUI gets ([`write_statusline_script`]), here for the
/// conversation id agy puts in the statusLine input (`conversation_id`,
/// empty until the first prompt; agy 1.5.18), plus the usage fields its
/// Claude-shaped input carries. The user's own statusLine (`user`, from
/// `runtimes::agy_user_statusline`) keeps rendering through the wrapper,
/// with its other keys as they were; with none, `stack_with_default` keeps
/// agy's default status line, so the empty wrapper leaves the TUI as it was
/// (seen live: a custom line without it replaces the default). `None` when
/// the user's statusLine cannot be reproduced: their own config stays in
/// charge and the id stays unknown.
pub(crate) fn write_agy_settings(
    runtime: &std::path::Path,
    session_id: &str,
    key: &str,
    port: u16,
    user: Option<&serde_json::Value>,
) -> anyhow::Result<Option<PathBuf>> {
    let Some(passthrough) = statusline_passthrough(user) else {
        return Ok(None);
    };
    let script = write_statusline_script(runtime, session_id, key, port, passthrough.as_deref())?;
    let mut statusline = user
        .and_then(|u| u.as_object())
        .cloned()
        .unwrap_or_default();
    statusline.insert("type".into(), json!("command"));
    statusline.insert("command".into(), json!(statusline_command(&script)));
    if passthrough.is_none() {
        statusline.insert("stack_with_default".into(), json!(true));
    }
    let settings = json!({ "statusLine": statusline });
    let path = settings_path(runtime, session_id);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("failed to create {}", dir.display()))?;
    }
    std::fs::write(&path, serde_json::to_vec_pretty(&settings)?)
        .with_context(|| format!("failed to write {}", path.display()))?;
    set_mode(&path, 0o600)?;
    Ok(Some(path))
}

/// An Antigravity terminal's `--settings` file, written off the reactor
/// ([`write_agy_settings`]). Only for an agy at `AGY_CLI_CHAT_MIN` or newer
/// (`version`, the probed `--version` line): `--settings` arrived in 1.5.0
/// (1.3.4 has none, and an unknown flag would stop the TUI), and the
/// conversation id only matters where a chat runs `agy acp` and can share
/// the conversation. A failure costs only that id, never the spawn: `None`,
/// logged.
pub(crate) async fn agy_session_settings(
    state: &AppState,
    session_id: &str,
    key: &str,
    version: Option<&str>,
) -> Option<PathBuf> {
    if !version.is_some_and(|v| {
        chimaera_agent::acp::agy_version_at_least(v, chimaera_agent::acp::AGY_CLI_CHAT_MIN)
    }) {
        return None;
    }
    let (id, key, port) = (session_id.to_string(), key.to_string(), state.port);
    let user_settings = state.agy_settings_path.clone();
    let runtime = state.runtime_dir_later();
    let written = tokio::task::spawn_blocking(move || {
        let user = crate::runtimes::agy_user_statusline(&user_settings);
        write_agy_settings(&runtime(), &id, &key, port, user.as_ref())
    })
    .await;
    match written {
        Ok(Ok(path)) => path,
        Ok(Err(error)) => {
            tracing::warn!(session = %session_id, %error, "agy session settings not written");
            None
        }
        Err(error) => {
            tracing::warn!(session = %session_id, %error, "agy session settings task failed");
            None
        }
    }
}

/// The conversation id an Antigravity statusLine input names, when it is
/// one a resume could pass (`launcher::safe_arg`, bounded).
fn agy_conversation_id(payload: &serde_json::Value) -> Option<&str> {
    payload
        .get("conversation_id")
        .and_then(|v| v.as_str())
        .filter(|id| id.len() <= 128 && crate::launcher::safe_arg(id))
}

/// Bring a session's existing generated settings file up to date for a
/// respawn that reuses it (a view switch or rewind): `enabled`, when set, is
/// the conversation's latest pick, which a live toggle changed only in the
/// running process; the threshold follows `agents.autoCompactAt` as it is
/// now, written or removed, since a respawn is the session's next start.
/// Everything else in the file is kept as written.
pub(crate) fn refresh_settings_compaction(
    path: &std::path::Path,
    compaction: Compaction,
) -> anyhow::Result<()> {
    let body = std::fs::read(path).with_context(|| format!("failed to read {}", path.display()))?;
    let mut settings: serde_json::Value = serde_json::from_slice(&body)
        .with_context(|| format!("failed to parse {}", path.display()))?;
    let object = settings
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("{} is not a JSON object", path.display()))?;
    let before = object.clone();
    if let Some(enabled) = compaction.enabled {
        object.insert("autoCompactEnabled".into(), json!(enabled));
    }
    let var = chimaera_agent::claude::AUTOCOMPACT_PCT_VAR;
    match compaction.at {
        Some(percent) => {
            let env = object.entry("env").or_insert_with(|| json!({}));
            if let Some(env) = env.as_object_mut() {
                env.insert(var.into(), json!(percent.to_string()));
            }
        }
        None => {
            if let Some(env) = object.get_mut("env").and_then(|env| env.as_object_mut()) {
                env.remove(var);
                if env.is_empty() {
                    object.remove("env");
                }
            }
        }
    }
    if *object == before {
        return Ok(());
    }
    std::fs::write(path, serde_json::to_vec_pretty(&settings)?)
        .with_context(|| format!("failed to write {}", path.display()))?;
    set_mode(path, 0o600)
}

/// Whether/how to wrap the user's statusline: `Some(passthrough_command)` =
/// inject the wrapper (piping stdin through the command when one exists;
/// with none the wrapper prints nothing and claude renders no statusline —
/// the TUI looks unchanged either way). `None` = the user's statusLine can't
/// be reproduced faithfully (not a single-line `command`), so injection is
/// skipped entirely and their own config applies untouched.
fn statusline_passthrough(user: Option<&serde_json::Value>) -> Option<Option<String>> {
    let Some(user) = user else {
        return Some(None);
    };
    // Only the documented `command` type is reproducible.
    if user
        .get("type")
        .and_then(|t| t.as_str())
        .is_some_and(|t| t != "command")
    {
        return None;
    }
    match user.get("command").and_then(|c| c.as_str()).map(str::trim) {
        None | Some("") => Some(None),
        // A multi-line command can't be embedded on the wrapper's pipe line.
        Some(cmd) if cmd.contains('\n') || cmd.contains('\r') => None,
        // Windows: which shell claude runs the user's command through (Git
        // Bash or PowerShell) isn't knowable here, so it is not re-run from
        // the wrapper; theirs applies untouched.
        Some(_) if cfg!(windows) => None,
        Some(cmd) => Some(Some(cmd.to_string())),
    }
}

/// Write the statusline wrapper script (mode 0700 — the URL embeds the
/// session secret): tee stdin to the ingest route in the background, then
/// pipe the same stdin through the user's own statusline command, if any.
/// Shell-single-quote a string for embedding in generated sh source (and
/// for the settings `command`, which claude runs through a shell): the one
/// escape single quotes need is closing, backslash-quoting, reopening.
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Returns the script path as the string the settings `command` carries.
fn write_statusline_script(
    runtime: &std::path::Path,
    session_id: &str,
    key: &str,
    port: u16,
    passthrough: Option<&str>,
) -> anyhow::Result<String> {
    // The URL is SECRET-FREE: the key would otherwise ride the curl argv, and
    // /proc/<pid>/cmdline is world-readable on the shared login nodes — any
    // other user could scrape the session id + key and reach this session's
    // MCP endpoint (for a Mastermind, its act tools). Instead the key lives in
    // a 0600 header file curl reads via `-H @file` (below), off argv entirely.
    let url = format!("http://127.0.0.1:{port}/api/v1/agent-events/{session_id}?event=statusline");
    // Write the Bearer-header file (0600) the wrapper's curl authenticates
    // with. Same runtime dir as the script; regenerated on every spawn.
    let hdr_path = statusline_header_path(runtime, session_id);
    if let Some(dir) = hdr_path.parent() {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("failed to create {}", dir.display()))?;
    }
    std::fs::write(&hdr_path, format!("Authorization: Bearer {key}\n"))
        .with_context(|| format!("failed to write {}", hdr_path.display()))?;
    set_mode(&hdr_path, 0o600)?;
    let stamp = statusline_script_path(runtime, session_id).with_extension("stamp");
    #[cfg(windows)]
    let script = {
        let _ = passthrough;
        statusline_powershell(&url, &hdr_path, &stamp)
    };
    #[cfg(not(windows))]
    let script = statusline_sh(&url, &hdr_path, &stamp, passthrough);
    let path = statusline_script_path(runtime, session_id);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("failed to create {}", dir.display()))?;
    }
    std::fs::write(&path, script).with_context(|| format!("failed to write {}", path.display()))?;
    set_mode(&path, 0o700)?;
    Ok(path.to_string_lossy().into_owned())
}

/// The Windows wrapper (Windows PowerShell 5.1, present on every Windows):
/// the same throttled POST as the sh one, authenticated from the same header
/// file, posting at once when the conversation id changed (agy's, as the sh
/// one). It runs in the foreground — a PowerShell process can't leave a
/// request behind — so the request is bounded to 2 s against the loopback
/// daemon. No passthrough: see `statusline_passthrough`.
#[cfg_attr(not(windows), allow(dead_code))]
fn statusline_powershell(url: &str, hdr_path: &std::path::Path, stamp: &std::path::Path) -> String {
    let ps = |s: &str| format!("'{}'", s.replace('\'', "''"));
    let url = ps(url);
    let hdr = ps(&hdr_path.to_string_lossy());
    let conv_stamp = ps(&stamp.with_extension("conv").to_string_lossy());
    let stamp = ps(&stamp.to_string_lossy());
    format!(
        // ASCII only: Windows PowerShell reads a BOM-less script in the
        // ANSI code page.
        "# generated by chimaera - do not edit (rewritten on session spawn)\r\n\
         # Sends the agent's statusline JSON to the chimaera daemon (usage and\r\n\
         # conversation id, at most one POST per 2s unless the id changed).\r\n\
         $ErrorActionPreference = 'SilentlyContinue'\r\n\
         try {{ [Console]::InputEncoding = [System.Text.Encoding]::UTF8 }} catch {{ }}\r\n\
         $payload = [Console]::In.ReadToEnd()\r\n\
         $now = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()\r\n\
         [long]$last = 0\r\n\
         if (Test-Path -LiteralPath {stamp}) {{\r\n\
         \x20 $raw = Get-Content -LiteralPath {stamp} -Raw\r\n\
         \x20 if (-not [long]::TryParse(\"$raw\".Trim(), [ref]$last)) {{ $last = 0 }}\r\n\
         }}\r\n\
         $conv = ''\r\n\
         if ($payload -match '\"conversation_id\"\\s*:\\s*\"([^\"]*)\"') {{ $conv = $Matches[1] }}\r\n\
         $lastconv = ''\r\n\
         if (Test-Path -LiteralPath {conv_stamp}) {{ $lastconv = \"$(Get-Content -LiteralPath {conv_stamp} -Raw)\".Trim() }}\r\n\
         if ((($now - $last) -ge 2) -or ($conv -ne $lastconv)) {{\r\n\
         \x20 Set-Content -LiteralPath {stamp} -Value \"$now\" -NoNewline\r\n\
         \x20 Set-Content -LiteralPath {conv_stamp} -Value \"$conv\" -NoNewline\r\n\
         \x20 try {{\r\n\
         \x20   $line = (Get-Content -LiteralPath {hdr} -Raw).Trim()\r\n\
         \x20   $auth = $line.Substring($line.IndexOf(':') + 1).Trim()\r\n\
         \x20   $body = [System.Text.Encoding]::UTF8.GetBytes($payload)\r\n\
         \x20   Invoke-WebRequest -Uri {url} -Method Post -UseBasicParsing -TimeoutSec 2 \
         -Headers @{{ Authorization = $auth }} -ContentType 'application/json' -Body $body | Out-Null\r\n\
         \x20 }} catch {{ }}\r\n\
         }}\r\n"
    )
}

/// The POSIX wrapper (see [`write_statusline_script`]).
#[cfg_attr(windows, allow(dead_code))]
fn statusline_sh(
    url: &str,
    hdr_path: &std::path::Path,
    stamp: &std::path::Path,
    passthrough: Option<&str>,
) -> String {
    let conv_stamp = stamp.with_extension("conv");
    // The runtime dir usually has a safe charset, but a user-set
    // CHIMAERA_HOME (or a dev build's home dir) can carry spaces or quotes —
    // embed it shell-quoted so the script never breaks on its own path.
    // The URL is generated hex/digits; quoted anyway for uniformity.
    let stamp = sh_quote(&stamp.to_string_lossy());
    let conv_stamp = sh_quote(&conv_stamp.to_string_lossy());
    let url_q = sh_quote(url);
    let hdr_q = sh_quote(&hdr_path.to_string_lossy());
    // The POST is throttled to one per 2s via an epoch stamp file: claude
    // repaints the statusline continuously while streaming, and an
    // unthrottled tee would fork curl per repaint on a shared login node.
    // The daemon quantizes to whole percent/cents anyway, so nothing is
    // lost. The user's own statusline (below) still runs on EVERY repaint —
    // their TUI must look unchanged. The stamp read is the shell's `read`
    // builtin (zero forks per repaint — only the gated curl forks); read
    // reports EOF-without-newline as failure while still filling the
    // variable, so the value survives `|| :` and the case guards empty or
    // corrupt content.
    //
    // A changed conversation id (agy's `conversation_id`: empty before the
    // first prompt, then the id, a new one after `/resume` or `/new`) posts
    // at once, whatever the throttle says: the id decides the view switch
    // and the restart's resume, and agy may not repaint again soon. It is
    // cut out with parameter expansion (no fork); Claude's input has no such
    // key, so its id stays empty and only the throttle applies.
    let mut script = format!(
        "#!/bin/sh\n\
         # generated by chimaera — do not edit (rewritten on session spawn)\n\
         # Tees the agent's statusline JSON to the chimaera daemon (usage and\n\
         # conversation id, at most one POST per 2s unless the id changed);\n\
         # your own statusline, if configured, still renders exactly as before.\n\
         input=$(cat)\n\
         now=$(date +%s)\n\
         last=0\n\
         if [ -f {stamp} ]; then IFS= read -r last < {stamp} || :; fi\n\
         case $last in ''|*[!0-9]*) last=0;; esac\n\
         conv=\n\
         case $input in *'\"conversation_id\"'*) conv=${{input#*'\"conversation_id\"'}}; conv=${{conv#*'\"'}}; conv=${{conv%%'\"'*}};; esac\n\
         lastconv=\n\
         if [ -f {conv_stamp} ]; then IFS= read -r lastconv < {conv_stamp} || :; fi\n\
         if [ \"$((now - last))\" -ge 2 ] || [ \"$conv\" != \"$lastconv\" ]; then\n\
         printf '%s' \"$now\" > {stamp}\n\
         printf '%s' \"$conv\" > {conv_stamp}\n\
         printf '%s' \"$input\" | curl -s -m 5 -H @{hdr_q} -H 'Content-Type: application/json' \
         --data-binary @- {url_q} >/dev/null 2>&1 &\n\
         fi\n"
    );
    if let Some(cmd) = passthrough {
        // %s\n, not %s: $(cat) stripped the trailing newline claude sent,
        // and a line-oriented user statusline (`read -r line && render`)
        // treats EOF-without-newline as failure and renders nothing.
        script.push_str(&format!("printf '%s\\n' \"$input\" | {cmd}\n"));
    }
    script
}

/// The per-session MCP endpoint URL with key-in-URL auth — for the claude
/// `--mcp-config` writer, whose file is 0600 (an agent's MCP client cannot
/// know the daemon bearer token).
pub(crate) fn mcp_url(session_id: &str, key: &str, port: u16) -> String {
    format!("http://127.0.0.1:{port}/api/v1/mcp/{session_id}?key={key}")
}

/// The secret-free MCP endpoint URL — for the codex `-c mcp_servers`
/// injection, whose config rides world-readable argv: the key travels in
/// the spawn env instead (`launcher::CODEX_MCP_KEY_ENV` →
/// `bearer_token_env_var` → `Authorization: Bearer`).
pub(crate) fn mcp_url_bare(session_id: &str, port: u16) -> String {
    format!("http://127.0.0.1:{port}/api/v1/mcp/{session_id}")
}

/// Write the per-agent MCP config wiring claude to this daemon's
/// linked-terminal tools (`--mcp-config`; merges with the user's own MCP
/// servers). Mode 0600 — the URL embeds the session secret.
pub(crate) fn write_mcp_config(
    runtime: &std::path::Path,
    session_id: &str,
    key: &str,
    port: u16,
) -> anyhow::Result<PathBuf> {
    let url = mcp_url(session_id, key, port);
    let config = json!({
        "mcpServers": { "chimaera": { "type": "http", "url": url } }
    });
    let path = mcp_config_path(runtime, session_id);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("failed to create {}", dir.display()))?;
    }
    std::fs::write(&path, serde_json::to_vec_pretty(&config)?)
        .with_context(|| format!("failed to write {}", path.display()))?;
    set_mode(&path, 0o600)?;
    Ok(path)
}

#[derive(Deserialize)]
pub(crate) struct IngestQuery {
    #[serde(default)]
    key: String,
    /// Non-hook deliveries on the same route: the statusline wrapper posts
    /// with `event=statusline` (its payload has no meaningful
    /// `hook_event_name` for the state machine).
    #[serde(default)]
    event: Option<String>,
}

/// The bare token from an `Authorization: Bearer <token>` header, if present
/// and well-formed. The statusline wrapper's curl authenticates this way so
/// the key stays off its argv.
fn bearer_token(headers: &axum::http::HeaderMap) -> Option<&str> {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
}

/// Keep the record's notice text current from hook payloads (the TUI path;
/// chat sessions also receive hooks, but their protocol events carry richer
/// words, so a generic hook message never overwrites a note already set).
fn note_for_notices(record: &mut AgentRecord, event: &str, payload: &serde_json::Value) {
    let text = |key: &str| payload.get(key).and_then(|v| v.as_str()).unwrap_or("");
    match event {
        // A new prompt starts a new story; whatever the last edge was about
        // is history.
        "UserPromptSubmit" => record.notice_note = None,
        // A permission prompt is the current fact: its message replaces any
        // older note. Other notifications (the idle "waiting for your input")
        // only fill a gap — chat sessions also get these hooks, and their
        // protocol events carry richer words.
        "Notification" if map_event(event, payload) == Some(AgentState::NeedsPermission) => {
            record.set_notice_note(text("message"), false);
        }
        "Notification" if record.notice_note.is_none() => {
            record.set_notice_note(text("message"), false);
        }
        // Newer claude builds hand the turn's final prose to the Stop hook;
        // older ones send none (the notice then says only "Finished").
        "Stop" => {
            let reply = text("last_assistant_message");
            if !reply.trim().is_empty() {
                record.set_notice_note(reply, false);
            }
        }
        "StopFailure" => {
            let why = [text("error_message"), text("message"), text("error_type")]
                .into_iter()
                .find(|t| !t.trim().is_empty())
                .unwrap_or("");
            record.set_notice_note(why, false);
        }
        _ => {}
    }
}

/// POST /api/v1/agent-events/{id}?key={secret} — Claude Code hook ingestion.
///
/// Not behind bearer auth (claude's hook cannot know the daemon token); the
/// per-session random key authorizes it. The hooks (`type:http`, made in
/// claude's own process) pass it as `?key=`; the statusline wrapper, which
/// shells out to `curl`, passes it as `Authorization: Bearer` instead so the
/// secret never rides a world-readable curl argv — both channels carry the
/// same per-session key and either satisfies the check.
pub(crate) async fn ingest(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<IngestQuery>,
    headers: axum::http::HeaderMap,
    Json(payload): Json<serde_json::Value>,
) -> Response {
    // The presented key rides one of two disjoint channels: the `?key=` query
    // param (the http hooks — always present) or, when that is absent, the
    // `Authorization: Bearer` header (the statusline curl, which keeps the key
    // off its argv). Query-first so an unrelated Authorization header (a
    // client that always sends the daemon token) can't shadow the hook key.
    let presented_key = if query.key.is_empty() {
        bearer_token(&headers).unwrap_or_default()
    } else {
        query.key.as_str()
    };
    // Statusline heartbeat (the generated wrapper posts the TUI's statusline
    // JSON with `?event=statusline`): quantized usage telemetry only — it
    // never touches the hook state machine. Liberal ingest: an unknown shape
    // is logged and dropped, never an error back at the wrapper.
    if query.event.as_deref() == Some("statusline") {
        let changed = {
            let mut agents = crate::lock(&state.agents);
            let Some(record) = agents.get_mut(&id) else {
                return (
                    StatusCode::NOT_FOUND,
                    Json(json!({"error": format!("unknown agent session {id}")})),
                )
                    .into_response();
            };
            if record.key != presented_key {
                return (StatusCode::FORBIDDEN, Json(json!({"error": "bad key"}))).into_response();
            }
            // An Antigravity terminal names its conversation here (its
            // only report of it); it follows a `/resume` or `/new` inside
            // the TUI. Empty until the first prompt: nothing to keep yet.
            let mut changed = false;
            if record.kind == AgentKind::Antigravity {
                if let Some(native) = agy_conversation_id(&payload) {
                    if record.native_id.as_deref() != Some(native) {
                        record.native_id = Some(native.to_string());
                        changed = true;
                    }
                }
            }
            let usage = statusline_usage(&payload);
            if usage.is_empty() {
                tracing::debug!(session = %id, "statusline payload carried no usage fields; dropped");
            } else if record.usage.as_ref() != Some(&usage) {
                record.usage = Some(usage);
                changed = true;
            }
            changed
        };
        // Key checked above: the record's running totals (history).
        crate::history::observe_statusline(&state, &id, &payload);
        if changed {
            state.changes.notify_waiters();
        }
        return Json(json!({})).into_response();
    }

    // `event` comes from the payload, not the record — compute it before the
    // lock so the guard's block below stays tight.
    let event = payload
        .get("hook_event_name")
        .and_then(|e| e.as_str())
        .unwrap_or("");

    let mut changed = false;
    let mut touched_path: Option<String> = None;
    // Mutate the AgentRecord under the agents lock in a block that ENDS —
    // dropping the guard — before the `.await` below. A `std::sync` guard must
    // never be live across an await (the future would be !Send), and an
    // explicit `drop` isn't enough here: the `let-else` borrow keeps the guard
    // in the async state machine, so it must go out of scope lexically.
    let compute_ctx_pending = {
        let mut agents = crate::lock(&state.agents);
        let Some(record) = agents.get_mut(&id) else {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({"error": format!("unknown agent session {id}")})),
            )
                .into_response();
        };
        if record.key != presented_key {
            return (StatusCode::FORBIDDEN, Json(json!({"error": "bad key"}))).into_response();
        }

        // Every hook payload carries the current transcript_path (verified against
        // claude 2.1.196), so capture it from any event — SessionStart does not
        // reliably fire for hooks injected via --settings.
        if let Some(path) = payload.get("transcript_path").and_then(|p| p.as_str()) {
            let path = PathBuf::from(path);
            if record.transcript_path.as_ref() != Some(&path) {
                record.transcript_path = Some(path);
                changed = true;
            }
        }

        // The first prompt becomes the provisional display name (it loses to any
        // customTitle/aiTitle transcript record; see AgentRecord::display_name).
        if event == "UserPromptSubmit" && record.first_prompt.is_none() {
            if let Some(prompt) = payload.get("prompt").and_then(|p| p.as_str()) {
                let prompt = prompt.trim();
                if !prompt.is_empty() {
                    record.first_prompt = Some(prompt.to_string());
                    changed = true;
                }
            }
        }

        // File-writing tools feed the touched-files list (clickable "N files"
        // chips in the UI). Real payloads verified against claude 2.1.196: the
        // path lives in tool_input.file_path (notebook_path for NotebookEdit).
        if event == "PostToolUse" {
            if let Some(path) = touched_file(&payload) {
                changed |= record.touch_file(path);
                touched_path = Some(path.to_string());
            }
        }

        // Live-subagent roster for the dashboard cards. Payload identity is
        // parsed liberally (`agent_state::subagent_identity`); an unknown
        // shape is logged and dropped, never an ingest error.
        match event {
            "SubagentStart" => match subagent_identity(&payload) {
                Some((sub_id, label)) => {
                    changed |= record.subagent_started(sub_id, label, crate::session_view::now_ms())
                }
                None => {
                    tracing::debug!(session = %id, "SubagentStart without agent identity; dropped")
                }
            },
            "SubagentStop" => match subagent_identity(&payload) {
                Some((sub_id, _)) => changed |= record.subagent_stopped(sub_id),
                None => {
                    tracing::debug!(session = %id, "SubagentStop without agent identity; dropped")
                }
            },
            // A turn/session end means every live subagent is done — clear
            // stragglers whose SubagentStop never arrived.
            "Stop" | "StopFailure" | "SessionEnd" if !record.subagents.is_empty() => {
                record.subagents.clear();
                changed = true;
            }
            _ => {}
        }

        // What the main thread is blocked on (agent communication reports
        // it to a sender). Off the wire, so it never counts as a change.
        if subagent_identity(&payload).is_none() {
            record.note_main_call(event, &payload, crate::session_view::now_ms());
        }

        // One-line "what it's doing now" for the dashboard card, replaced
        // per event and cleared at turn boundaries.
        if let Some(update) = now_line_update(event, &payload) {
            if record.now_line != update {
                record.now_line = update;
                changed = true;
            }
        }

        if let Some(next) = map_event(event, &payload) {
            if record.state != next {
                record.state = next;
                changed = true;
            }
        }
        note_for_notices(record, event, &payload);

        // Compute-session context wants delivering on whichever carrier
        // fires first (see below); the record's flag is only SET once the
        // context actually exists — checked outside this lock.
        matches!(event, "SessionStart" | "UserPromptSubmit") && !record.compute_ctx_delivered
    };

    // A hook fired inside a subagent (`agent_id` set — verified claude
    // 2.1.289) speaks for the subagent, not the session: its `cwd` is the
    // subagent's folder, and what this answers lands in the subagent's
    // context.
    let own_hook = subagent_identity(&payload).is_none();

    // Every hook payload carries claude's current `cwd`: an agent that
    // enters a worktree mid-session is shown there (git session tracker).
    // A subagent's is its own worktree under `isolation: "worktree"` while
    // the session itself has not moved, so those never move it.
    if own_hook {
        if let Some(cwd) = payload.get("cwd").and_then(|c| c.as_str()) {
            changed |= state.git.sessions.note_hook_cwd(&id, cwd);
        }
    }
    if event == "Stop" {
        crate::git::session_turn_end(&state, &id);
    }

    if changed {
        state.changes.notify_waiters();
    }
    // The session's record: TUI turns and file-write times (history).
    crate::history::observe_hook(
        &state,
        &id,
        event,
        payload.get("transcript_path").and_then(|p| p.as_str()),
        touched_path.as_deref(),
    );

    // The Timeline's hooks tier: claude TUIs only. Claude CHAT sessions fire
    // the same `--settings` hooks, and the protocol already records their
    // turns — gate on the PTY registry (and skip a view switch in flight) or
    // every chat turn lands twice.
    if state.sessions.get(&id).is_some() && !crate::lock(&state.chat_switching).contains_key(&id) {
        let now = crate::timeline::now_ms();
        let draft = {
            let mut tui = crate::lock(&state.tui_episodes);
            match event {
                "UserPromptSubmit" => payload
                    .get("prompt")
                    .and_then(|p| p.as_str())
                    .and_then(|p| tui.prompt(&id, now, p)),
                "PostToolUse" => {
                    tui.tool(&id, touched_path.as_deref());
                    None
                }
                // Stop carries the final message (`last_assistant_message`,
                // present in the claude 2.1.259 Stop hook input); a repeat
                // Stop with no open turn is dropped.
                "Stop" => tui.stop(
                    &id,
                    now,
                    "finished",
                    payload
                        .get("last_assistant_message")
                        .and_then(|m| m.as_str()),
                ),
                "StopFailure" => tui.stop(&id, now, "errored", None),
                "SessionEnd" => tui.stop(&id, now, "exited", None),
                _ => None,
            }
        };
        // Queued, so the hook answers first: the Knowledge check asks a
        // plugin, and claude waits on this answer (a 10 s hook timeout).
        if let Some(draft) = draft {
            crate::episodes::record(&state, &id, draft, "hooks");
        }
        if event == "UserPromptSubmit" {
            crate::episodes::turn_started(&state, &id);
        }
    }

    // An agent writing a file is the signature git refresh trigger: the hook we
    // already ingest IS the mechanism — no polling, no terminal-text parsing.
    if let Some(path) = touched_path {
        crate::git::mark_path_dirty(&state, &path).await;
    }

    // Cluster context: a daemon running INSIDE a Slurm job (a cluster
    // workspace job) tells its agents where they run, what the job holds,
    // when it ends and the cluster's rules for agents; a login-node daemon
    // the user allowed tells them they are on a shared login node. Via the
    // hook response's `additionalContext` — the only chimaera-owned channel
    // that reaches BOTH surfaces (TUI and chat ride the same `--settings`
    // hooks) without touching any user-owned file ($HOME is a shared
    // filesystem, so a CLAUDE.md edit would leak into every node's
    // sessions). Delivered once per record, on whichever carrier fires
    // first: SessionStart covers chat mode (hooks fire normally under
    // stream-json EXCEPT UserPromptSubmit — PROTOCOL.md), the first
    // UserPromptSubmit covers TUIs where SessionStart has been unreliable
    // (see the transcript_path note above). Off-cluster `agent_context` is
    // None after one Option check and one atomic load — response unchanged.
    let mut context: Vec<String> = Vec::new();
    if compute_ctx_pending {
        if let Some(ctx) = state.compute.agent_context().await {
            let mut agents = crate::lock(&state.agents);
            // Re-check under the lock: a concurrent hook may have delivered
            // it between the block above and here.
            if let Some(record) = agents.get_mut(&id) {
                if !record.compute_ctx_delivered {
                    record.compute_ctx_delivered = true;
                    context.push(ctx);
                }
            }
        }
    }

    // `@term:` mentions in the user's prompt auto-link those terminals to
    // this agent (the mention is the consent — this hook only fires for the
    // human's composer input). The notes flow back as context, so the agent
    // knows the link exists without a discovery round-trip.
    if event == "UserPromptSubmit" {
        if let Some(prompt) = payload.get("prompt").and_then(|p| p.as_str()) {
            context.extend(crate::mcp::autolink_mentions(&state, &id, prompt));
        }
    }

    // Active plugins: each may add one line on a carrier that already
    // fires — never a new turn. Nothing switched on returns before any work.
    if matches!(event, "SessionStart" | "UserPromptSubmit") {
        context.extend(crate::plugins::runtime::hook(&state, &id, event).await);
    }

    // Messages from other agents ride the same carriers: at the agent's
    // next step (PostToolUse — live-verified to reach claude in chat mode
    // too, PROTOCOL.md Pass 39), with the user's prompt, or at start. Never
    // a new turn; nothing waiting adds nothing. A subagent's hook is never
    // the carrier: the message would be marked read inside a context the
    // session's own agent never sees — it waits for the session's next step.
    if own_hook {
        context.extend(crate::comms::hook_context(&state, &id, event).await);
    }

    // Two live sessions here wrote the same file: this one hears about the
    // other, once per file per pair (claude reads PostToolUse and
    // UserPromptSubmit context alike). Nothing locks; with no overlap this
    // adds nothing and the answer stays byte-identical.
    if own_hook && matches!(event, "PostToolUse" | "UserPromptSubmit") {
        context.extend(crate::history::same_file_lines(&state, &id));
    }

    // `context` is only ever non-empty for SessionStart, UserPromptSubmit or
    // PostToolUse — all carry `additionalContext` — so `event` is always the
    // right hookEventName here (`comms::hook_context` answers no other).
    if !context.is_empty() {
        return Json(json!({
            "hookSpecificOutput": {
                "hookEventName": event,
                "additionalContext": context.join("\n"),
            }
        }))
        .into_response();
    }

    Json(json!({})).into_response()
}

/// Transcript poll interval: 2s in production, fast in tests. (Shared with
/// the install-session watcher in `runtimes`.)
pub(crate) fn poll_interval() -> Duration {
    if cfg!(test) {
        Duration::from_millis(50)
    } else {
        Duration::from_secs(2)
    }
}

/// Watch one agent session for its lifetime: tail-poll the transcript for
/// title records and retire the agent record into the workspace's recents
/// (broadcasting a change) once the underlying PTY session is gone. Every
/// agent session starts here exactly once (a view switch or rewind keeps its
/// watcher), so this is also where its history record opens.
pub(crate) fn spawn_agent_watch(
    state: Arc<AppState>,
    session_id: String,
    started_by: crate::history::StartedBy,
) {
    crate::history::open(&state, &session_id, started_by);
    tokio::spawn(async move {
        let mut tailed: Option<PathBuf> = None;
        let mut cursor = TailCursor::default();
        // Last name facts seen live, for the recents entry: SessionInfo is
        // gone by the time the death tick fires.
        let mut last_pin: Option<String> = None;
        let mut last_osc: Option<String> = None;
        loop {
            tokio::time::sleep(poll_interval()).await;

            // Liveness spans BOTH registries: an agent session may run as a
            // PTY TUI or as a structured chat driver (and hop between them
            // via the view toggle) under one id. Retiring on PTY absence
            // alone would kill every chat session ~2s after spawn.
            let info = state.sessions.get(&session_id);
            if info.is_none() && !crate::chat::session_alive(&state, &session_id) {
                // A daemon stop ends chat drivers on purpose and the ledger
                // resurrects them: not a death to remember in Recents.
                if state.stopping.load(std::sync::atomic::Ordering::Relaxed) {
                    return;
                }
                // This loop only retires on PTY absence — a chat driver keeps
                // the session alive via `session_alive`, and its own exit path
                // retires first — so the surface here is always the terminal.
                // A hook turn still open at death never gets its Stop.
                crate::lock(&state.tui_episodes).forget(&session_id);
                state.comms.forget_session(&session_id);
                crate::plugins::runtime::session_ended(&state, &session_id);
                crate::recents::retire(
                    &state,
                    &session_id,
                    last_pin.as_deref(),
                    last_osc.as_deref(),
                    chimaera_agent::model::SessionUi::Term,
                );
                return;
            }
            if let Some(info) = info {
                last_pin = info.renamed.then(|| info.name.clone());
                if info.title.is_some() {
                    last_osc = info.title;
                }
            }

            let path = {
                let agents = crate::lock(&state.agents);
                let Some(record) = agents.get(&session_id) else {
                    return; // record withdrawn elsewhere
                };
                record.transcript_path.clone()
            };
            let Some(path) = path else { continue };
            if tailed.as_ref() != Some(&path) {
                tailed = Some(path.clone());
                cursor = TailCursor::default();
            }

            // The pass is file I/O over a transcript that can be tens of MB
            // on a resume: one blocking hop for the whole pass (the idiom
            // `recents` uses for the same files), never on a reactor worker.
            let pass = {
                let path = path.clone();
                let mut cur = std::mem::take(&mut cursor);
                tokio::task::spawn_blocking(move || {
                    let read = read_appended_lines(&path, &mut cur);
                    (cur, read)
                })
                .await
            };
            let read = match pass {
                Ok((cur, read)) => {
                    cursor = cur;
                    read
                }
                Err(join) => {
                    // The cursor went with the task: the next pass re-reads
                    // from the start, which the title filter keeps cheap.
                    tracing::debug!(session = %session_id, %join, "transcript tail task failed");
                    continue;
                }
            };
            let read = match read {
                Ok(read) => read,
                Err(err) => {
                    tracing::debug!(session = %session_id, path = %path.display(), %err,
                        "transcript tail read failed");
                    continue;
                }
            };
            if !read.grew {
                continue;
            }
            let lines = read.lines;

            let mut changed = false;
            {
                let mut agents = crate::lock(&state.agents);
                let Some(record) = agents.get_mut(&session_id) else {
                    return;
                };
                for line in &lines {
                    changed |= apply_title_line(line, record);
                }
                // Reaching here means the transcript grew: the agent is
                // producing content, so clear a stale "needs you" no hook
                // flipped back (see `cleared_by_output`).
                if let Some(next) = cleared_by_output(record.state) {
                    record.state = next;
                    changed = true;
                }
            }
            if changed {
                state.changes.notify_waiters();
            }
        }
    });
}

/// A single transcript line past this is truncated to its prefix and left
/// to fail the JSON parse: transcripts carry multi-MB tool outputs on one
/// line, and nothing here needs them intact. Together with the read buffer
/// this is a pass's whole RSS bound — the delta itself is never materialized.
const LINE_MAX: usize = 256 * 1024;
/// Read buffer for a tail pass: a multi-MB catch-up is a few hundred reads,
/// each one syscall on the blocking thread that runs the pass.
const TAIL_READ_BUF: usize = 256 * 1024;

/// Where the tail-poll is in a transcript: the byte offset to resume from and
/// the newline-less fragment carried over from the previous pass.
#[derive(Default)]
struct TailCursor {
    offset: u64,
    partial: Vec<u8>,
}

/// One tail pass: the title-shaped lines to apply, and whether the
/// transcript grew at all — any appended bytes, complete line or not, are
/// evidence the agent is writing (a one-way state clear, see
/// `cleared_by_output`), while a pass may consume bytes and keep no line.
struct TailRead {
    lines: Vec<String>,
    grew: bool,
}

/// Read bytes appended to `path` since `cursor.offset`, returning the complete
/// title-shaped lines — the only records the watcher acts on
/// (`agent_state::is_title_line`) — so a resumed session's multi-MB transcript
/// costs one pass with bounded memory: the reader streams through a fixed
/// buffer and holds at most one `LINE_MAX` line. A trailing partial line is
/// carried in the cursor until its newline arrives. Truncation (file shrank
/// below the offset) restarts from the beginning. BLOCKING: call from
/// `spawn_blocking`.
fn read_appended_lines(
    path: &std::path::Path,
    cursor: &mut TailCursor,
) -> std::io::Result<TailRead> {
    use std::io::{BufRead, Read, Seek, SeekFrom};

    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    if len < cursor.offset {
        cursor.offset = 0;
        cursor.partial.clear();
    }
    if len == cursor.offset {
        return Ok(TailRead {
            lines: Vec::new(),
            grew: false,
        });
    }
    file.seek(SeekFrom::Start(cursor.offset))?;
    let start = cursor.offset;
    // Bound the pass to the delta measured above: a transcript growing under
    // the read must not stretch it indefinitely.
    let mut reader =
        std::io::BufReader::with_capacity(TAIL_READ_BUF, file.take(len - cursor.offset));
    let mut lines = Vec::new();
    loop {
        // The cursor already covers everything consumed, so a read that dies
        // mid-pass (an NFS hiccup) hands back the lines parsed so far rather
        // than losing them with their bytes; the next pass resumes after.
        let buf = match reader.fill_buf() {
            Ok(buf) => buf,
            Err(err) if !lines.is_empty() || cursor.offset > start => {
                tracing::debug!(path = %path.display(), %err, "transcript read ended early");
                break;
            }
            Err(err) => return Err(err),
        };
        if buf.is_empty() {
            break;
        }
        let (piece, complete) = match buf.iter().position(|&b| b == b'\n') {
            Some(i) => (&buf[..i], true),
            None => (buf, false),
        };
        if cursor.partial.len() < LINE_MAX {
            let room = LINE_MAX - cursor.partial.len();
            cursor
                .partial
                .extend_from_slice(&piece[..piece.len().min(room)]);
        }
        let consumed = piece.len() + usize::from(complete);
        reader.consume(consumed);
        cursor.offset += consumed as u64;
        if complete {
            // Borrowed for valid UTF-8 — no copy unless the line is kept.
            let text = String::from_utf8_lossy(&cursor.partial);
            if crate::agent_state::is_title_line(&text) {
                lines.push(text.into_owned());
            }
            cursor.partial.clear();
        }
    }
    Ok(TailRead { lines, grew: true })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A runtime dir of the calling test's own, removed when it ends.
    fn run_dir() -> PathBuf {
        static DIRS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        chimaera_core::test_support::temp_path(format!(
            "chimaera-agents-run-{}-{}",
            std::process::id(),
            DIRS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ))
    }

    #[test]
    fn auto_compact_rides_the_session_settings_file() {
        let rt = run_dir();
        let sid = fresh_session_id();
        let key = fresh_agent_key();
        let path = write_settings(
            &rt,
            &sid,
            &key,
            43999,
            None,
            None,
            None,
            &[],
            Compaction {
                enabled: Some(false),
                at: Some(70),
            },
        )
        .unwrap();
        let read = || -> serde_json::Value {
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap()
        };
        assert_eq!(read()["autoCompactEnabled"], json!(false));
        assert_eq!(
            read()["env"]["CLAUDE_AUTOCOMPACT_PCT_OVERRIDE"],
            json!("70")
        );
        // The hooks ride along untouched.
        assert_eq!(read()["hooks"]["Stop"][0]["hooks"][0]["type"], "http");
        // A respawn that reuses the file carries a newer pick, nothing else.
        let before = read();
        refresh_settings_compaction(
            &path,
            Compaction {
                enabled: Some(true),
                at: Some(85),
            },
        )
        .unwrap();
        let after = read();
        assert_eq!(after["autoCompactEnabled"], json!(true));
        assert_eq!(after["env"]["CLAUDE_AUTOCOMPACT_PCT_OVERRIDE"], json!("85"));
        assert_eq!(after["hooks"], before["hooks"]);
        assert_eq!(after["permissions"], before["permissions"]);
        // No pick keeps the session's own switch; Agent default drops the
        // threshold, and the `env` it leaves empty.
        refresh_settings_compaction(&path, Compaction::default()).unwrap();
        let cleared = read();
        assert_eq!(cleared["autoCompactEnabled"], json!(true));
        assert!(cleared.get("env").is_none());
        std::fs::remove_file(&path).ok();
        std::fs::remove_file(statusline_script_path(&rt, &sid)).ok();
    }

    #[test]
    fn settings_file_embeds_hook_url() {
        let rt = run_dir();
        let sid = fresh_session_id();
        let key = fresh_agent_key();
        let path = write_settings(
            &rt,
            &sid,
            &key,
            43999,
            None,
            None,
            None,
            &[],
            Compaction::default(),
        )
        .unwrap();
        let contents = std::fs::read_to_string(&path).unwrap();
        let value: serde_json::Value = serde_json::from_str(&contents).unwrap();
        let url = format!("http://127.0.0.1:43999/api/v1/agent-events/{sid}?key={key}");
        for event in HOOK_EVENTS {
            assert_eq!(
                value["hooks"][event][0]["hooks"][0]["type"], "http",
                "{event}"
            );
            assert_eq!(value["hooks"][event][0]["hooks"][0]["url"], json!(url));
        }
        // No theme requested: the settings stay hooks-only (a user with an
        // explicit theme choice is never overridden).
        assert!(value.get("theme").is_none());
        // Auto-compact at its default leaves the user's own setting in charge.
        assert!(value.get("autoCompactEnabled").is_none());
        assert!(value.get("env").is_none());
        // Not a mastermind: only the prompt-free tools (`notify`, the
        // read-only document tools, `open_browser`) are pre-allowed — every
        // other tool (the terminal tools included) still prompts.
        assert_eq!(
            value["permissions"]["allow"],
            json!([
                "mcp__chimaera__notify",
                "mcp__chimaera__document_guide",
                "mcp__chimaera__check_document",
                "mcp__chimaera__open_browser",
                "mcp__chimaera__update_plan",
                "mcp__chimaera__browser_snapshot",
                "mcp__chimaera__browser_screenshot",
                "mcp__chimaera__browser_inspect",
                "mcp__chimaera__browser_source",
                "mcp__chimaera__browser_console",
                "mcp__chimaera__browser_network",
                "mcp__chimaera__browser_wait",
                "mcp__chimaera__browser_show",
                "mcp__chimaera__browser_close",
                "mcp__chimaera__browser_pages",
            ])
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::remove_file(&path).ok();
        std::fs::remove_file(statusline_script_path(&rt, &sid)).ok();
    }

    /// The scheme-matched theme merges into the SAME settings file the hooks
    /// ride (verified against claude 2.1.202: `"theme"` in a `--settings`
    /// file re-themes the TUI).
    #[test]
    fn settings_file_merges_theme_next_to_hooks() {
        let rt = run_dir();
        let sid = fresh_session_id();
        let key = fresh_agent_key();
        let path = write_settings(
            &rt,
            &sid,
            &key,
            43999,
            Some("light"),
            None,
            None,
            &[],
            Compaction::default(),
        )
        .unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["theme"], "light");
        // The hooks still ride along untouched.
        assert_eq!(
            value["hooks"]["SessionStart"][0]["hooks"][0]["type"],
            "http"
        );
        std::fs::remove_file(&path).ok();
        std::fs::remove_file(statusline_script_path(&rt, &sid)).ok();
    }

    /// The Mastermind's harness gating rides the generated settings: ask
    /// mode pre-allows ONLY the read tools (acts raise claude's native
    /// permission prompt → the attention lane); auto pre-allows the whole
    /// chimaera server. The exact rule strings are the contract claude
    /// matches against — pin them.
    #[test]
    fn settings_permissions_gate_mastermind_modes() {
        let rt = run_dir();
        use crate::workspaces::MastermindMode;

        let key = fresh_agent_key();

        let sid = fresh_session_id();
        let path = write_settings(
            &rt,
            &sid,
            &key,
            43999,
            None,
            None,
            Some(MastermindMode::Ask),
            &[],
            Compaction::default(),
        )
        .unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            value["permissions"]["allow"],
            json!([
                "mcp__chimaera__notify",
                "mcp__chimaera__document_guide",
                "mcp__chimaera__check_document",
                "mcp__chimaera__open_browser",
                "mcp__chimaera__update_plan",
                "mcp__chimaera__browser_snapshot",
                "mcp__chimaera__browser_screenshot",
                "mcp__chimaera__browser_inspect",
                "mcp__chimaera__browser_source",
                "mcp__chimaera__browser_console",
                "mcp__chimaera__browser_network",
                "mcp__chimaera__browser_wait",
                "mcp__chimaera__browser_show",
                "mcp__chimaera__browser_close",
                "mcp__chimaera__browser_pages",
                "mcp__chimaera__workspace_status",
                "mcp__chimaera__list_changed_files",
                "mcp__chimaera__read_timeline",
                "mcp__chimaera__list_terminals",
                "mcp__chimaera__read_terminal",
                "mcp__chimaera__workspace_agents",
                "mcp__chimaera__read_agent",
                "mcp__chimaera__read_messages",
            ])
        );
        std::fs::remove_file(&path).ok();
        std::fs::remove_file(statusline_script_path(&rt, &sid)).ok();

        // The workspace's extras ride along — but an ask-first
        // Mastermind's sends keep their prompt.
        let sid = fresh_session_id();
        let extras: Vec<String> = crate::comms::TOOLS.iter().map(|t| t.to_string()).collect();
        let path = write_settings(
            &rt,
            &sid,
            &key,
            43999,
            None,
            None,
            Some(MastermindMode::Ask),
            &extras,
            Compaction::default(),
        )
        .unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let allow = value["permissions"]["allow"].as_array().unwrap();
        assert!(allow.contains(&json!("mcp__chimaera__workspace_agents")));
        assert!(
            !allow.contains(&json!("mcp__chimaera__message_agent")),
            "{allow:?}"
        );
        // The hooks still ride along untouched.
        assert_eq!(
            value["hooks"]["SessionStart"][0]["hooks"][0]["type"],
            "http"
        );
        std::fs::remove_file(&path).ok();
        std::fs::remove_file(statusline_script_path(&rt, &sid)).ok();

        let sid = fresh_session_id();
        let path = write_settings(
            &rt,
            &sid,
            &key,
            43999,
            None,
            None,
            Some(MastermindMode::Auto),
            &[],
            Compaction::default(),
        )
        .unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["permissions"]["allow"], json!(["mcp__chimaera"]));
        std::fs::remove_file(&path).ok();
        std::fs::remove_file(statusline_script_path(&rt, &sid)).ok();
    }

    /// An agy terminal's session settings: the same heartbeat wrapper, which
    /// reports the conversation id, with agy's default line kept when the
    /// user has no statusLine of their own.
    #[test]
    fn agy_settings_report_the_conversation_and_keep_the_tui_as_it_was() {
        let rt = run_dir();
        // No statusLine of the user's: the wrapper prints nothing and agy's
        // default line stays (stack_with_default).
        let sid = fresh_session_id();
        let path = write_agy_settings(&rt, &sid, "k", 43999, None)
            .unwrap()
            .unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let script_path = statusline_script_path(&rt, &sid);
        assert_eq!(
            value,
            json!({"statusLine": {
                "type": "command",
                "command": statusline_command(&script_path.to_string_lossy()),
                "stack_with_default": true,
            }})
        );
        let script = std::fs::read_to_string(&script_path).unwrap();
        assert!(script.contains("?event=statusline"), "{script}");
        assert!(
            !script.contains("printf '%s\\n'"),
            "no passthrough: {script}"
        );
        let first = sid;

        // The user's own line keeps rendering through the wrapper, with its
        // other keys (and its own stacking choice) as they were.
        let sid = fresh_session_id();
        let user = json!({"type": "command", "command": "my-line --short", "padding": 1});
        // Windows: which shell would run their command can't be known, so
        // it is not re-run from the wrapper and their line stays theirs.
        #[cfg(windows)]
        assert!(write_agy_settings(&rt, &sid, "k", 43999, Some(&user))
            .unwrap()
            .is_none());
        #[cfg(unix)]
        {
            let path = write_agy_settings(&rt, &sid, "k", 43999, Some(&user))
                .unwrap()
                .unwrap();
            let value: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            assert_eq!(value["statusLine"]["padding"], 1);
            assert!(value["statusLine"].get("stack_with_default").is_none());
            let script = std::fs::read_to_string(statusline_script_path(&rt, &sid)).unwrap();
            assert!(script.contains("| my-line --short"), "{script}");
        }
        for sid in [first, sid] {
            std::fs::remove_file(settings_path(&rt, &sid)).ok();
            std::fs::remove_file(statusline_script_path(&rt, &sid)).ok();
            std::fs::remove_file(statusline_header_path(&rt, &sid)).ok();
        }

        // A line the wrapper can't reproduce stays the user's: no settings.
        let multi = json!({"type": "command", "command": "a\nb"});
        assert!(
            write_agy_settings(&rt, &fresh_session_id(), "k", 43999, Some(&multi))
                .unwrap()
                .is_none()
        );
    }

    /// The wrapper's throttle lets a changed conversation id through at
    /// once (agy names it on the paint after the first prompt, which may
    /// fall inside the 2 s window), parsed with no fork in either spacing.
    // Runs the sh wrapper.
    #[cfg(unix)]
    #[test]
    fn a_changed_conversation_id_passes_the_statusline_throttle() {
        let rt = run_dir();
        use std::io::Write;
        let sid = fresh_session_id();
        let script = write_statusline_script(&rt, &sid, "k", 9, None).unwrap();
        let conv = statusline_script_path(&rt, &sid).with_extension("conv");
        let run = |input: &str| {
            let mut child = std::process::Command::new("sh")
                .arg(&script)
                .stdin(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(input.as_bytes())
                .unwrap();
            assert!(child.wait().unwrap().success());
            std::fs::read_to_string(&conv).unwrap_or_default()
        };
        assert_eq!(run(r#"{"conversation_id": "", "model": {}}"#), "");
        assert_eq!(
            run(r#"{"conversation_id": "1f0c2a9e-77b1", "model": {}}"#),
            "1f0c2a9e-77b1",
            "a new id inside the window still posts"
        );
        assert_eq!(run(r#"{"model":{},"conversation_id":"conv-2"}"#), "conv-2");
        // Claude's input names no conversation: the throttle alone decides.
        assert_eq!(run(r#"{"session_id": "abc"}"#), "");
        for path in [
            statusline_script_path(&rt, &sid),
            statusline_script_path(&rt, &sid).with_extension("stamp"),
            conv,
            statusline_header_path(&rt, &sid),
        ] {
            std::fs::remove_file(path).ok();
        }
    }

    #[test]
    fn agy_conversation_ids_are_resume_arguments() {
        assert_eq!(
            agy_conversation_id(
                &json!({"conversation_id": "1f0c2a9e-77b1-4c39-9a37-0d2b8e8f5a10"})
            ),
            Some("1f0c2a9e-77b1-4c39-9a37-0d2b8e8f5a10")
        );
        // Before the first prompt agy sends an empty id.
        assert_eq!(agy_conversation_id(&json!({"conversation_id": ""})), None);
        assert_eq!(
            agy_conversation_id(&json!({"conversation_id": "--evil"})),
            None
        );
        assert_eq!(
            agy_conversation_id(&json!({"conversation_id": "a b"})),
            None
        );
        assert_eq!(agy_conversation_id(&json!({})), None);
    }

    /// The statusline heartbeat: the settings point `statusLine` at a
    /// generated wrapper that tees stdin to the ingest route in the
    /// background. With no user statusline the wrapper prints nothing; a
    /// user command is piped the same stdin (their TUI looks unchanged); an
    /// un-embeddable user statusLine suppresses injection entirely.
    #[cfg(unix)]
    #[test]
    fn settings_statusline_wrapper_preserves_user_statusline() {
        let rt = run_dir();
        use std::os::unix::fs::PermissionsExt;

        // (a) No user statusline: wrapper injected, prints nothing itself.
        let sid = fresh_session_id();
        let key = fresh_agent_key();
        let path = write_settings(
            &rt,
            &sid,
            &key,
            43999,
            None,
            None,
            None,
            &[],
            Compaction::default(),
        )
        .unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let script_path = statusline_script_path(&rt, &sid);
        assert_eq!(value["statusLine"]["type"], "command");
        // Shell-quoted: claude runs the command through a shell, and the
        // state-home path may carry whitespace.
        assert_eq!(
            value["statusLine"]["command"],
            json!(format!("'{}'", script_path.to_string_lossy()))
        );
        assert!(value["statusLine"].get("padding").is_none());
        let script = std::fs::read_to_string(&script_path).unwrap();
        // The URL is SECRET-FREE — the key must NOT ride the curl argv (it is
        // world-readable via /proc on shared login nodes).
        let url = format!("http://127.0.0.1:43999/api/v1/agent-events/{sid}?event=statusline");
        assert!(script.contains(&format!("'{url}'")), "{script}");
        assert!(
            !script.contains(&key),
            "the key must never appear in the argv: {script}"
        );
        assert!(!script.contains("?key="), "no key in the URL: {script}");
        // The key rides a 0600 header file curl reads via `-H @file`.
        let hdr_path = statusline_header_path(&rt, &sid);
        assert!(
            script.contains(&format!("-H @'{}'", hdr_path.to_string_lossy())),
            "{script}"
        );
        let hdr = std::fs::read_to_string(&hdr_path).unwrap();
        assert_eq!(hdr, format!("Authorization: Bearer {key}\n"));
        let hdr_mode = std::fs::metadata(&hdr_path).unwrap().permissions().mode();
        assert_eq!(hdr_mode & 0o777, 0o600, "the header file is owner-only");
        // The POST is backgrounded (never delays a user statusline) and the
        // wrapper's only output line is the optional passthrough — absent here.
        assert!(script.contains(">/dev/null 2>&1 &"), "{script}");
        assert_eq!(script.matches("printf '%s' \"$input\"").count(), 1);
        // The stamp read is the zero-fork `read` builtin, corrupt-safe.
        assert!(script.contains("IFS= read -r last <"), "{script}");
        // Fork throttle: claude repaints continuously while streaming; the
        // POST (and its curl fork) is gated on a ≥2s epoch stamp — login-node
        // fork churn is a review criterion.
        assert!(script.contains("-ge 2"), "{script}");
        assert!(script.contains(".stamp"), "{script}");
        // Executable, owner-only.
        let mode = std::fs::metadata(&script_path)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
        std::fs::remove_file(&hdr_path).ok();
        std::fs::remove_file(&path).ok();
        std::fs::remove_file(&script_path).ok();

        // (b) A user statusline command: piped the same stdin, padding kept.
        let sid = fresh_session_id();
        let user = json!({"type": "command", "command": "my-status --flag", "padding": 0});
        let path = write_settings(
            &rt,
            &sid,
            &key,
            43999,
            None,
            Some(&user),
            None,
            &[],
            Compaction::default(),
        )
        .unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["statusLine"]["padding"], 0);
        let script_path = statusline_script_path(&rt, &sid);
        let script = std::fs::read_to_string(&script_path).unwrap();
        assert!(
            // %s\n: the command substitution stripped the trailing newline;
            // line-oriented user statuslines need it back.
            script.contains("printf '%s\\n' \"$input\" | my-status --flag"),
            "{script}"
        );
        // The wrapper is a real sh program: it must at least parse.
        let parses = std::process::Command::new("/bin/sh")
            .arg("-n")
            .arg(&script_path)
            .status()
            .unwrap()
            .success();
        assert!(parses, "{script}");
        std::fs::remove_file(&path).ok();
        std::fs::remove_file(&script_path).ok();

        // (c) A user statusLine we can't reproduce (multi-line command or a
        // non-command type): no injection at all — theirs applies untouched.
        for user in [
            json!({"type": "command", "command": "line1\nline2"}),
            json!({"type": "widget"}),
        ] {
            let sid = fresh_session_id();
            let path = write_settings(
                &rt,
                &sid,
                &key,
                43999,
                None,
                Some(&user),
                None,
                &[],
                Compaction::default(),
            )
            .unwrap();
            let value: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            assert!(value.get("statusLine").is_none(), "{user}");
            assert!(!statusline_script_path(&rt, &sid).exists());
            std::fs::remove_file(&path).ok();
        }
    }

    /// The Windows wrapper keeps the sh one's contract: secret-free URL, the
    /// key read from the header file, a 2 s stamp throttle, and nothing but
    /// ASCII (Windows PowerShell reads a BOM-less script in the ANSI code
    /// page).
    #[test]
    fn powershell_statusline_wrapper_is_secret_free_and_throttled() {
        let url = "http://127.0.0.1:43999/api/v1/agent-events/s-1?event=statusline";
        let script = statusline_powershell(
            url,
            std::path::Path::new(r"C:\Users\o'brien\s-1-statusline.hdr"),
            std::path::Path::new(r"C:\Users\o'brien\s-1-statusline.stamp"),
        );
        assert!(script.is_ascii(), "{script}");
        assert!(script.contains(&format!("-Uri '{url}'")), "{script}");
        assert!(
            script.contains(r"-LiteralPath 'C:\Users\o''brien\s-1-statusline.hdr'"),
            "{script}"
        );
        assert!(script.contains("-ge 2"), "{script}");
        assert!(script.contains("-TimeoutSec 2"), "{script}");
        assert!(!script.contains("?key="), "{script}");
        assert_eq!(
            statusline_command(r"C:\state\s-1-statusline.ps1"),
            if cfg!(windows) {
                r#"powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "C:\state\s-1-statusline.ps1""#.to_string()
            } else {
                r"'C:\state\s-1-statusline.ps1'".to_string()
            }
        );
    }

    /// Live on Windows: the exact `statusLine` command, run the way a shell
    /// would run it, POSTs claude's JSON to the daemon with the session key
    /// from the header file, prints nothing, and throttles a second repaint.
    #[cfg(windows)]
    #[test]
    fn powershell_statusline_wrapper_posts_to_the_daemon() {
        use std::io::{Read, Write};
        use std::os::windows::process::CommandExt;

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            conn.set_read_timeout(Some(Duration::from_secs(20)))
                .unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let n = conn.read(&mut chunk).unwrap();
                buf.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&buf).to_string();
                if let Some(end) = text.find("\r\n\r\n") {
                    let len = text[..end]
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    if buf.len() >= end + 4 + len || n == 0 {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .unwrap();
            String::from_utf8_lossy(&buf).to_string()
        });

        let rt = run_dir();
        let sid = fresh_session_id();
        let key = fresh_agent_key();
        let path = write_settings(
            &rt,
            &sid,
            &key,
            port,
            None,
            None,
            None,
            &[],
            Compaction::default(),
        )
        .unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let command = value["statusLine"]["command"].as_str().unwrap().to_string();
        let run = || {
            let mut child = std::process::Command::new("cmd.exe")
                .raw_arg(format!("/d /s /c \"{command}\""))
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(r#"{"model":{"id":"opus"},"cwd":"C:\\proj"}"#.as_bytes())
                .unwrap();
            child.wait_with_output().unwrap()
        };
        let out = run();
        assert!(out.status.success(), "{out:?}");
        assert!(out.stdout.is_empty(), "{out:?}");
        let request = server.join().unwrap();
        assert!(
            request.starts_with(&format!(
                "POST /api/v1/agent-events/{sid}?event=statusline "
            )),
            "{request}"
        );
        assert!(request.contains(&format!("Bearer {key}")), "{request}");
        assert!(
            request.ends_with(r#"{"model":{"id":"opus"},"cwd":"C:\\proj"}"#),
            "{request}"
        );
        // Within 2 s: throttled, no second request (the listener is gone, so
        // a POST would fail — silently — either way; the run must stay quiet).
        let again = run();
        assert!(
            again.status.success() && again.stdout.is_empty(),
            "{again:?}"
        );
        for p in [
            path,
            statusline_script_path(&rt, &sid),
            statusline_header_path(&rt, &sid),
            statusline_script_path(&rt, &sid).with_extension("stamp"),
        ] {
            std::fs::remove_file(p).ok();
        }
    }
}
