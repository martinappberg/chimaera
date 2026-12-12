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

/// The conversations running in `workspace_id`, by origin
/// (`agent_state::Lineage`), each with the session carrying it: what a
/// thread's `parent` is resolved against. Lock order as
/// `session_view::sessions_json`: session_workspaces, then agents.
pub(crate) fn running_origins(
    state: &AppState,
    workspace_id: &str,
) -> std::collections::HashMap<String, String> {
    let workspaces = crate::lock(&state.session_workspaces);
    let agents = crate::lock(&state.agents);
    agents
        .iter()
        .filter(|(id, _)| workspaces.get(*id).is_some_and(|ws| ws == workspace_id))
        .map(|(id, record)| (record.lineage.origin_of(id).to_string(), id.clone()))
        .collect()
}

/// The lineage of a new thread started from the live session `parent_id`
/// in `workspace_id` (`Lineage::under`); `None` when that is no agent
/// session there.
pub(crate) fn thread_lineage(
    state: &AppState,
    workspace_id: &str,
    parent_id: &str,
) -> Option<crate::agent_state::Lineage> {
    // Switched off, nothing new is nested: a fork, a create or a move that
    // names a parent gets none.
    if !crate::mcp::threads_enabled(state) {
        return None;
    }
    let here = crate::lock(&state.session_workspaces)
        .get(parent_id)
        .is_some_and(|ws| ws == workspace_id);
    if !here {
        return None;
    }
    let running = running_origins(state, workspace_id);
    let agents = crate::lock(&state.agents);
    let parent = &agents.get(parent_id)?.lineage;
    let grandparent_runs = parent
        .parent
        .as_ref()
        .is_some_and(|above| running.contains_key(above));
    Some(crate::agent_state::Lineage::under(
        parent_id,
        parent,
        grandparent_runs,
    ))
}

/// Why [`move_session`] did not move a row.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum MoveError {
    /// No such agent session.
    Unknown,
    /// The move makes no sense; the reason is for the user.
    Refused(&'static str),
}

/// Where a moved row's parent goes ([`move_session`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place<'a> {
    /// As it is: the row is only reordered. A thread drawn as a row of its
    /// own (its parent ended, or threads are switched off) keeps the parent
    /// it nests under again.
    Keep,
    /// A row of its own.
    Own,
    /// Under this session.
    Under(&'a str),
}

/// Place the agent `id` in the rail: where `parent` says ([`Place`]) and
/// just above the session `before` in the workspace's
/// one flat order of agents (`None`: after the last). Every agent of the
/// workspace is numbered again, so the order the user sees is the order
/// kept. `web-ui` `threads.ts` `moveInRail` does the same ahead of the
/// answer; change the two together.
///
/// One level, as at spawn: dropped on a thread it goes under that thread's
/// parent. Its own threads keep naming it, and the rail draws them beside it
/// under the new parent until it is pulled out again.
pub(crate) fn move_session(
    state: &AppState,
    id: &str,
    parent: Place<'_>,
    before: Option<&str>,
) -> Result<(), MoveError> {
    let workspace_id = crate::lock(&state.session_workspaces)
        .get(id)
        .cloned()
        .ok_or(MoveError::Unknown)?;
    let keep = parent == Place::Keep;
    let new_parent = match parent {
        Place::Keep | Place::Own => None,
        Place::Under(pid) if pid == id => {
            return Err(MoveError::Refused("a conversation cannot go under itself"));
        }
        Place::Under(pid) => {
            thread_lineage(state, &workspace_id, pid)
                .ok_or(MoveError::Refused(
                    "that agent is no longer running in this workspace",
                ))?
                .parent
        }
    };
    // The order on the wire now: placed rows by rank, then the rest as the
    // session list gives them (by start time).
    let mut order: Vec<(String, Option<i64>)> = crate::session_view::sessions_json(state)
        .iter()
        .filter(|row| {
            row.get("kind").and_then(|k| k.as_str()) == Some("agent")
                && row.get("workspace_id").and_then(|w| w.as_str()) == Some(workspace_id.as_str())
        })
        .filter_map(|row| {
            let sid = row.get("id")?.as_str()?.to_string();
            Some((sid, row.get("rank").and_then(|r| r.as_i64())))
        })
        .collect();
    order.sort_by_key(|(_, rank)| (rank.is_none(), rank.unwrap_or(0)));
    order.retain(|(sid, _)| sid != id);
    let at = before
        .and_then(|b| order.iter().position(|(sid, _)| sid == b))
        .unwrap_or(order.len());
    order.insert(at, (id.to_string(), None));

    let mut agents = crate::lock(&state.agents);
    let lineage = &agents.get(id).ok_or(MoveError::Unknown)?.lineage;
    let own_origin = lineage.origin_of(id).to_string();
    // A reorder: the parent it has, running or not, and nothing to refuse.
    let new_parent = if keep {
        lineage.parent.clone()
    } else {
        new_parent
    };
    if !keep && new_parent.as_deref() == Some(own_origin.as_str()) {
        return Err(MoveError::Refused(
            "a conversation cannot go under its own thread",
        ));
    }
    // One level: an agent with running threads stays a row of its own (the
    // maintainer's call, 2026-12-04). Nested, its threads would have to
    // change parent with it or sit two deep. `order` is the workspace's
    // live agents.
    if !keep
        && new_parent.is_some()
        && order.iter().any(|(sid, _)| {
            sid != id
                && agents
                    .get(sid)
                    .is_some_and(|r| r.lineage.parent.as_deref() == Some(own_origin.as_str()))
        })
    {
        return Err(MoveError::Refused(
            "an agent with threads of its own cannot become a thread",
        ));
    }
    for (n, (sid, _)) in order.iter().enumerate() {
        if let Some(record) = agents.get_mut(sid) {
            record.lineage.rank = Some(n as i64);
        }
    }
    if let Some(record) = agents.get_mut(id) {
        // Under another parent (or none) it is no longer what its first
        // parent's agent proposed.
        if record.lineage.parent != new_parent {
            record.lineage.proposed = false;
        }
        record.lineage.parent = new_parent;
    }
    drop(agents);
    state.changes.notify_waiters();
    Ok(())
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

/// Make the runtime folder and its `agents/` folder private before a
/// session's files go in: they hold the session key and the settings the
/// agent runs commands from. The runtime folder can be a predictable name under a shared `/tmp`
/// (`/tmp/chimaera-<uid>`) that another user could have made first; one
/// that is not this user's own real folder is refused with the reason (the
/// spawn fails visibly), and one of ours that is only too open is tightened
/// to 0700. A link the user made (`CHIMAERA_RUNTIME_DIR`, `$CHIMAERA_HOME/run`
/// or `$XDG_RUNTIME_DIR/chimaera` pointing elsewhere) is followed once, and
/// its target held to the same rules; a link another user made is refused,
/// since only its owner could have put it there. Returns the `agents/` folder.
///
/// The error's own message (outermost context) is what the person reads
/// where the agent failed to start (the session-create reply sends
/// `to_string()`, which drops the chain), so it says the folder, what went
/// wrong and what to do ([`not_private_message`]).
pub(crate) fn ensure_agents_dir(runtime: &std::path::Path) -> anyhow::Result<PathBuf> {
    let agents = agents_runtime_dir(runtime);
    for dir in [runtime, agents.as_path()] {
        // Unix: this is the privacy check (mode 0700, owned by this user).
        #[cfg(unix)]
        private_dir(dir).map_err(|e| match e {
            Unusable::NotPrivate(e) => anyhow::anyhow!(not_private_message(dir, &e.to_string())),
            Unusable::Failed(e) => anyhow::anyhow!(
                "Chimaera could not make the folder for agent session files, {}: {e}",
                dir.display()
            ),
        })?;
        // Windows: it only makes the folder; `owner_only` makes it private.
        #[cfg(windows)]
        private_dir(dir).with_context(|| {
            format!(
                "Chimaera could not make the folder for agent session files, {}",
                dir.display()
            )
        })?;
    }
    #[cfg(windows)]
    owner_only::protect(&agents).map_err(|refused| agents_dir_refusal(&agents, refused))?;
    Ok(agents)
}

/// Windows: the error for an `agents/` folder `owner_only` could not make
/// private, the cause kept as its source.
#[cfg(windows)]
fn agents_dir_refusal(agents: &std::path::Path, refused: owner_only::Refused) -> anyhow::Error {
    let problem = match &refused {
        owner_only::Refused::NoPermissions(fs) => {
            format!("This drive cannot do that: it keeps no file permissions ({fs}, not NTFS)")
        }
        owner_only::Refused::Denied(_) => "Windows refused to change who can read it \
             (access denied), as it does on a network share or in a folder another \
             account owns"
            .to_string(),
        owner_only::Refused::Failed(e) => format!("Windows could not make it private ({e})"),
    };
    anyhow::Error::new(refused).context(not_private_message(agents, &problem))
}

/// What a person reads when `dir`, the folder that holds agent session
/// keys, can't be made private: the folder, `problem`, and the remedy.
/// `CHIMAERA_RUNTIME_DIR` (`chimaera_core::runtime_dir`) moves the runtime
/// folder; the daemon reads it at start.
fn not_private_message(dir: &std::path::Path, problem: &str) -> String {
    let remedy = if cfg!(windows) {
        "Set CHIMAERA_RUNTIME_DIR to a folder on an NTFS drive of this computer"
    } else {
        "Set CHIMAERA_RUNTIME_DIR to a folder of your own that only you can open"
    };
    format!(
        "Chimaera keeps each agent session's key in {}, and that folder must be readable \
         only by you. {problem}. {remedy}, then start chimaera again.",
        dir.display()
    )
}

#[cfg(windows)]
pub(crate) mod owner_only;

/// [`chimaera_core::ensure_private_dir`], tightening a folder that is ours
/// and real but group- or world-accessible (an older daemon made `agents/`
/// 0755) instead of refusing it, and following a link of our own to its
/// target (see [`ensure_agents_dir`]).
#[cfg(unix)]
fn private_dir(path: &std::path::Path) -> Result<(), Unusable> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use Unusable::{Failed, NotPrivate};

    let euid = nix::unistd::Uid::effective().as_raw();
    if let Ok(link) = std::fs::symlink_metadata(path) {
        if link.file_type().is_symlink() && link.uid() == euid {
            let target = chimaera_core::paths::canonicalize(path).map_err(Failed)?;
            return private_dir(&target);
        }
    }
    let Err(refused) = chimaera_core::ensure_private_dir(path) else {
        return Ok(());
    };
    // Nothing there: making it failed (a full disk, a parent that is gone
    // or not a folder), which says nothing about who can read it.
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return Err(Failed(refused));
    };
    let ours = meta.is_dir() && !meta.file_type().is_symlink() && meta.uid() == euid;
    if !ours {
        return Err(NotPrivate(refused));
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).map_err(Failed)?;
    chimaera_core::ensure_private_dir(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::PermissionDenied => NotPrivate(e),
        _ => Failed(e),
    })
}

