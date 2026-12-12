//! The chimaera native shell: a Tauri 2 wrapper around the same daemon and
//! web UI the browser uses. Windows load `http://127.0.0.1:{port}` straight
//! from a daemon (local, or an ssh tunnel to a remote one), so the shell
//! adds native affordances — real windows per workspace, a menu bar, remote
//! host management — without forking the UI.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
// A release build moves a command's future by value about sixteen times
// between the IPC handler and the runtime, all on the main thread, and the
// handler's own frame holds one copy of every command's future. Futures that
// grew to 25 KB overflowed the 1 MB main stack Windows gives a program (the
// app died on "connect"; debug builds box the future and never showed it).
// Await a large future through Box::pin. build.rs raises that stack as well.
#![warn(clippy::large_futures)]
#![cfg_attr(
    test,
    allow(
        clippy::disallowed_methods,
        reason = "unit tests spawn under the test runner's console and may use std's canonicalize and home; production code is linted in the non-test build"
    )
)]

mod appearance;
mod askpass;
mod command_manifest;
mod daemon;
mod http;
mod menu;
mod notify;
mod shell;
mod telemetry;
mod tray;
mod update;
mod windows;
mod wsl_beta;

fn main() {
    // A plugin job's askpass helper is this binary under another name (a
    // link, or on Windows a hard link or copy, the daemon makes when this app
    // is the daemon): ssh runs it with the prompt as its only argument.
    // Checked before everything, so it never starts a window or a second
    // daemon, and by the program's file name, which no other role uses.
    if chimaera_server::invoked_as_plugin_askpass() {
        chimaera_server::plugin_askpass_helper();
    }

    // `chimaera-app agent-hook …`: this executable is the daemon (`--daemon`
    // below), so it is also the status line and SessionStart hook command
    // the daemon writes into a session's settings
    // (`chimaera_server::run_agent_hook`). Checked first and by the first
    // argument only: it runs on every status line repaint, before anything
    // else starts, and none of the other roles' arguments look like it.
    if std::env::args_os()
        .nth(1)
        .is_some_and(|a| a == chimaera_server::AGENT_HOOK_SUBCOMMAND)
    {
        std::process::exit(chimaera_server::run_agent_hook(std::env::args_os().skip(2)));
    }

    // `chimaera-app --relay-terminal <port> <ticket>`: a login-node
    // terminal's program, run by the local daemon in the terminal's pty (on
    // Windows through `cmd.exe /c`, whose console it attaches to). It
    // carries the console to the running app, which holds the host's relay
    // connection (`chimaera_remote::terminal_bridge`). By the first argument
    // only, and before the others: it starts no runtime, daemon or window.
    if std::env::args_os()
        .nth(1)
        .is_some_and(|a| a == chimaera_remote::terminal_bridge::SUBCOMMAND)
    {
        std::process::exit(chimaera_remote::terminal_bridge::run(
            std::env::args_os().skip(2),
        ));
    }

    // The other three roles. `--askpass <prompt>` (on Windows: ssh running
    // this exe with the prompt alone) is the tiny SSH_ASKPASS helper ssh runs
    // to prompt for a password / 2FA: it relays to the running app over a
    // socket and prints the answer, no Tauri init. Checked before the daemon
    // and the windowed app: it must stay lightweight and never spawn a daemon
    // or a window.
    if askpass::is_helper_invocation() {
        askpass::run_helper();
        return;
    }

    // `chimaera-app --daemon` IS the local daemon (headless, no Tauri init),
    // so the app is self-contained — the shell spawns its own executable
    // detached and the daemon outlives every window.
    if std::env::args().any(|a| a == "--daemon") {
        daemon::run_headless();
        return;
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();

    shell::run();
}
