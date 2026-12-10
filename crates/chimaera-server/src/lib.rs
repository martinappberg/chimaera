#![cfg_attr(
    test,
    allow(
        clippy::disallowed_methods,
        reason = "unit tests spawn under the test runner's console and may use std's canonicalize and home; production code is linted in the non-test build"
    )
)]
mod agent_auth;
mod agent_browser;
mod agent_docs;
mod agent_hook;
mod agent_probe;
mod agent_setup;
mod agent_state;
mod agent_updates;
mod agents;
mod api;
mod assets;
mod browser_open;
mod chat;
mod claude_store;
mod comms;
mod compute;
mod confined;
mod doc_check;
mod download;
mod drafts;
mod embed;
mod environment;
mod episodes;
mod exec;
mod fs;
mod fs_watch;
mod git;
mod git_bash;
mod goal_outcome;
mod history;
mod job_host;
mod knowledge;
mod launcher;
mod ledger;
mod lifecycle;
mod links;
mod mcp;
mod naming;
mod notebook;
mod notices;
mod operation;
mod persist;
mod plugins;
mod proxy;
mod quickopen;
mod recents;
mod recents_archive;
mod router;
mod runtime_retention;
mod runtimes;
#[cfg(windows)]
mod session_end;
mod session_view;
mod settings;
mod shell_env;
mod spawn;
mod state;
mod subagents;
mod terminal_shell;
mod thread_context;
mod timeline;
mod update;
mod upload;
mod view_state;
mod voice;
mod workspaces;
mod ws;

/// Configuration for the chimaera daemon.
pub struct ServerConfig {
    /// Port to bind on 127.0.0.1. `None` lets the OS assign a free port.
    pub port: Option<u16>,
    /// Bind 0.0.0.0 instead of loopback (`--bind-routable`). What a cluster
    /// workspace job's `chimaera serve` passes: the app reaches the job with
    /// a plain `ssh -L <port>:<node>:<port>` through the login node, and the
    /// per-job bearer token is the gate. Loopback stays the default for every
    /// other daemon — this deliberately amends the "never accepts
    /// non-loopback" security note (architecture.md § Security notes).
    pub routable_bind: bool,
}

/// `chimaera agent-hook …` (and the app's executable run the same way): the
/// status line and SessionStart hook command a session's settings name.
pub use agent_hook::{run as run_agent_hook, SUBCOMMAND as AGENT_HOOK_SUBCOMMAND};

/// The status line command a session's settings carry when the hook runs
/// `exe`, exactly as the daemon writes it: for the binary's own tests, which
/// run it through each shell an agent may use.
#[doc(hidden)]
pub fn agent_hook_statusline_command(
    exe: &std::path::Path,
    port: u16,
    session_id: &str,
    header: &std::path::Path,
    passthrough: Option<&std::path::Path>,
) -> Option<String> {
    agent_hook::command_for(
        exe,
        agent_hook::Mode::StatusLine,
        port,
        session_id,
        header,
        passthrough,
    )
}
/// Whether `exe` runs and says it is this build (`agent-hook build-id`): the
/// check a pinned copy passes before a session's command names it. For the
/// binary's own tests, which have a real executable to check.
#[doc(hidden)]
pub fn agent_hook_runs_as_this_build(exe: &std::path::Path) -> bool {
    agent_hook::pin::runs_as_this_build(exe)
}
pub use job_host::run as run_job_host;
pub use lifecycle::run;
/// A plugin job's `SSH_ASKPASS` helper mode (`plugins::asks`).
pub use plugins::asks::{
    helper as plugin_askpass_helper, invoked_as_helper as invoked_as_plugin_askpass,
};
/// `chimaera plugin caps <release.toml> --against <pinned.toml>`: everything
/// the plugin-lock workflow decides a bump with, by this daemon's own reading.
pub use plugins::capabilities::describe_bump as plugin_bump;
/// `chimaera plugin caps <plugin.toml>`: a manifest's tier, capability
/// digest and Can list, as the lock and the card record them.
pub use plugins::capabilities::describe_manifest as plugin_capabilities;
/// `chimaera plugin caps <plugin.toml>` beside a built component: what an
/// agent is handed of the plugin's guidance, and the lines that say it.
pub use plugins::lead::{measure as plugin_guidance, report_lines as plugin_guidance_lines};
pub(crate) use router::app;
pub(crate) use state::{lock, AppState};

#[cfg(test)]
mod tests;
