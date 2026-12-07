//! The one spawn path for chimaera-owned sessions.
//!
//! `POST /api/v1/sessions` and boot resurrection (`ledger`) must produce
//! byte-identical sessions — same env injection, same hook wiring, same
//! login-shell wrap — or resurrected sessions would drift from freshly
//! spawned ones in exactly the ways that are hardest to notice (stale hook
//! ports, missing shims, un-themed TUIs). The HTTP handler owns request
//! validation; everything from "the request is valid" onward lives here.

use std::path::PathBuf;
use std::sync::Arc;

use crate::agents::AgentKind;
use crate::workspaces::Workspace;
use crate::AppState;

/// What to run in the session.
pub(crate) enum SpawnKind {
    /// The user's interactive shell, with shell integration when available.
    Shell,
    /// A program in the terminal in place of the shell (`argv` on the create
    /// route): run as given, with no shell integration and nothing sourced
    /// (on Windows the Environment prelude's variables are still laid over
    /// it, as over every session there).
    Program(Vec<String>),
    /// An agent TUI. `resume` is a native conversation id; callers
    /// guarantee it is only set where [`AgentKind::terminal_resume`] holds.
    Agent {
        kind: AgentKind,
        model: Option<String>,
        resume: Option<String>,
    },
}

/// A validated spawn request.
pub(crate) struct SpawnSpec {
    pub(crate) workspace: Workspace,
    /// Session id to (re)use. `None` mints a fresh one; resurrection passes
    /// the dead session's id so every layout tab referencing it rebinds.
    pub(crate) id: Option<String>,
    /// Pins the display name (`SessionInfo::renamed`); resurrection carries
    /// a user rename across the restart this way.
    pub(crate) name: Option<String>,
    /// Working directory override; `None` spawns at the workspace root.
    /// Resurrection passes the last polled cwd so shells come back where
    /// they were, not where they started.
    pub(crate) cwd: Option<PathBuf>,
    pub(crate) cols: Option<u16>,
    pub(crate) rows: Option<u16>,
    /// "light" | "dark" (validated by the caller).
    pub(crate) theme: String,
    /// Provisional display title for agent sessions (resurrection carries
    /// the dead session's title so the rail row stays recognizable until
    /// the agent re-titles itself). Ignored for shells.
    pub(crate) title_hint: Option<String>,
    /// Launch-scope prelude text (concatenated after the host + workspace
    /// preludes — see `environment`). Not persisted in the ledger, so
    /// resurrection passes None: a resurrected session re-runs the durable
    /// scopes only.
    pub(crate) prelude: Option<String>,
    /// The program a plain terminal runs in place of `terminal.shell`:
    /// resurrection passes the shell the dead session ran. One that no
    /// longer exists falls back to the setting. Ignored for other kinds.
    pub(crate) shell: Option<String>,
    pub(crate) kind: SpawnKind,
    /// Who started it, for an agent session's history record (shells keep
    /// none).
    pub(crate) started_by: crate::history::StartedBy,
    /// Where an agent session sits among threads (default: a conversation of
    /// its own). Ignored for shells.
    pub(crate) lineage: crate::agent_state::Lineage,
}

/// Why a spawn could not happen.
pub(crate) enum SpawnFailure {
    /// The agent binary is missing/broken; the message is the detection
    /// error shown to the user (HTTP 409).
    AgentUnavailable(String),
    /// Everything else (HTTP 500).
    Internal(anyhow::Error),
}