/// Why [`private_dir`] could not provide a folder.
#[cfg(unix)]
enum Unusable {
    /// It is there but not this user's own private folder: the refusal
    /// [`not_private_message`] explains.
    NotPrivate(std::io::Error),
    /// Any other failure, reported as it is.
    Failed(std::io::Error),
}

/// Windows: no mode bits or uid to check; the folder is made where it is
/// missing (`chimaera_core::ensure_private_dir`). The `agents/` folder,
/// which holds the session keys, then gets a DACL of its own that grants
/// this user and SYSTEM alone ([`ensure_agents_dir`], `owner_only`): the
/// runtime dir may sit outside the profile (`CHIMAERA_HOME`,
/// `CHIMAERA_RUNTIME_DIR`), where a folder inherits other users' access.
#[cfg(windows)]
fn private_dir(path: &std::path::Path) -> std::io::Result<()> {
    chimaera_core::ensure_private_dir(path)
}

/// Write `bytes` to `path` with `mode` from the first byte: a fresh file is
/// created under a temporary name with that mode, then renamed over `path`,
/// so the content is never readable with wider permissions and an existing
/// file (whatever its mode or owner) is replaced, not written through.
fn write_private_file(path: &std::path::Path, bytes: &[u8], mode: u32) -> anyhow::Result<()> {
    use std::io::Write;

    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let tmp = path.with_file_name(format!(
        ".{name}.{}.tmp",
        &chimaera_core::generate_token()[..12]
    ));
    let written = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        // Windows has no mode bits: the file inherits the agents folder's
        // owner-only DACL (see `private_dir`).
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, mode);
        #[cfg(not(unix))]
        let _ = mode;
        let mut file = options.open(&tmp)?;
        file.write_all(bytes)?;
        std::fs::rename(&tmp, path)
    })();
    if let Err(error) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(error).with_context(|| format!("failed to write {}", path.display()));
    }
    Ok(())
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

/// Claude Code documents these system paths for exclusive MCP configuration.
/// On Windows the literal `C:\Program Files`, never `%ProgramFiles%`: Claude
/// Code 2.1.337 hard-codes that folder for its managed files (its bundled
/// code returns `"C:\\Program Files\\ClaudeCode"` for Windows), so a
/// relocated Program Files moves neither side.
pub(crate) fn claude_managed_mcp_path() -> Option<PathBuf> {
    let path = match std::env::consts::OS {
        "macos" => "/Library/Application Support/ClaudeCode/managed-mcp.json",
        "linux" => "/etc/claude-code/managed-mcp.json",
        "windows" => r"C:\Program Files\ClaudeCode\managed-mcp.json",
        _ => return None,
    };
    Some(PathBuf::from(path))
}

pub(crate) async fn claude_managed_mcp(state: &crate::AppState) -> bool {
    let Some(path) = &state.claude_managed_mcp_path else {
        return false;
    };
    tokio::fs::metadata(path)
        .await
        .is_ok_and(|meta| meta.is_file())
}

pub(crate) async fn chimaera_mcp_enabled(state: &crate::AppState, kind: AgentKind) -> bool {
    let automatic = crate::lock(&state.settings).chimaera_mcp_automatic(kind);
    automatic && (kind != AgentKind::Claude || !claude_managed_mcp(state).await)
}

/// Path to the quiet portable-fork context Claude reads as an appended system
/// prompt. The bounded transcript belongs in a mode-0600 file rather than argv
/// (which is both world-readable on shared hosts and close to process argument
/// ceilings).
pub(crate) fn fork_context_path(runtime: &std::path::Path, session_id: &str) -> PathBuf {
    agents_runtime_dir(runtime).join(format!("{session_id}-fork-context.txt"))
}

pub(crate) fn write_fork_context(
    runtime: &std::path::Path,
    session_id: &str,
    context: &str,
) -> anyhow::Result<PathBuf> {
    let path = fork_context_path(runtime, session_id);
    ensure_agents_dir(runtime)?;
    write_private_file(&path, context.as_bytes(), 0o600)?;
    Ok(path)
}

/// Every per-session file under the runtime folder for `session_id`: the
/// generated settings and MCP config, the fork context, the key's header
/// file, the user's own status line command ([`user_line_path`]) and its
/// shell ([`user_shell_file_path`]), and the
/// status line's two stamp files (`agent_hook::stamp_paths`, written by the
/// `agent-hook` command). A new kind of per-session file
/// belongs here, or it outlives its session. On Unix also the statusline
/// and SessionStart scripts released daemons wrote per session (`.sh`), so
/// a session that began before an update leaves none behind.
pub(crate) fn session_file_paths(runtime: &std::path::Path, session_id: &str) -> Vec<PathBuf> {
    let header = statusline_header_path(runtime, session_id);
    let (stamp, conv) = crate::agent_hook::stamp_paths(&header);
    let dir = agents_runtime_dir(runtime);
    let mut paths = vec![
        settings_path(runtime, session_id),
        mcp_config_path(runtime, session_id),
        fork_context_path(runtime, session_id),
        stamp,
        conv,
        header,
        user_line_path(runtime, session_id),
        user_shell_file_path(runtime, session_id),
    ];
    if cfg!(unix) {
        paths.extend(OLD_SCRIPT_SUFFIXES.map(|suffix| dir.join(format!("{session_id}{suffix}"))));
    }
    paths
}

/// The per-session scripts released daemons wrote on Unix, before
/// `agent-hook`.
const OLD_SCRIPT_SUFFIXES: [&str; 2] = ["-statusline.sh", "-hook.sh"];

/// Remove a session's files ([`session_file_paths`]) once its identity has
/// ended (`recents::retire`). Blocking: callers on the reactor go through
/// [`remove_session_files_later`]. A file already gone is not an error.
pub(crate) fn remove_session_files(runtime: &std::path::Path, session_id: &str) {
    for path in session_file_paths(runtime, session_id) {
        if let Err(error) = std::fs::remove_file(&path) {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(%error, path = %path.display(), "failed to remove session file");
            }
        }
    }
}

/// [`remove_session_files`] off the reactor when one is running (the runtime
/// folder's resolution and nine unlinks; a stalled NFS-backed runtime
/// folder must not hold a worker), inline otherwise. `runtime` is
/// `AppState::runtime_dir_later`.
pub(crate) fn remove_session_files_later(
    runtime: impl FnOnce() -> PathBuf + Send + 'static,
    session_id: &str,
) {
    let id = session_id.to_string();
    let remove = move || remove_session_files(&runtime(), &id);
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => {
            handle.spawn_blocking(remove);
        }
        Err(_) => remove(),
    }
}

pub(crate) fn remove_fork_context(runtime: &std::path::Path, session_id: &str) {
    let path = fork_context_path(runtime, session_id);
    if let Err(error) = std::fs::remove_file(&path) {
        if error.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(%error, path = %path.display(), "failed to remove fork context");
        }
    }
}

