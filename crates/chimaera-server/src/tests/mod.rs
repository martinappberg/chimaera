mod agent_browser;
// Every agent-probe test drives sh stand-ins for the agent CLIs.
#[cfg(unix)]
mod agent_probe;
mod agent_view;
mod agents;
mod browser_open;
mod chat;
mod comms;
mod doc_check;
mod download;
mod drafts;
mod embed;
mod environment;
mod exec;
mod fs;
mod git;
mod git_history;
mod git_repos;
mod git_sessions;
mod history;
mod knowledge;
mod ledger;
mod links;
mod mastermind;
mod mcp;
mod notebook;
mod notices;
mod package;
mod plugin_curated;
mod plugin_guidance;
mod plugin_holds;
mod plugin_host;
mod plugin_jobs;
mod plugin_offers;
mod plugin_package;
// Its installs go through the fake release host, Unix-only here like the
// other tool installs' tests.
#[cfg(unix)]
mod plugin_packs;
mod plugin_platform;
#[cfg(unix)]
mod plugin_retired;
mod plugin_status;
mod plugin_trust;
mod plugin_updates;
mod plugin_web;
mod plugins;
mod proxy;
mod recents;
mod resumables;
mod router;
mod save;
mod sessions;
mod settings;
mod shell;
mod subagents;
mod support;
mod threads;
mod upload;
mod upload_chunked;
mod validate;
mod view_state;
mod voice;
mod workspaces;
mod ws;