/// Spawn a session per `spec` and register all its server-side state.
/// Returns the same session JSON `GET /sessions` would list it with.
pub(crate) async fn spawn_session(
    state: &Arc<AppState>,
    spec: SpawnSpec,
) -> Result<serde_json::Value, SpawnFailure> {
    let workspace = spec.workspace;
    // Every session gets a pre-picked id: it rides in the spawn env as
    // CHIMAERA_SESSION (shells too — typed agents need their session
    // context) and, for claude, in the hook URL.
    let id = spec.id.unwrap_or_else(crate::agents::fresh_session_id);
    let cwd = spec.cwd.unwrap_or_else(|| workspace.root.clone());
    let usage;
    // The user's environment prelude (startup ⊕ host ⊕ workspace ⊕ launch),
    // written per session and sourced once by the shell rc / agent wrapper.
    // Runs per real spawn only — reconnects reattach to the live PTY. A
    // program on Unix gets none: no shell would source it. On Windows it
    // does, deliberately: `overlay_prelude` lays the prelude's variables
    // over every session there, the app's login-node `ssh` included.
    let prelude = if cfg!(unix) && matches!(spec.kind, SpawnKind::Program(_)) {
        None
    } else {
        let startup = crate::environment::job_startup().await;
        crate::environment::materialize_prelude(
            state,
            &id,
            &workspace.id,
            spec.prelude.as_deref(),
            startup.as_deref(),
        )
    };
    let mut env = crate::api::session_env(state, &id, &spec.theme, prelude.as_deref());
    // A plain shell's launch, composed here because it decides how the
    // prelude arrives: the user's `terminal.shell`, else the login shell.
    let shell_program = match spec.kind {
        SpawnKind::Shell => {
            Some(crate::terminal_shell::terminal_program(state, spec.shell.as_deref()).await)
        }
        _ => None,
    };
    // Off the reactor: it writes the integration scripts when they changed.
    let shell_launch = match &shell_program {
        Some((program, _)) => {
            let (program, base) = (program.clone(), state.runtime_dir_later());
            Some(
                tokio::task::spawn_blocking(move || {
                    chimaera_core::shellint::shell_launch_for(&program, &base())
                })
                .await
                .unwrap_or_else(|err| Err(anyhow::anyhow!("shell integration panicked: {err}"))),
            )
        }
        None => None,
    };
    let shell_sources_prelude = matches!(&shell_launch, Some(Ok(l)) if l.sources_prelude);
    if cfg!(windows) && shell_sources_prelude {
        // A PowerShell terminal loads the user's profiles itself, then its
        // integration script dot-sources the prelude, as a Unix terminal
        // sources it after the rc files: the same order as the capture an
        // agent gets, functions and aliases included, and nothing to wait
        // for. Laying the capture over it as well would have the profiles
        // run again after it and undo what the prelude changed.
        if let Some(path) = &prelude {
            env.push(("CHIMAERA_PRELUDE".to_string(), path.display().to_string()));
        }
    } else {
        // Windows runs the prelude from the workspace's own root, not this
        // session's `cwd` (a restored terminal's last folder, a worktree
        // checkout): one capture serves every session and view of the
        // workspace, the rule chats follow too (`environment::prelude_folder`).
        crate::environment::overlay_prelude(prelude.as_deref(), &workspace.root, &mut env).await;
    }
    let env_remove = crate::api::spawn_env_remove(&env);
    let mut opts = chimaera_pty::SpawnOpts {
        cwd,
        name: spec.name,
        cols: spec
            .cols
            .map_or(80, |c| c.clamp(20, chimaera_pty::MAX_TERMINAL_COLS)),
        rows: spec
            .rows
            .map_or(24, |r| r.clamp(5, chimaera_pty::MAX_TERMINAL_ROWS)),
        command: None,
        id: Some(id.clone()),
        env,
        env_remove,
        // settings.json ground truth; applies to sessions spawned from now on.
        scrollback: crate::lock(&state.settings).scrollback_lines(),
    };

    let mut spawned_agent = None;
    match &spec.kind {
        // Plain shells start as login shells with shell integration
        // injected (OSC 133 journal marks; the launch reads the profile, the
        // rc, then puts the shim dir back first and runs the prelude); a
        // failure to materialize the scripts degrades to a plain spawn. Its
        // env lands ON TOP of the session env (shims PATH,
        // CHIMAERA_*) — the two use disjoint variable sets, so nothing is
        // clobbered.
        SpawnKind::Shell => {
            usage = crate::runtime_retention::acquire(state, None, vec![])
                .await
                .map_err(SpawnFailure::Internal)?
                .0;
            match shell_launch {
                Some(Ok(launch)) => {
                    opts.command = Some(launch.argv);
                    opts.env.extend(launch.env);
                }
                Some(Err(err)) => {
                    tracing::warn!(%err, "shell integration unavailable; spawning plain shell");
                    // A chosen shell still starts, without integration;
                    // the automatic one keeps the PTY's own login launch.
                    if let Some((program, true)) = &shell_program {
                        opts.command = Some(vec![program.clone()]);
                    }
                }
                None => {}
            }
        }
        SpawnKind::Program(argv) => {
            usage = crate::runtime_retention::acquire(state, None, vec![])
                .await
                .map_err(SpawnFailure::Internal)?
                .0;
            opts.command = Some(argv.clone());
        }
        // Agent sessions: resolve the agent binary (cached, via the login
        // shell; user install first, managed fallback), and — for claude —
        // generate the per-session settings file that wires its hooks to
        // this daemon and carries the scheme theme.
        SpawnKind::Agent {
            kind: agent_kind,
            model,
            resume,
        } => {
            let agent_kind = *agent_kind;
            let detection = crate::launcher::detect(state, agent_kind, false).await;
            let bin = match detection.path {
                Ok(path) => path,
                Err(msg) => return Err(SpawnFailure::AgentUnavailable(msg)),
            };
            opts.env.extend(crate::runtimes::managed_agent_env(
                agent_kind,
                detection.managed,
            ));
            // Whether a chat would open this terminal's conversations now
            // (the row's view switch), judged on the activation path.
            let shares_conversations = crate::launcher::chat_shares_conversations(
                state,
                agent_kind,
                &bin,
                detection.version.as_deref(),
            )
            .await;
            let (guard, mut binaries) =
                crate::runtime_retention::acquire(state, Some(agent_kind), vec![bin])
                    .await
                    .map_err(SpawnFailure::Internal)?;
            usage = guard;
            let bin = binaries.remove(0);
            let key = crate::agents::fresh_agent_key();
            // Hook injection is claude-only: other agents have no hook system
            // to wire, so their sessions stay honestly "unknown". The scheme
            // theme rides in the same settings file — unless the user's own
            // settings already set one (respect the explicit choice).
            let settings = if agent_kind == AgentKind::Claude {
                let gates = crate::runtimes::claude_settings_gates(
                    &state.claude_settings_path,
                    &workspace.root,
                )
                .await;
                let settings_theme = (!gates.theme_set).then_some(spec.theme.as_str());
                let plugin_tools = crate::plugins::spawn_allow(state, &workspace.id).await;
                // A resumed conversation's own auto-compact pick (its chat
                // view's switch), else the daemon's setting; the threshold
                // is the daemon's.
                let compaction = crate::chat::claude_compaction(state, resume.as_deref());
                // PTY TUI spawns are never the Mastermind (a chat-only role);
                // only active plugins' tools may ride a permissions block.
                match crate::agents::write_settings(
                    &state.runtime_dir(),
                    &id,
                    &key,
                    state.port,
                    settings_theme,
                    gates.statusline.as_ref(),
                    None,
                    &plugin_tools,
                    compaction,
                    gates.hook_shell,
                ) {
                    Ok(path) => Some(path),
                    Err(err) => {
                        tracing::error!(%err, "failed to write agent settings");
                        return Err(SpawnFailure::Internal(err));
                    }
                }
            } else if agent_kind == AgentKind::Antigravity {
                // agy has no hooks to wire per session; its statusLine
                // reports the conversation id (`agents::write_agy_settings`).
                crate::agents::agy_session_settings(state, &id, &key, detection.version.as_deref())
                    .await
            } else {
                None
            };
            // Codex themes via `-c tui.theme=` (config-file override, verified
            // against codex 0.142.5); skipped when the user's own config.toml
            // picks a theme.
            let codex_theme = (agent_kind == AgentKind::Codex
                && !crate::runtimes::codex_user_theme_set(&state.codex_config_path))
            .then(|| crate::runtimes::codex_theme_name(&spec.theme));
            // Claude also carries the linked-terminals MCP config (per-session
            // endpoint + key); other agents' MCP integrations come later.
            let mcp_config = if agent_kind == AgentKind::Claude {
                match crate::agents::write_mcp_config(&state.runtime_dir(), &id, &key, state.port) {
                    Ok(path) => Some(path),
                    Err(err) => {
                        tracing::error!(%err, "failed to write agent mcp config");
                        crate::agents::remove_session_files_later(state.runtime_dir_later(), &id);
                        return Err(SpawnFailure::Internal(err));
                    }
                }
            } else {
                None
            };
            // Codex TUIs reach the chimaera endpoint while agent
            // communication is on (default) or a plugin with tools is active
            // here (`spawn_allow`); with neither, the argv and env stay
            // exactly what they were.
            let codex_plugin_tools = if agent_kind == AgentKind::Codex {
                crate::plugins::spawn_allow(state, &workspace.id).await
            } else {
                Vec::new()
            };
            // Codex resume is a subcommand (`codex resume <thread>`), not a
            // flag. Fresh Codex and every other spawn keep the normal builder
            // (claude `--resume`, agy `--conversation`); the dedicated resume
            // builder pins Codex's argv order.
            let mut argv = if agent_kind == AgentKind::Codex && resume.is_some() {
                crate::launcher::build_agent_resume_command(
                    agent_kind,
                    &bin,
                    settings.as_deref(),
                    model.as_deref(),
                    resume.as_deref(),
                    None,
                    None,
                    codex_theme,
                    None,
                )
            } else {
                crate::launcher::build_agent_command(
                    agent_kind,
                    &bin,
                    settings.as_deref(),
                    model.as_deref(),
                    resume.as_deref(),
                    codex_theme,
                )
            };
            if let Some(mcp) = &mcp_config {
                argv.push("--mcp-config".to_string());
                argv.push(mcp.to_string_lossy().into_owned());
            }
            argv.extend(
                crate::runtimes::managed_tui_args_for(agent_kind, detection.managed, &bin).await,
            );
            if agent_kind == AgentKind::Codex {
                let at = crate::lock(&state.settings).auto_compact_at();
                crate::launcher::push_codex_compact_at(&mut argv, at);
            }
            if !codex_plugin_tools.is_empty() {
                // Pre-approved: the prompt-free tools every session gets
                // (`notify`) plus the active plugins' own.
                let approve: Vec<String> = crate::mcp::ALWAYS_ALLOWED_TOOLS
                    .iter()
                    .map(|t| t.to_string())
                    .chain(codex_plugin_tools)
                    .collect();
                // `-c` trails `resume <thread>` too, like the theme override.
                argv.extend(crate::launcher::codex_tui_mcp_args(
                    &crate::agents::mcp_url_bare(&id, state.port),
                    &approve,
                ));
                // The key rides the env, never world-readable argv; env is
                // applied after env_remove, so nothing strips it.
                opts.env
                    .push((crate::launcher::CODEX_MCP_KEY_ENV.to_string(), key.clone()));
            }
            // Login-shell wrap: agents must see the user's terminal environment
            // (exported API keys, nvm PATHs) — the daemon's own env never
            // sourced their profile. The wrap is login-only, so what the
            // interactive rc exports comes from the captured environment.
            crate::shell_env::overlay(&mut opts.env).await;
            opts.env_remove = crate::api::spawn_env_remove(&opts.env);
            opts.command = Some(crate::launcher::wrap_login_shell(
                &crate::launcher::login_shell(),
                argv,
            ));
            // Register the record before spawning so no hook can beat it in.
            let mut record = crate::agents::AgentRecord::new(key, agent_kind);
            // Older claude CLIs fork a new session id on --resume (2.1.283
            // keeps it); remember the ancestor so recents can hide (and later
            // supersede) the old conversation either way.
            record.resumed_from = resume.clone();
            record.lineage = spec.lineage.clone();
            record.shares_conversations = shares_conversations;
            // A carried-over title slots in as the provisional first-prompt
            // name: it loses to any real title the agent produces, exactly
            // like a first prompt would.
            record.first_prompt = spec.title_hint.clone();
            record.spawn_cwd = Some(opts.cwd.clone());
            crate::lock(&state.agents).insert(id.clone(), record);
            spawned_agent = Some(agent_kind);
        }
    }

    match state.sessions.spawn(opts) {
        Ok(info) => {
            crate::runtime_retention::watch(state.clone(), info.id.clone(), usage);
            crate::lock(&state.session_workspaces).insert(info.id.clone(), workspace.id.clone());
            // Remember the spawn theme: resurrection re-themes the session's
            // successor with it (there is no other durable record of it).
            crate::lock(&state.session_themes).insert(info.id.clone(), spec.theme.clone());
            if let Some((program, _)) = &shell_program {
                crate::lock(&state.session_shells).insert(info.id.clone(), program.clone());
            }
            let mut polled = None;
            if spawned_agent.is_some() {
                crate::agents::spawn_agent_watch(
                    state.clone(),
                    info.id.clone(),
                    spec.started_by.clone(),
                );
            } else {
                // Prime the display name (a fresh shell sits at the root, so
                // it is the shell itself) and start the naming watcher.
                let shell = match &shell_program {
                    Some((program, true)) => crate::naming::shell_name_of(program),
                    _ => crate::naming::default_shell_name(),
                };
                crate::lock(&state.display_names).insert(info.id.clone(), shell.clone());
                polled = Some(shell);
                crate::naming::spawn_shell_watch(state.clone(), info.id.clone());
            }
            state.changes.notify_waiters();
            let agent = crate::lock(&state.agents).get(&info.id).cloned();
            Ok(crate::session_view::session_json(
                &info,
                Some(workspace.id),
                agent.as_ref(),
                polled.as_deref(),
                None,  // fresh session: cwd_current is the spawn cwd
                None,  // no exec in flight
                false, // a fresh PTY spawn is never a bound Mastermind
            ))
        }
        Err(err) => {
            crate::lock(&state.agents).remove(&id);
            // A session that never started takes its files too.
            crate::agents::remove_session_files_later(state.runtime_dir_later(), &id);
            tracing::error!(%err, "failed to spawn session");
            Err(SpawnFailure::Internal(err))
        }
    }
}