/// Hook events wired into the generated settings file as `http` hooks.
/// Everything the state machine consumes, plus PostToolUse so long tool-free
/// stretches still refresh "running", plus SubagentStart/Stop for the
/// live-subagent roster (payloads carry `agent_id`/`agent_type` — verified
/// claude 2.1.20x). SessionStart is not among them: Claude Code skips `http`
/// hooks for SessionStart ("HTTP hooks are not supported for SessionStart",
/// claude 2.1.332, Pass 69), so it rides [`SESSION_START_MATCHER`]'s command
/// hook instead. `PreCompact` / `PostCompact` may join safely: they map to no
/// state (`agent_state::map_event`), since a `/compact` ends no turn.
const HOOK_EVENTS: [&str; 9] = [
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

/// The hook an interrupted turn fires instead of `Stop` / `StopFailure`
/// (Esc in the TUI, a chat's `interrupt`, a deny with `interrupt:true`;
/// claude 2.1.341, Pass 85). Without it a stopped terminal reads "running"
/// until its next prompt. Wired only from [`INTERRUPT_HOOK_MIN`]: an older
/// CLI skips the unknown event but says so, on stderr under `-p` and as a
/// "Settings Warning" dialog that holds a terminal at startup (2.1.333).
const INTERRUPT_HOOK: &str = "Interrupt";

/// The first Claude Code with the `Interrupt` hook event (changelog 2.1.335;
/// 2.1.336 and 2.1.341 seen taking it live, 2.1.333 refusing it).
const INTERRUPT_HOOK_MIN: (u64, u64, u64) = (2, 1, 335);

/// Whether the probed `claude --version` line (`"2.1.341 (Claude Code)"`)
/// names a build that knows the `Interrupt` hook. An unreadable or missing
/// version does not: the warning an older CLI shows costs more than the
/// stale "running" the hook fixes.
pub(crate) fn claude_has_interrupt_hook(version: Option<&str>) -> bool {
    version
        .and_then(|v| v.split_whitespace().next())
        .and_then(chimaera_core::parse_version)
        .is_some_and(|v| v >= INTERRUPT_HOOK_MIN)
}

/// [`claude_has_interrupt_hook`] for the Claude Code a spawn is about to
/// run. Every caller detected that binary just before: a cache hit.
pub(crate) async fn claude_interrupt_hook_now(state: &AppState) -> bool {
    claude_has_interrupt_hook(
        crate::launcher::detect(state, AgentKind::Claude, false)
            .await
            .version
            .as_deref(),
    )
}

/// The SessionStart sources the command hook answers: a start and a resume
/// carry the cluster context (once per record) and active plugins' lines;
/// `compact` and `clear`, which lose what the context held, the cluster
/// context again, and `compact` a chat's unfinished plan.
const SESSION_START_MATCHER: &str = "startup|resume|compact|clear";

/// How long a SessionStart answer waits for the cluster context and for
/// active plugins' lines, each (they are found together): well inside the
/// `agent-hook` command's 8 s for the whole request, so the answer is
/// written before it gives up. What misses it is left for a later carrier.
const SESSION_START_BUDGET: Duration = Duration::from_secs(4);

/// Path to a session's auth-header file (mode 0600): it holds the
/// `Authorization: Bearer <key>` line the `agent-hook` command (the status
/// line, the SessionStart hook) sends. The key rides this file, never the
/// command's argv — `/proc/<pid>/cmdline` is world-readable on shared login
/// nodes — and never a URL; the command line names only the file.
pub(crate) fn statusline_header_path(runtime: &std::path::Path, session_id: &str) -> PathBuf {
    agents_runtime_dir(runtime).join(format!("{session_id}-statusline.hdr"))
}

/// Path to the file (mode 0600) holding the user's own status line command,
/// which the session's `agent-hook statusline` runs after its post
/// (`--passthrough-file`). A file, not an argument, so no shell's quoting
/// ever touches the command: it may hold quotes, `$(…)`, backslashes or
/// line breaks, on Windows too.
pub(crate) fn user_line_path(runtime: &std::path::Path, session_id: &str) -> PathBuf {
    agents_runtime_dir(runtime).join(format!("{session_id}-statusline.user"))
}

/// Path to the file (mode 0600, Windows only) naming the shell the user's
/// statusLine entry gives their command, beside [`user_line_path`]
/// (`agent_hook::user_shell_path`).
pub(crate) fn user_shell_file_path(runtime: &std::path::Path, session_id: &str) -> PathBuf {
    crate::agent_hook::user_shell_path(&user_line_path(runtime, session_id))
}

/// What follows `{session_id}` in each file name [`session_file_paths`]
/// lists, on either platform (the stamps are the status line's own throttle
/// files; the scripts are [`OLD_SCRIPT_SUFFIXES`]).
const RUNTIME_FILE_SUFFIXES: [&str; 10] = [
    "-settings.json",
    "-mcp.json",
    "-fork-context.txt",
    "-statusline.sh",
    "-statusline.hdr",
    "-statusline.user",
    "-statusline.shell",
    "-statusline.stamp",
    "-statusline.conv",
    "-hook.sh",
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
        let runtime = runtime();
        let now = std::time::SystemTime::now();
        // A prelude file lives for one spawn or probe; what a crash or kill
        // left of them goes too (`environment::sweep_stale_preludes`).
        crate::environment::sweep_stale_preludes(&runtime, now)
            + sweep_stale_runtime_files(&agents_runtime_dir(&runtime), STALE_RUNTIME_FILE_AGE, now)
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
/// `statusLine` command (`agent-hook statusline`, [`statusline_command`])
/// that posts claude's statusline JSON to the ingest route
/// (`?event=statusline` — per-turn model/context/cost for TUI rows) while
/// preserving the user's statusline exactly: the command runs theirs with
/// the same input, through the agent's own shell, and prints its output.
/// Injected under the same condition as the hooks themselves; a user
/// statusLine we cannot reproduce (no command string) wins outright — no
/// injection.
///
/// `mastermind` gates the workspace Mastermind's act-tier MCP tools through
/// claude's own permission system (the dashboard plan §6): `Ask` pre-allows
/// ONLY the read tools (reads never nag; every act call raises claude's
/// native permission prompt), `Auto` pre-allows the whole chimaera server.
/// `plugin_tools` is absent when Chimaera's MCP is off. Leave permissions
/// alone in that case, even if another server happens to be named chimaera.
///
/// `hook_shell` (`git_bash::hook_shell`, via `runtimes::ClaudeGates`) is
/// the `"shell"` the SessionStart command and the status line carry:
/// `"powershell"` on a Windows host without Git Bash, where claude runs
/// them in PowerShell anyway but warns in the session for each one that
/// does not name its shell. `None` leaves claude's default (bash). The
/// user's own statusLine `shell` stays on the status line, and on Windows
/// it is also written beside their command ([`user_shell_file_path`]):
/// claude 2.1.337 runs a status line through Git Bash whenever it has one,
/// whatever the entry names, so `agent-hook` reads the user's shell from
/// that file rather than trusting the shell that ran it.
///
/// `interrupt_hook` ([`claude_has_interrupt_hook`]) adds the `Interrupt`
/// event. It is an `http` hook like `Stop`, no command, so it needs no
/// `"shell"` and no quoting on Windows.
#[allow(clippy::too_many_arguments)] // one arg per optional key, like the argv builders
pub(crate) fn write_settings(
    runtime: &std::path::Path,
    session_id: &str,
    key: &str,
    port: u16,
    theme: Option<&str>,
    user_statusline: Option<&serde_json::Value>,
    mastermind: Option<crate::workspaces::MastermindMode>,
    plugin_tools: Option<&[String]>,
    compaction: Compaction,
    hook_shell: Option<&str>,
    interrupt_hook: bool,
) -> anyhow::Result<PathBuf> {
    let url = format!("http://127.0.0.1:{port}/api/v1/agent-events/{session_id}?key={key}");
    let hook = json!({ "type": "http", "url": url, "timeout": 10 });
    let mut hooks = serde_json::Map::new();
    let interrupt = interrupt_hook.then_some(INTERRUPT_HOOK);
    for event in HOOK_EVENTS.into_iter().chain(interrupt) {
        hooks.insert(event.to_string(), json!([{ "hooks": [hook] }]));
    }
    // The flag layer's hooks run beside the user's and the project's, never
    // instead of them. The command (this binary, `agent_hook`) reads the
    // key from the header file.
    let header = write_header_file(runtime, session_id, key)?;
    match crate::agent_hook::command(
        crate::agent_hook::Mode::SessionStart,
        port,
        session_id,
        &header,
        None,
    ) {
        Some(command) => {
            let mut hook = json!({ "type": "command", "command": command, "timeout": 10 });
            if let Some(shell) = hook_shell {
                hook["shell"] = json!(shell);
            }
            hooks.insert(
                "SessionStart".into(),
                json!([{ "matcher": SESSION_START_MATCHER, "hooks": [hook] }]),
            );
        }
        None => unwritable_command(session_id, "SessionStart hook"),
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
    if let Some(plugin_tools) = plugin_tools {
        settings["permissions"] = claude_mcp_permissions(mastermind, plugin_tools);
    }
    if let Some(passthrough) = statusline_passthrough(user_statusline) {
        match statusline_command(
            runtime,
            session_id,
            key,
            port,
            passthrough.as_deref(),
            statusline_shell(user_statusline),
        )? {
            Some(command) => {
                // The user's own keys stay as they set them (`padding`, and
                // `shell`, which claude may honour for the wrapper; their
                // line's shell comes from its own file either way); only
                // the command is ours. Chimaera's `hook_shell` fills in a
                // shell only where they named none, and that one is not
                // written to the file: a line that names no shell runs in
                // the shell claude really used.
                let mut statusline = user_statusline
                    .and_then(|s| s.as_object())
                    .cloned()
                    .unwrap_or_default();
                statusline.insert("type".into(), json!("command"));
                statusline.insert("command".into(), json!(command));
                if let Some(shell) = hook_shell {
                    statusline.entry("shell").or_insert_with(|| json!(shell));
                }
                settings["statusLine"] = serde_json::Value::Object(statusline);
            }
            None => unwritable_command(session_id, "status line"),
        }
    }

    let path = settings_path(runtime, session_id);
    ensure_agents_dir(runtime)?;
    write_private_file(&path, &serde_json::to_vec_pretty(&settings)?, 0o600)?;
    Ok(path)
}

fn claude_mcp_permissions(
    mastermind: Option<crate::workspaces::MastermindMode>,
    plugin_tools: &[String],
) -> serde_json::Value {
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
    json!({ "allow": allow })
}

#[allow(clippy::too_many_arguments)] // one per launch input
pub(crate) async fn write_claude_launch_files(
    state: &crate::AppState,
    session_id: &str,
    key: &str,
    workspace_id: &str,
    settings_dir: &std::path::Path,
    theme: &str,
    mastermind: Option<crate::workspaces::MastermindMode>,
    compaction: Compaction,
    mcp_enabled: bool,
) -> anyhow::Result<(PathBuf, Option<PathBuf>)> {
    let gates =
        crate::runtimes::claude_settings_gates(&state.claude_settings_path, settings_dir).await;
    let plugin_tools = if mcp_enabled {
        Some(crate::plugins::spawn_allow(state, workspace_id).await)
    } else {
        None
    };
    let theme = (!gates.theme_set).then(|| theme.to_owned());
    let (statusline, hook_shell) = (gates.statusline, gates.hook_shell);
    let interrupt_hook = claude_interrupt_hook_now(state).await;
    let runtime = state.runtime_dir();
    let (session_id, key, port) = (session_id.to_owned(), key.to_owned(), state.port);
    tokio::task::spawn_blocking(move || {
        let settings = write_settings(
            &runtime,
            &session_id,
            &key,
            port,
            theme.as_deref(),
            statusline.as_ref(),
            mastermind,
            plugin_tools.as_deref(),
            compaction,
            hook_shell,
            interrupt_hook,
        )?;
        let mcp = mcp_enabled
            .then(|| write_mcp_config(&runtime, &session_id, &key, port))
            .transpose()?;
        Ok((settings, mcp))
    })
    .await?
}

/// A settings entry left out because its `agent-hook` command can't be
/// written (`agent_hook::command`): the session runs without it.
fn unwritable_command(session_id: &str, what: &str) {
    tracing::warn!(
        session = %session_id,
        "no {what}: this executable's or the runtime folder's path can't be put on a command line"
    );
}

/// The status line command (`agent-hook statusline`) for a session, its
/// header file written: it posts the agent's status line JSON to the ingest
/// route (`?event=statusline`: usage for TUI rows, agy's conversation id),
/// throttled, and prints the user's own status line through `passthrough`
/// (its command written to [`user_line_path`], the `shell` its entry names
/// to [`user_shell_file_path`]). `Ok(None)` when the command can't be
/// written.
fn statusline_command(
    runtime: &std::path::Path,
    session_id: &str,
    key: &str,
    port: u16,
    passthrough: Option<&str>,
    shell: Option<&str>,
) -> anyhow::Result<Option<String>> {
    let header = write_header_file(runtime, session_id, key)?;
    let user_line = write_user_line_file(runtime, session_id, passthrough, shell)?;
    Ok(crate::agent_hook::command(
        crate::agent_hook::Mode::StatusLine,
        port,
        session_id,
        &header,
        user_line.as_deref(),
    ))
}

/// Write the user's own status line command to [`user_line_path`] (0600),
/// or remove a file an earlier spawn left when there is none. Returns the
/// path when written. On Windows the `shell` their entry names goes to
/// [`user_shell_file_path`] beside it (removed when it names none), written
/// first, so a repaint that finds the command finds its shell. Unix keeps
/// no such file: there the line runs in `sh`, as the agents run it.
pub(crate) fn write_user_line_file(
    runtime: &std::path::Path,
    session_id: &str,
    command: Option<&str>,
    shell: Option<&str>,
) -> anyhow::Result<Option<PathBuf>> {
    let path = user_line_path(runtime, session_id);
    let shell_path = user_shell_file_path(runtime, session_id);
    let shell = shell
        .map(str::trim)
        .filter(|s| cfg!(windows) && command.is_some() && !s.is_empty() && s.len() <= 64);
    match shell {
        Some(shell) => {
            ensure_agents_dir(runtime)?;
            write_private_file(&shell_path, shell.as_bytes(), 0o600)?;
        }
        None => remove_if_there(&shell_path)?,
    }
    match command {
        Some(command) => {
            ensure_agents_dir(runtime)?;
            write_private_file(&path, command.as_bytes(), 0o600)?;
            Ok(Some(path))
        }
        None => {
            remove_if_there(&path)?;
            Ok(None)
        }
    }
}

/// Remove `path`; one that is not there is fine.
fn remove_if_there(path: &std::path::Path) -> anyhow::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(error).with_context(|| format!("failed to remove {}", path.display()))
        }
        _ => Ok(()),
    }
}

/// The `shell` the user's statusLine entry names, as they wrote it.
fn statusline_shell(user: Option<&serde_json::Value>) -> Option<&str> {
    user?.get("shell")?.as_str()
}

/// Bring a reused settings file's user status line up to date (a respawn
/// that keeps the file, `chat::resolve_respawn_inputs`): the command file
/// is written again from the user's statusLine as it is now, since a scrub
/// may have taken it alone, and an injection the file carries would then
/// print nothing where their line was. Blocking.
pub(crate) fn refresh_user_line(
    runtime: &std::path::Path,
    session_id: &str,
    user_statusline: Option<&serde_json::Value>,
) -> anyhow::Result<()> {
    let command = statusline_passthrough(user_statusline).flatten();
    let shell = statusline_shell(user_statusline);
    write_user_line_file(runtime, session_id, command.as_deref(), shell).map(|_| ())
}

/// Write an Antigravity terminal's session settings (`agy --settings <file>`,
/// "settings for this session only, never saved"; mode 0600): the same
/// status line command a Claude TUI gets ([`statusline_command`]), here for
/// the conversation id agy puts in the statusLine input (`conversation_id`,
/// empty until the first prompt; agy 1.5.18), plus the usage fields its
/// Claude-shaped input carries. The user's own statusLine (`user`, from
/// `runtimes::agy_user_statusline`) keeps rendering through it, with its
/// other keys as they were; with none, `stack_with_default` keeps agy's
/// default status line, so the command, which then prints nothing, leaves
/// the TUI as it was (seen live: a custom line without it replaces the
/// default). `None` when the user's statusLine cannot be reproduced (or the
/// command can't be written): their own config stays in charge and the id
/// stays unknown.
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
    let Some(command) = statusline_command(
        runtime,
        session_id,
        key,
        port,
        passthrough.as_deref(),
        statusline_shell(user),
    )?
    else {
        unwritable_command(session_id, "status line");
        return Ok(None);
    };
    let mut statusline = user
        .and_then(|u| u.as_object())
        .cloned()
        .unwrap_or_default();
    statusline.insert("type".into(), json!("command"));
    statusline.insert("command".into(), json!(command));
    if passthrough.is_none() {
        statusline.insert("stack_with_default".into(), json!(true));
    }
    let settings = json!({ "statusLine": statusline });
    let path = settings_path(runtime, session_id);
    ensure_agents_dir(runtime)?;
    write_private_file(&path, &serde_json::to_vec_pretty(&settings)?, 0o600)?;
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
/// `interrupt_hook` is [`claude_has_interrupt_hook`] for the CLI installed
/// now: the `Interrupt` hook is added or removed to match it, since the CLI
/// may have been upgraded or downgraded since the file was written, and an
/// older one shows a "Settings Warning" for the unknown event.
/// Everything else in the file is kept as written. A change in MCP
/// availability requires regenerating the settings and its permissions.
pub(crate) fn refresh_settings_compaction(
    path: &std::path::Path,
    compaction: Compaction,
    mcp_enabled: bool,
    interrupt_hook: bool,
) -> anyhow::Result<bool> {
    // The file sits in `<runtime>/agents/`: both stay private on reuse too.
    if let Some(runtime) = path.parent().and_then(|agents| agents.parent()) {
        ensure_agents_dir(runtime)?;
    }
    let body = std::fs::read(path).with_context(|| format!("failed to read {}", path.display()))?;
    let mut settings: serde_json::Value = serde_json::from_slice(&body)
        .with_context(|| format!("failed to parse {}", path.display()))?;
    let object = settings
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("{} is not a JSON object", path.display()))?;
    if object.contains_key("permissions") != mcp_enabled {
        return Ok(false);
    }
    let before = object.clone();
    // The Interrupt entry is the same http hook as Stop's (one URL per
    // session); a file without it is not one this writer made.
    let Some(hooks) = object.get_mut("hooks").and_then(|h| h.as_object_mut()) else {
        return Ok(false);
    };
    if interrupt_hook {
        if !hooks.contains_key(INTERRUPT_HOOK) {
            let Some(stop) = hooks.get("Stop").cloned() else {
                return Ok(false);
            };
            hooks.insert(INTERRUPT_HOOK.into(), stop);
        }
    } else {
        hooks.remove(INTERRUPT_HOOK);
    }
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
    if *object != before {
        write_private_file(path, &serde_json::to_vec_pretty(&settings)?, 0o600)?;
    }
    Ok(true)
}

/// Whether/how to take over the user's statusline: `Some(passthrough)` =
/// inject the `agent-hook statusline` command (running the user's command
/// with the same stdin when one exists; with none it prints nothing and
/// claude renders no statusline — the TUI looks unchanged either way).
/// `None` = the user's statusLine can't be reproduced faithfully (not a
/// `command`), so injection is skipped entirely and their own config
/// applies untouched. Any command string is: it rides a file
/// ([`user_line_path`]), never the settings command line, and runs in the
/// shell its entry names on Windows, else the shell the agent ran the
/// wrapper through (`agent_hook::user_line`).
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
        Some(cmd) => Some(Some(cmd.to_string())),
    }
}

/// Write the Bearer-header file (0600) the `agent-hook` command
/// authenticates with ([`statusline_header_path`]); regenerated on every
/// spawn, and on a respawn that reuses the settings naming it
/// (`chat::resolve_respawn_inputs`: a scrub may have taken it alone).
pub(crate) fn write_header_file(
    runtime: &std::path::Path,
    session_id: &str,
    key: &str,
) -> anyhow::Result<PathBuf> {
    ensure_agents_dir(runtime)?;
    let hdr_path = statusline_header_path(runtime, session_id);
    write_private_file(
        &hdr_path,
        format!("Authorization: Bearer {key}\n").as_bytes(),
        0o600,
    )?;
    Ok(hdr_path)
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
    ensure_agents_dir(runtime)?;
    write_private_file(&path, &serde_json::to_vec_pretty(&config)?, 0o600)?;
    Ok(path)
}

#[derive(Deserialize)]
pub(crate) struct IngestQuery {
    #[serde(default)]
    key: String,
    /// Non-hook deliveries on the same route: the status line command posts
    /// with `event=statusline` (its payload has no meaningful
    /// `hook_event_name` for the state machine).
    #[serde(default)]
    event: Option<String>,
}

/// The bare token from an `Authorization: Bearer <token>` header, if present
/// and well-formed. The `agent-hook` command authenticates this way so the
/// key stays off its argv.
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
/// claude's own process) pass it as `?key=`; the status line and the
/// SessionStart command hook (the `agent-hook` command, a process of its
/// own) pass it as `Authorization: Bearer` instead so the secret never rides
/// a world-readable argv — both channels carry the same per-session key and
/// either satisfies the check.
pub(crate) async fn ingest(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<IngestQuery>,
    headers: axum::http::HeaderMap,
    Json(payload): Json<serde_json::Value>,
) -> Response {
    // The presented key rides one of two disjoint channels: the `?key=` query
    // param (the http hooks — always present) or, when that is absent, the
    // `Authorization: Bearer` header (the `agent-hook` command, which keeps
    // the key off its argv). Query-first so an unrelated Authorization header (a
    // client that always sends the daemon token) can't shadow the hook key.
    let presented_key = if query.key.is_empty() {
        bearer_token(&headers).unwrap_or_default()
    } else {
        query.key.as_str()
    };
    // Statusline heartbeat (the status line command posts the TUI's
    // statusline JSON with `?event=statusline`): quantized usage telemetry
    // only — it never touches the hook state machine. Liberal ingest: an
    // unknown shape is logged and dropped, never an error back at it.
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
    // A chat's turn ends are the protocol's (its interrupted `TurnAborted`),
    // and `Interrupt` can land after a Send now's next turn has opened: for
    // a session that is not a terminal it is no turn end at all, so it
    // clears no state, subagents, waiting-on line or now-line and moves no
    // git anchor of the turn that may be running.
    let event = if event == "Interrupt" && state.sessions.get(&id).is_none() {
        ""
    } else {
        event
    };
    // A hook fired inside a subagent (`agent_id` set — verified claude
    // 2.1.289) speaks for the subagent, not the session: its `cwd` is the
    // subagent's folder, and what this answers lands in the subagent's
    // context.
    let own_hook = subagent_identity(&payload).is_none();
    // The session's own SessionStart, by source. A subagent's is answered
    // with nothing of the session's: it could take the one-time cluster
    // context.
    let start_source = (event == "SessionStart" && own_hook)
        .then(|| payload.get("source").and_then(|s| s.as_str()).unwrap_or(""));
    // The session's context was just compacted (auto or `/compact`; claude
    // 2.1.332 runs SessionStart `compact` before the boundary, Pass 69) or
    // cleared: what the context carried goes back in.
    let compacted = start_source == Some("compact");
    let context_lost = compacted || start_source == Some("clear");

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
        // claude 2.1.196), so capture it from any event — SessionStart answers
        // only some of its sources (`SESSION_START_MATCHER`).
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
            "Stop" | "StopFailure" | "Interrupt" | "SessionEnd" if !record.subagents.is_empty() => {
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
        // fires first (see below), and again after a compaction or a clear;
        // the record's flag is only SET once the context actually exists —
        // checked outside this lock.
        context_lost
            || ((start_source.is_some() || event == "UserPromptSubmit")
                && !record.compute_ctx_delivered)
    };

    // Every hook payload carries claude's current `cwd`: an agent that
    // enters a worktree mid-session is shown there (git session tracker).
    // A subagent's is its own worktree under `isolation: "worktree"` while
    // the session itself has not moved, so those never move it.
    if own_hook {
        if let Some(cwd) = payload.get("cwd").and_then(|c| c.as_str()) {
            changed |= state.git.sessions.note_hook_cwd(&id, cwd);
        }
    }
    if matches!(event, "Stop" | "Interrupt") {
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
                // A stopped turn fires `Interrupt` and no `Stop` (Pass 85).
                "Interrupt" => tui.stop(&id, now, "interrupted", None),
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
    // first: the SessionStart command hook at startup or resume (chat mode
    // has no other: UserPromptSubmit does not fire for stdin messages —
    // PROTOCOL.md), else the first UserPromptSubmit; and again at every
    // compaction or `/clear`, which lose it. Off-cluster `agent_context` is None after
    // one Option check and one atomic load — response unchanged.
    //
    // The context and active plugins' lines are found together, and on
    // SessionStart each within `SESSION_START_BUDGET`: the hook command
    // gives up at 8 s, and a cold start in a job is when both are slow (a first
    // squeue, a plugin's first compile). The context counts as delivered
    // only once the whole answer is built, at the very end: a request
    // dropped before then (the client gone) leaves it for the next carrier.
    let plugin_start = matches!(start_source, Some("startup" | "resume" | ""));
    let limit = start_source.map(|_| SESSION_START_BUDGET);
    let (cluster_ctx, plugin_lines) = tokio::join!(
        within(limit, async {
            if compute_ctx_pending {
                state.compute.agent_context().await
            } else {
                None
            }
        }),
        // Active plugins: each may add one line on a carrier that already
        // fires — never a new turn. Nothing switched on returns before any
        // work. SessionStart only at a start or resume: the plugin event
        // names the hook, not its source, so a plugin would repeat its line
        // after every compaction.
        within(limit, async {
            if plugin_start || event == "UserPromptSubmit" {
                crate::plugins::runtime::hook(&state, &id, event).await
            } else {
                Vec::new()
            }
        }),
    );
    let cluster_ctx = cluster_ctx.flatten();
    let mut context: Vec<String> = Vec::new();

    // A chat's plan card: a compaction's summary keeps no MCP tool state,
    // and an agent that lost its plan stopped updating the card. Nothing
    // when no step is left to do.
    if compacted {
        context.extend(crate::mcp::plan_reanchor_note(&id));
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

    context.extend(plugin_lines.unwrap_or_default());

    // Messages from other agents ride the same carriers: at the agent's
    // next step (PostToolUse — live-verified to reach claude in chat mode
    // too, PROTOCOL.md Pass 39) or with the user's prompt (never SessionStart:
    // see `comms::hook_context`). Never a new turn; nothing waiting adds
    // nothing. A subagent's hook is never
    // the carrier: the message would be marked read inside a context the
    // session's own agent never sees — it waits for the session's next step.
    if own_hook {
        context.extend(crate::comms::hook_context(&state, &id, event).await);
    }

    // Moved in the rail since it was last told where it sits: one line, on
    // the same carriers (`comms::place_notice`).
    if own_hook
        && matches!(event, "PostToolUse" | "UserPromptSubmit")
        && crate::comms::enabled(&state)
    {
        context.extend(crate::comms::place_notice(&state, &id));
    }

    // Two live sessions here wrote the same file: this one hears about the
    // other, once per file per pair (claude reads PostToolUse and
    // UserPromptSubmit context alike). Nothing locks; with no overlap this
    // adds nothing and the answer stays byte-identical.
    if own_hook && matches!(event, "PostToolUse" | "UserPromptSubmit") {
        context.extend(crate::history::same_file_lines(&state, &id));
    }

    // The cluster context leads the answer, marked delivered now that the
    // answer is ready (nothing awaits after this). Re-checked under the
    // lock: a concurrent hook may have delivered it meanwhile.
    if let Some(ctx) = cluster_ctx {
        let mut agents = crate::lock(&state.agents);
        if let Some(record) = agents.get_mut(&id) {
            if context_lost || !record.compute_ctx_delivered {
                record.compute_ctx_delivered = true;
                context.insert(0, ctx);
            }
        }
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

/// `work`, given at most `limit` when there is one; `None` when it ran out.
async fn within<T>(
    limit: Option<Duration>,
    work: impl std::future::Future<Output = T>,
) -> Option<T> {
    match limit {
        Some(limit) => tokio::time::timeout(limit, work).await.ok(),
        None => Some(work.await),
    }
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

/// Whether the record under `session_id` is a successor's: it carries another
/// key than the one the watch started with.
fn succeeded(state: &AppState, session_id: &str, key: Option<&str>) -> bool {
    key.is_some_and(|key| {
        crate::lock(&state.agents)
            .get(session_id)
            .is_some_and(|r| r.key != key)
    })
}

/// The watch found no process under its session: end what the session kept
/// and retire its record.
///
/// The successor check runs again first. A successor's record can land after
/// the poll's own check and before its liveness read, while the successor's
/// driver has not registered; without this look the old watch dropped the
/// successor's messages and requests and told plugins it had ended, in the
/// moment it was starting. The state goes before the record on purpose:
/// `session_ended` reads the workspace mapping `retire_own` removes.
pub(crate) fn end_watched(
    state: &Arc<AppState>,
    session_id: &str,
    key: Option<&str>,
    pinned: Option<&str>,
    osc: Option<&str>,
) {
    if succeeded(state, session_id, key) {
        return;
    }
    // This path only retires on PTY absence — a chat driver keeps the session
    // alive via `session_alive`, and its own exit path retires first — so the
    // surface here is always the terminal. A hook turn still open at death
    // never gets its Stop.
    crate::lock(&state.tui_episodes).forget(session_id);
    state.comms.forget_session(session_id);
    crate::plugins::runtime::session_ended(state, session_id);
    crate::recents::retire_own(
        state,
        session_id,
        key,
        pinned,
        osc,
        chimaera_agent::model::SessionUi::Term,
    );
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
    // The record this watch serves (every caller inserts it first). A
    // successor under the same id gets a fresh record, with a fresh key, and
    // a watch of its own; this one then ends and never retires it. Without
    // that, a Mastermind parked and woken within one poll was retired by its
    // old watch in the moment before its new driver registered.
    let key = crate::lock(&state.agents)
        .get(&session_id)
        .map(|r| r.key.clone());
    tokio::spawn(async move {
        let mut tailed: Option<PathBuf> = None;
        let mut cursor = TailCursor::default();
        // Last name facts seen live, for the recents entry: SessionInfo is
        // gone by the time the death tick fires.
        let mut last_pin: Option<String> = None;
        let mut last_osc: Option<String> = None;
        loop {
            tokio::time::sleep(poll_interval()).await;

            if succeeded(&state, &session_id, key.as_deref()) {
                return;
            }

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
                end_watched(
                    &state,
                    &session_id,
                    key.as_deref(),
                    last_pin.as_deref(),
                    last_osc.as_deref(),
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
            Some(&[]),
            Compaction {
                enabled: Some(false),
                at: Some(70),
            },
            None,
            false,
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
            true,
            false,
        )
        .unwrap();
        let after = read();
        assert_eq!(after["autoCompactEnabled"], json!(true));
        assert_eq!(after["env"]["CLAUDE_AUTOCOMPACT_PCT_OVERRIDE"], json!("85"));
        assert_eq!(after["hooks"], before["hooks"]);
        assert_eq!(after["permissions"], before["permissions"]);
        // No pick keeps the session's own switch; Agent default drops the
        // threshold, and the `env` it leaves empty.
        refresh_settings_compaction(&path, Compaction::default(), true, false).unwrap();
        let cleared = read();
        assert_eq!(cleared["autoCompactEnabled"], json!(true));
        assert!(cleared.get("env").is_none());
        std::fs::remove_file(&path).ok();
        std::fs::remove_file(statusline_header_path(&rt, &sid)).ok();
    }

    /// `Interrupt` rides the settings only for a CLI that knows it: 2.1.333
    /// answers the unknown event with a "Settings Warning" dialog that holds
    /// a terminal at startup (live, Pass 85).
    #[test]
    fn interrupt_hook_is_gated_on_the_cli_version() {
        assert!(claude_has_interrupt_hook(Some("2.1.341 (Claude Code)")));
        assert!(claude_has_interrupt_hook(Some("2.1.335")));
        assert!(claude_has_interrupt_hook(Some("2.2.0 (Claude Code)")));
        assert!(!claude_has_interrupt_hook(Some("2.1.333 (Claude Code)")));
        assert!(!claude_has_interrupt_hook(Some(
            "2.1.335-beta (Claude Code)"
        )));
        assert!(!claude_has_interrupt_hook(Some("Claude Code")));
        assert!(!claude_has_interrupt_hook(None));

        let rt = run_dir();
        for wired in [true, false] {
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
                Some(&[]),
                Compaction::default(),
                None,
                wired,
            )
            .unwrap();
            let value: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            let url = format!("http://127.0.0.1:43999/api/v1/agent-events/{sid}?key={key}");
            if wired {
                // An http hook, like Stop: live 2.1.341 posts it to the
                // ingest route from both a terminal's Esc and a chat's
                // `interrupt`.
                assert_eq!(value["hooks"]["Interrupt"][0]["hooks"][0]["type"], "http");
                assert_eq!(
                    value["hooks"]["Interrupt"][0]["hooks"][0]["url"],
                    json!(url)
                );
            } else {
                assert!(value["hooks"].get("Interrupt").is_none());
            }
            assert_eq!(value["hooks"]["Stop"][0]["hooks"][0]["url"], json!(url));
            // A respawn that reuses the file follows the CLI installed now:
            // an upgrade adds the hook (Stop's own entry, the same URL), a
            // downgrade below 2.1.335 takes it out, and nothing else moves.
            let read = || -> serde_json::Value {
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap()
            };
            for now in [!wired, wired] {
                assert!(
                    refresh_settings_compaction(&path, Compaction::default(), true, now).unwrap()
                );
                let reused = read();
                let mut expected = value["hooks"].clone();
                if now {
                    expected["Interrupt"] = value["hooks"]["Stop"].clone();
                } else {
                    expected.as_object_mut().unwrap().remove("Interrupt");
                }
                assert_eq!(reused["hooks"], expected, "interrupt hook {now}");
                assert_eq!(reused["permissions"], value["permissions"]);
            }
            // A file with no hooks block is not one this writer made: it is
            // regenerated, never patched.
            std::fs::write(&path, b"{\"permissions\": {}}").unwrap();
            assert!(
                !refresh_settings_compaction(&path, Compaction::default(), true, true).unwrap()
            );
            for file in session_file_paths(&rt, &sid) {
                std::fs::remove_file(file).ok();
            }
        }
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
            Some(&[]),
            Compaction::default(),
            None,
            false,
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
        // SessionStart is a command hook (Claude Code runs no http hook for
        // it): this binary's `agent-hook session-start`, which posts with the
        // key from the 0600 header file, never on its command line or in its
        // URL.
        let start = &value["hooks"]["SessionStart"][0];
        assert_eq!(start["matcher"], "startup|resume|compact|clear");
        assert_eq!(start["hooks"][0]["type"], "command");
        assert_eq!(start["hooks"][0]["timeout"], 10);
        let hdr_path = statusline_header_path(&rt, &sid);
        let command = start["hooks"][0]["command"].as_str().unwrap();
        assert_eq!(
            command,
            crate::agent_hook::command(
                crate::agent_hook::Mode::SessionStart,
                43999,
                &sid,
                &hdr_path,
                None
            )
            .unwrap()
        );
        assert!(
            command.contains(&format!(
                " agent-hook session-start --port 43999 --session {sid} --header "
            )),
            "{command}"
        );
        assert!(!command.contains(&key), "{command}");
        assert!(!value["statusLine"]["command"]
            .as_str()
            .unwrap()
            .contains(&key));
        assert_eq!(
            std::fs::read_to_string(&hdr_path).unwrap(),
            format!("Authorization: Bearer {key}\n")
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&hdr_path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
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
                "mcp__chimaera__highlight_result",
                "mcp__chimaera__document_guide",
                "mcp__chimaera__check_document",
                "mcp__chimaera__open_browser",
                "mcp__chimaera__update_plan",
                "mcp__chimaera__open_items",
                "mcp__chimaera__suggest_thread",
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
    }

    /// The session files' folders are private: a folder of ours that is too
    /// open is tightened, a link of ours is followed to a target held to the
    /// same rules, anything else is refused with the reason, and a file is
    /// replaced with its mode from the first byte, whatever the old one was
    /// (a link included). Another user's folder needs root to set up: that
    /// refusal is `chimaera_core::ensure_private_dir`'s own, tested there.
    // Modes, uids and links are Unix's; on Windows the profile's ACL is the
    // privacy (`private_dir`).
    #[cfg(unix)]
    #[test]
    fn session_files_go_only_into_private_folders() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;

        let rt = run_dir();
        std::fs::create_dir_all(rt.join("agents")).unwrap();
        for dir in [rt.clone(), rt.join("agents")] {
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
        }
        let agents = ensure_agents_dir(&rt).unwrap();
        assert_eq!((mode(&rt), mode(&agents)), (0o700, 0o700));

        let hdr = statusline_header_path(&rt, "s-1");
        std::fs::write(&hdr, "old").unwrap();
        std::fs::set_permissions(&hdr, std::fs::Permissions::from_mode(0o666)).unwrap();
        write_header_file(&rt, "s-1", "k").unwrap();
        assert_eq!(
            std::fs::read_to_string(&hdr).unwrap(),
            "Authorization: Bearer k\n"
        );
        assert_eq!(mode(&hdr), 0o600);
        // No temporary file is left beside it.
        assert_eq!(std::fs::read_dir(&agents).unwrap().count(), 1);

        // Links planted at a session's files are replaced, never written
        // through: the files they pointed at keep their content.
        let outside = run_dir();
        std::fs::create_dir_all(&outside).unwrap();
        for name in ["s-2-settings.json", "s-2-mcp.json"] {
            std::fs::write(outside.join(name), "theirs").unwrap();
            std::os::unix::fs::symlink(outside.join(name), agents.join(name)).unwrap();
        }
        write_settings(
            &rt,
            "s-2",
            "k2",
            9,
            None,
            None,
            None,
            Some(&[]),
            Compaction::default(),
            None,
            false,
        )
        .unwrap();
        write_mcp_config(&rt, "s-2", "k2", 9).unwrap();
        for name in ["s-2-settings.json", "s-2-mcp.json"] {
            assert_eq!(
                std::fs::read_to_string(outside.join(name)).unwrap(),
                "theirs"
            );
            let meta = std::fs::symlink_metadata(agents.join(name)).unwrap();
            assert!(meta.file_type().is_file(), "{name}");
            assert_eq!(meta.permissions().mode() & 0o777, 0o600, "{name}");
        }
        // The reuse path keeps the folders private too.
        std::fs::set_permissions(&agents, std::fs::Permissions::from_mode(0o755)).unwrap();
        refresh_settings_compaction(
            &settings_path(&rt, "s-2"),
            Compaction {
                enabled: Some(false),
                at: None,
            },
            true,
            false,
        )
        .unwrap();
        assert_eq!(mode(&agents), 0o700);

        // A runtime folder the user linked elsewhere is followed, and its
        // target held to the same rules.
        let target = run_dir();
        std::fs::create_dir_all(&target).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();
        let linked = run_dir();
        std::os::unix::fs::symlink(&target, &linked).unwrap();
        ensure_agents_dir(&linked).unwrap();
        assert_eq!(
            (mode(&target), mode(&target.join("agents"))),
            (0o700, 0o700)
        );

        // One that is not a folder is refused with the reason and the
        // remedy in the error's own message (what the UI shows), and nothing
        // is written.
        let rt = run_dir();
        std::fs::create_dir_all(&rt).unwrap();
        std::fs::write(outside.join("file"), "").unwrap();
        std::os::unix::fs::symlink(outside.join("file"), rt.join("agents")).unwrap();
        let refused = ensure_agents_dir(&rt).unwrap_err().to_string();
        assert!(
            refused.contains(&rt.join("agents").display().to_string())
                && refused.contains("not a directory")
                && refused.contains("CHIMAERA_RUNTIME_DIR"),
            "{refused}"
        );
        assert!(write_header_file(&rt, "s-1", "k").is_err());

        // A folder that can't be made at all (its parent is a file) is a
        // plain failure, not a privacy refusal.
        let blocked = outside.join("file").join("run");
        let failed = ensure_agents_dir(&blocked).unwrap_err().to_string();
        assert!(
            failed.contains(&blocked.display().to_string())
                && !failed.contains("only by you")
                && !failed.contains("CHIMAERA_RUNTIME_DIR"),
            "{failed}"
        );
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
            Some(&[]),
            Compaction::default(),
            None,
            false,
        )
        .unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["theme"], "light");
        // The hooks still ride along untouched.
        assert_eq!(value["hooks"]["Stop"][0]["hooks"][0]["type"], "http");
        std::fs::remove_file(&path).ok();
        std::fs::remove_file(statusline_header_path(&rt, &sid)).ok();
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
            Some(&[]),
            Compaction::default(),
            None,
            false,
        )
        .unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            value["permissions"]["allow"],
            json!([
                "mcp__chimaera__notify",
                "mcp__chimaera__highlight_result",
                "mcp__chimaera__document_guide",
                "mcp__chimaera__check_document",
                "mcp__chimaera__open_browser",
                "mcp__chimaera__update_plan",
                "mcp__chimaera__open_items",
                "mcp__chimaera__suggest_thread",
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
        std::fs::remove_file(statusline_header_path(&rt, &sid)).ok();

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
            Some(&extras),
            Compaction::default(),
            None,
            false,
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
        assert_eq!(value["hooks"]["Stop"][0]["hooks"][0]["type"], "http");
        std::fs::remove_file(&path).ok();
        std::fs::remove_file(statusline_header_path(&rt, &sid)).ok();

        let sid = fresh_session_id();
        let path = write_settings(
            &rt,
            &sid,
            &key,
            43999,
            None,
            None,
            Some(MastermindMode::Auto),
            Some(&[]),
            Compaction::default(),
            None,
            false,
        )
        .unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["permissions"]["allow"], json!(["mcp__chimaera"]));
        std::fs::remove_file(&path).ok();
        std::fs::remove_file(statusline_header_path(&rt, &sid)).ok();
    }

    /// An agy terminal's session settings: the same status line command,
    /// which reports the conversation id, with agy's default line kept when
    /// the user has no statusLine of their own.
    #[test]
    fn agy_settings_report_the_conversation_and_keep_the_tui_as_it_was() {
        let rt = run_dir();
        // No statusLine of the user's: the command prints nothing and agy's
        // default line stays (stack_with_default).
        let sid = fresh_session_id();
        let path = write_agy_settings(&rt, &sid, "k", 43999, None)
            .unwrap()
            .unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let header = statusline_header_path(&rt, &sid);
        assert_eq!(
            value,
            json!({"statusLine": {
                "type": "command",
                "command": crate::agent_hook::command(
                    crate::agent_hook::Mode::StatusLine, 43999, &sid, &header, None
                ).unwrap(),
                "stack_with_default": true,
            }})
        );
        assert_eq!(
            std::fs::read_to_string(&header).unwrap(),
            "Authorization: Bearer k\n"
        );
        let first = sid;

        // The user's own line keeps rendering through the command, with its
        // other keys (and its own stacking choice) as they were.
        let sid = fresh_session_id();
        let user = json!({"type": "command", "command": "my-line --short", "padding": 1});
        let path = write_agy_settings(&rt, &sid, "k", 43999, Some(&user))
            .unwrap()
            .unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["statusLine"]["padding"], 1);
        assert!(value["statusLine"].get("stack_with_default").is_none());
        let user_file = user_line_path(&rt, &sid);
        assert_eq!(
            value["statusLine"]["command"],
            json!(crate::agent_hook::command(
                crate::agent_hook::Mode::StatusLine,
                43999,
                &sid,
                &statusline_header_path(&rt, &sid),
                Some(&user_file),
            )
            .unwrap())
        );
        assert_eq!(
            std::fs::read_to_string(&user_file).unwrap(),
            "my-line --short"
        );
        for sid in [first, sid] {
            std::fs::remove_file(settings_path(&rt, &sid)).ok();
            std::fs::remove_file(statusline_header_path(&rt, &sid)).ok();
            std::fs::remove_file(user_line_path(&rt, &sid)).ok();
        }

        // A line of another type than `command` stays the user's: no settings.
        let widget = json!({"type": "widget"});
        assert!(
            write_agy_settings(&rt, &fresh_session_id(), "k", 43999, Some(&widget))
                .unwrap()
                .is_none()
        );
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

    /// With no Git Bash on Windows (`git_bash::hook_shell`), Chimaera's two
    /// commands name PowerShell, so claude doesn't warn about them; the
    /// `http` hooks, `Interrupt` among them, never run in a shell and stay
    /// as they are. With no
    /// shell given, the commands carry none (claude's default).
    #[test]
    fn hook_shell_rides_both_commands_only() {
        let rt = run_dir();
        let read = |shell: Option<&str>| {
            let path = write_settings(
                &rt,
                &fresh_session_id(),
                &fresh_agent_key(),
                43999,
                None,
                None,
                None,
                Some(&[]),
                Compaction::default(),
                shell,
                true,
            )
            .unwrap();
            serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(path).unwrap())
                .unwrap()
        };
        let value = read(Some("powershell"));
        assert_eq!(
            value["hooks"]["SessionStart"][0]["hooks"][0]["shell"],
            "powershell"
        );
        assert_eq!(value["statusLine"]["shell"], "powershell");
        assert!(value["hooks"]["Stop"][0]["hooks"][0].get("shell").is_none());
        // `Interrupt` is an http hook like Stop: no shell, on any host.
        assert_eq!(value["hooks"]["Interrupt"][0]["hooks"][0]["type"], "http");
        assert!(value["hooks"]["Interrupt"][0]["hooks"][0]
            .get("shell")
            .is_none());
        let value = read(None);
        assert!(value["hooks"]["SessionStart"][0]["hooks"][0]
            .get("shell")
            .is_none());
        assert!(value["statusLine"].get("shell").is_none());
    }

    /// The user's own statusLine keeps its shell, whichever Chimaera would
    /// pick, and on Windows that shell is also written beside their command
    /// for `agent-hook`, which runs their line there whatever shell claude
    /// ran it through (claude 2.1.337 uses Git Bash whenever it has one). A
    /// shell only Chimaera filled in is not written: that line runs in the
    /// shell claude used. Their other keys stay too; the command is ours.
    #[test]
    fn the_users_statusline_shell_wins_over_the_hook_shell() {
        let rt = run_dir();
        let write = |user: &serde_json::Value, shell: Option<&str>| {
            let sid = fresh_session_id();
            let path = write_settings(
                &rt,
                &sid,
                &fresh_agent_key(),
                43999,
                None,
                Some(user),
                None,
                Some(&[]),
                Compaction::default(),
                shell,
                false,
            )
            .unwrap();
            let value =
                serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(&path).unwrap())
                    .unwrap();
            let shell_file = user_shell_file_path(&rt, &sid);
            let named = std::fs::read_to_string(&shell_file).ok();
            for file in session_file_paths(&rt, &sid) {
                std::fs::remove_file(file).ok();
            }
            (value, named)
        };
        // What the file beside the command names: Windows only.
        let named = |shell: &str| cfg!(windows).then(|| shell.to_string());
        let theirs = json!({
            "type": "command",
            "command": "Write-Output hi",
            "shell": "powershell",
            "padding": 1,
            "refreshInterval": 5,
        });
        // Git Bash present: Chimaera names no shell, theirs stays.
        let (value, file) = write(&theirs, None);
        assert_eq!(value["statusLine"]["shell"], "powershell");
        assert_eq!(file, named("powershell"));
        assert_eq!(value["statusLine"]["padding"], 1);
        assert_eq!(value["statusLine"]["refreshInterval"], 5);
        assert_eq!(value["statusLine"]["type"], "command");
        let command = value["statusLine"]["command"].as_str().unwrap();
        assert!(command.contains(" agent-hook statusline "), "{command}");
        // The reverse: a bash line where Chimaera would say PowerShell.
        let bash = json!({"type": "command", "command": "echo hi", "shell": "bash"});
        let (value, file) = write(&bash, Some("powershell"));
        assert_eq!(value["statusLine"]["shell"], "bash");
        assert_eq!(file, named("bash"));
        assert_eq!(
            value["hooks"]["SessionStart"][0]["hooks"][0]["shell"],
            "powershell"
        );
        // No shell of theirs: Chimaera's in the settings, none in the file.
        let plain = json!({"type": "command", "command": "echo hi"});
        let (value, file) = write(&plain, Some("powershell"));
        assert_eq!(value["statusLine"]["shell"], "powershell");
        assert_eq!(file, None);
        // A shell but no command: nothing to run, no file.
        let empty = json!({"type": "command", "command": " ", "shell": "bash"});
        assert_eq!(write(&empty, None).1, None);

        // A respawn that reuses the settings writes the shell file again
        // from their statusLine as it is now, and removes it once the entry
        // names no shell.
        let sid = fresh_session_id();
        let shell_file = user_shell_file_path(&rt, &sid);
        refresh_user_line(&rt, &sid, Some(&theirs)).unwrap();
        assert_eq!(
            std::fs::read_to_string(&shell_file).ok(),
            named("powershell")
        );
        refresh_user_line(&rt, &sid, Some(&plain)).unwrap();
        assert!(!shell_file.exists());
        assert!(user_line_path(&rt, &sid).exists());
        refresh_user_line(&rt, &sid, None).unwrap();
        assert!(!user_line_path(&rt, &sid).exists());
        // The hook finds it beside the command it is given.
        assert_eq!(
            crate::agent_hook::user_shell_path(&user_line_path(&rt, &sid)),
            shell_file
        );
    }

    /// The statusline heartbeat: the settings point `statusLine` at this
    /// binary's `agent-hook statusline`, which posts stdin to the ingest
    /// route. With no user statusline it prints nothing; a user command
    /// rides its own file (`--passthrough-file`), whatever it holds, and is
    /// run with the same stdin (their TUI looks unchanged); a user statusLine
    /// that isn't a command suppresses injection entirely.
    #[test]
    fn settings_statusline_command_preserves_user_statusline() {
        let rt = run_dir();

        // (a) No user statusline: the command, naming the header file only.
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
            Some(&[]),
            Compaction::default(),
            None,
            false,
        )
        .unwrap();
        let contents = std::fs::read_to_string(&path).unwrap();
        let value: serde_json::Value = serde_json::from_str(&contents).unwrap();
        let header = statusline_header_path(&rt, &sid);
        assert_eq!(value["statusLine"]["type"], "command");
        assert_eq!(
            value["statusLine"]["command"],
            json!(crate::agent_hook::command(
                crate::agent_hook::Mode::StatusLine,
                43999,
                &sid,
                &header,
                None
            )
            .unwrap())
        );
        let command = value["statusLine"]["command"].as_str().unwrap();
        assert!(
            command.contains(&format!(
                " agent-hook statusline --port 43999 --session {sid} --header "
            )),
            "{command}"
        );
        assert!(value["statusLine"].get("padding").is_none());
        // No script is written for it any more: the session's files are the
        // settings, the MCP config (not here) and the key's header.
        let mut files: Vec<String> = std::fs::read_dir(rt.join("agents"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(&sid))
            .collect();
        files.sort();
        assert_eq!(
            files,
            [
                format!("{sid}-settings.json"),
                format!("{sid}-statusline.hdr")
            ]
        );
        std::fs::remove_file(&header).ok();
        std::fs::remove_file(&path).ok();

        // (b) A user statusline command, on every platform: it runs through
        // the command from its file, padding kept. Quotes, `$(…)`,
        // backslashes and line breaks no command line could carry everywhere.
        let sid = fresh_session_id();
        let theirs = "node \"C:\\My Tools\\line.js\" --x $(date) `y`\nexit 0";
        let user = json!({"type": "command", "command": format!("  {theirs}\n"), "padding": 0});
        let path = write_settings(
            &rt,
            &sid,
            &key,
            43999,
            None,
            Some(&user),
            None,
            Some(&[]),
            Compaction::default(),
            None,
            false,
        )
        .unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["statusLine"]["padding"], 0);
        let user_file = user_line_path(&rt, &sid);
        let command = value["statusLine"]["command"].as_str().unwrap();
        assert!(command.contains(" --passthrough-file "), "{command}");
        assert!(!command.contains("My Tools"), "{command}");
        assert_eq!(std::fs::read_to_string(&user_file).unwrap(), theirs);
        // Respawned with no statusLine of theirs any more: the command file
        // goes, so a reused settings file's line prints nothing.
        refresh_user_line(&rt, &sid, None).unwrap();
        assert!(!user_file.exists());
        refresh_user_line(&rt, &sid, Some(&user)).unwrap();
        assert_eq!(std::fs::read_to_string(&user_file).unwrap(), theirs);
        std::fs::remove_file(statusline_header_path(&rt, &sid)).ok();
        std::fs::remove_file(&user_file).ok();
        std::fs::remove_file(&path).ok();

        // (c) A user statusLine we can't reproduce (a non-command type): no
        // injection at all — theirs applies untouched.
        let user = json!({"type": "widget"});
        let sid = fresh_session_id();
        let path = write_settings(
            &rt,
            &sid,
            &key,
            43999,
            None,
            Some(&user),
            None,
            Some(&[]),
            Compaction::default(),
            None,
            false,
        )
        .unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(value.get("statusLine").is_none(), "{value}");
        std::fs::remove_file(statusline_header_path(&rt, &sid)).ok();
        std::fs::remove_file(&path).ok();
    }

    /// The files a session ends with are the ones it wrote, plus, on Unix,
    /// the scripts a released daemon wrote for it there.
    #[test]
    fn session_file_paths_cover_the_stamps_and_the_old_scripts() {
        let rt = std::path::Path::new("/run/u");
        let names: Vec<String> = session_file_paths(rt, "s-1")
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        let mut expected = vec![
            "s-1-settings.json".to_string(),
            "s-1-mcp.json".into(),
            "s-1-fork-context.txt".into(),
            "s-1-statusline.stamp".into(),
            "s-1-statusline.conv".into(),
            "s-1-statusline.hdr".into(),
            "s-1-statusline.user".into(),
            "s-1-statusline.shell".into(),
        ];
        if cfg!(unix) {
            expected.extend(["s-1-statusline.sh".into(), "s-1-hook.sh".into()]);
        }
        assert_eq!(names, expected);
    }
}
