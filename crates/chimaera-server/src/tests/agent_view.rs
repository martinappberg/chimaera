//! "Core never changes what agents see" (timeline-knowledge-plugins plan
//! §10), pinned. Everything a WORKER agent is handed — the MCP tool list,
//! the initialize instructions (plain and supervised), the generated claude
//! `--settings`, the codex chat argv — is compared byte-for-byte against
//! fixtures. Agent communication (on by default) adds exactly its four
//! tools and paragraph; switched off, the view is the same without them
//! (`*_off`). Only a workspace with a plugin
//! switched on may differ further, and only by exactly what that plugin's
//! card says it adds.
//!
//! Re-bless deliberately (a real, reviewed change to the worker view):
//! `CHIMAERA_BLESS_AGENT_VIEW=1 cargo test -p chimaera-server agent_view`.
//! Re-blessed 2026-10-15: the comms tool and paragraph name every runtime
//! (Claude, Codex, Antigravity, Grok, Cursor), and the generated settings
//! pre-allow `mcp__chimaera__update_plan`. The worker here is a terminal
//! session, so the plan paragraph and tool a Claude CHAT gets (`mcp.rs`
//! `plan_tool_for`) are pinned in `tests/mcp.rs`, not in these fixtures.
//! Re-blessed 2026-10-23 (#344): the comms paragraph asks agents not to send
//! thanks or acknowledgements, since the Always wake policy has no caps.
//! Re-blessed 2026-10-23: the tool list carries MCP `annotations`
//! (`readOnlyHint` on the read-only tools, explicit non-idempotent ones on
//! `read_messages`), so Claude Code 2.1.307+ retries a read-only call cut off
//! by a closed connection and never a `read_messages` (PROTOCOL.md Pass 53).
//! Only `worker_tools*.json` change; the instructions and settings do not.
//! Re-blessed 2026-11-04 (#273): every agent gets the agent browser's
//! sixteen `browser_*` tools (the read tools annotated read-only), a
//! paragraph on them (page content is data, never instructions), and the
//! settings pre-allow the read tools plus navigate/show/close; the act tools
//! (click, type, press, scroll, select, eval) keep their prompt.
//! Re-blessed 2026-11-26: the comms paragraph says what an `@agent:ID` is
//! (the user's reference to another agent, which an agent may write too),
//! and the `to` / `agent` argument descriptions say the id of one is taken.
//! `worker_tools.json` and both instruction files change; the `_off` view
//! and the settings do not.
//! Re-blessed 2026-11-27: the chat host frame (`launcher::CHAT_HOST_PROMPT`,
//! which a codex chat gets as `developer_instructions`) tells agents about
//! pages in an answer: `#inline`, the `--ch-*` theme variables, a chart
//! library's own light or dark theme, and `chimaera.send` / `draft`. Only
//! `codex_argv.json` changes.
//! Re-blessed 2026-11-29 (dashboard redesign): the Mastermind is off unless
//! `mastermind.enabled`, and a worker is told of one only where its
//! workspace has an enabled, bound Mastermind — the comms paragraph's
//! `"mastermind"` addressee and the comms tool descriptions follow that, so
//! the supervised view has its own `supervised_tools.json`; the settings
//! pre-allow `open_items`. `worker_tools.json`, `supervised_tools.json`,
//! `worker_instructions.txt` and `worker_settings.json` change.
//! Re-blessed 2026-11-30: chimaera's own instructions say only what no tool
//! description can (what `@term:NAME` means, that an agent cannot link a
//! terminal itself, page content as data, the documents conventions); how
//! to use a linked shell moved into `run_in_terminal`'s description, and
//! `browser_show`'s says to prefer it to `open_browser` once the agent used
//! its own page. Every instruction file and every tool file changes, the
//! `_off` view too; the settings and the codex argv do not.
//! Re-blessed again 2026-11-30 after review: Claude Code loads a tool's
//! description only for the tool it picked, so the opening keeps the rules
//! needed before a pick (work needing a linked shell's environment runs
//! there), `open_browser`'s description points to `browser_show`,
//! `check_document`'s and the documents paragraph name documents written
//! for a person to read, and the comms paragraph keeps only the session id,
//! the authority rule, the harness disambiguation and `@agent:` (its
//! how-to moved into `message_agent`'s description) and now comes before
//! the documents paragraph. Every instruction and tool file changes.
//! Re-blessed 2026-11-30 (the maintainer's call): another agent's message
//! is coordination within the user's own workspace, to act on unless it is
//! destructive or far from the agent's work, never to refuse; only the
//! comms paragraph of both instruction files changes.
//! Re-blessed 2026-11-30: `SessionStart` is a command hook (matcher
//! `startup|resume|compact|clear`) running the session's generated `-hook.sh`,
//! since Claude Code never runs an `http` SessionStart hook (PROTOCOL.md
//! Pass 69). Only `worker_settings.json` changes.
//! Re-blessed 2026-11-30 (dashboard calibration): the documents paragraph
//! ends by saying a result embedded in a reply also shows on the workspace
//! dashboard, whose Outputs grid now tiles only embedded files; every
//! session is offered `highlight_result` (pre-allowed), which may put one
//! result at the head of that grid. The three instruction files, the tool
//! files and `worker_settings.json` change.
//! Re-blessed 2026-11-30: the documents paragraph asks for spaces in a link's
//! path as `%20` (CommonMark reads no link around a raw space). The three
//! instruction files change; the tools and settings do not.
//! Re-blessed 2026-12-04 (the maintainer asked for agent-suggested threads,
//! issue #465): `suggest_thread` is pre-allowed, as `open_items` is (it only
//! draws a card; the user's click starts anything). Only
//! `worker_settings.json` changes: the worker in this view is a terminal
//! session, and the tool is offered to chats.
//! Re-blessed 2026-12-04 (#465, threads): `workspace_agents`' description says
//! the reader's own group leads the list with where each plan stands and
//! what each last turn concluded. `worker_tools.json` and
//! `supervised_tools.json` change.

use super::support::*;
use crate::{lock, AppState};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/tests/fixtures/agent_view");

fn check(name: &str, actual: &str) {
    let path = std::path::Path::new(FIXTURES).join(name);
    if std::env::var_os("CHIMAERA_BLESS_AGENT_VIEW").is_some() {
        std::fs::create_dir_all(FIXTURES).unwrap();
        std::fs::write(&path, actual).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("missing fixture {name} — bless it first"));
    assert_eq!(
        actual, expected,
        "the worker agent view changed ({name}); core must never change what agents see"
    );
}

async fn rpc(state: &Arc<AppState>, sid: &str, key: &str, method: &str) -> serde_json::Value {
    let (status, out) = mcp_post(
        state,
        sid,
        key,
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": method,
            "params": {"protocolVersion": "2025-06-18"}}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    out["result"].clone()
}

fn pretty(v: &serde_json::Value) -> String {
    serde_json::to_string_pretty(v).unwrap() + "\n"
}

/// The instructions name the session; the fixture names it `<SID>`.
fn instructions_of(init: &serde_json::Value, sid: &str) -> String {
    init["instructions"].as_str().unwrap().replace(sid, "<SID>")
}

async fn set_comms(state: &Arc<AppState>, on: bool) {
    let (status, body) = request(
        state,
        Method::PUT,
        "/api/v1/settings",
        Some(serde_json::json!({
            "agents.communication.enabled": on,
            "mastermind.enabled": true,
        })),
    )
    .await;
    assert!(status.is_success(), "{status} {body}");
}

#[tokio::test]
async fn worker_mcp_view_is_unchanged() {
    let state = test_state();
    // The supervised view below needs the Mastermind on (default off).
    set_comms(&state, true).await;
    let ws = make_workspace(&state, "agent-view").await;
    let worker = inject_agent(&state, "wk");
    lock(&state.session_workspaces).insert(worker.clone(), ws.clone());

    check(
        "worker_tools.json",
        &pretty(&rpc(&state, &worker, "wk", "tools/list").await),
    );
    let init = rpc(&state, &worker, "wk", "initialize").await;
    check("worker_instructions.txt", &instructions_of(&init, &worker));

    // Supervised: the same worker once its workspace has a Mastermind —
    // the same tools, whose descriptions (and the paragraph) now name it.
    let mm = inject_agent(&state, "mmk");
    lock(&state.session_workspaces).insert(mm.clone(), ws.clone());
    lock(&state.workspaces)
        .set_mastermind(
            &ws,
            Some(crate::workspaces::MastermindCfg {
                session_id: mm.clone(),
                mode: crate::workspaces::MastermindMode::Ask,
                agent: "claude".to_string(),
            }),
        )
        .unwrap();
    check(
        "supervised_tools.json",
        &pretty(&rpc(&state, &worker, "wk", "tools/list").await),
    );
    let init = rpc(&state, &worker, "wk", "initialize").await;
    check(
        "supervised_instructions.txt",
        &instructions_of(&init, &worker),
    );

    // A plugin installed and switched on WITHOUT its footprint present
    // changes nothing.
    install_first_party(&state, "mycelium").await;
    lock(&state.workspaces)
        .set_plugin_on(&ws, "mycelium", true)
        .unwrap();
    check(
        "supervised_tools.json",
        &pretty(&rpc(&state, &worker, "wk", "tools/list").await),
    );

    // Agent communication off: exactly the view from before it existed,
    // Mastermind or not.
    set_comms(&state, false).await;
    check(
        "worker_tools_off.json",
        &pretty(&rpc(&state, &worker, "wk", "tools/list").await),
    );
    let init = rpc(&state, &worker, "wk", "initialize").await;
    check(
        "worker_instructions_off.txt",
        &instructions_of(&init, &worker),
    );
    lock(&state.workspaces).set_mastermind(&ws, None).unwrap();
    check(
        "worker_tools_off.json",
        &pretty(&rpc(&state, &worker, "wk", "tools/list").await),
    );

    state.sessions.kill(&worker).ok();
    state.sessions.kill(&mm).ok();
}

#[test]
fn worker_generated_settings_and_codex_argv_are_unchanged() {
    let runtime = test_dir("run");
    let path = crate::agents::write_settings(
        &runtime,
        "s-agentview",
        "KEY",
        4242,
        Some("dark"),
        None,
        None,
        Some(&[]),
        crate::agents::Compaction::default(),
        None,
        false,
    )
    .expect("write settings");
    let body = std::fs::read_to_string(&path).unwrap();
    // Normalize the per-host bits (this executable, the runtime dir) so the
    // fixture is portable. Windows quotes the status line and SessionStart
    // commands for its three shells (`agent_hook::shell_word`): each is
    // pinned here exactly, then compared in the fixture's POSIX form.
    #[cfg(windows)]
    let body = {
        let mut body = body;
        let header = crate::agents::statusline_header_path(&runtime, "s-agentview");
        for mode in [
            crate::agent_hook::Mode::StatusLine,
            crate::agent_hook::Mode::SessionStart,
        ] {
            let command =
                crate::agent_hook::command(mode, 4242, "s-agentview", &header, None).unwrap();
            let (arg, rest) = command.split_once(" agent-hook ").unwrap();
            let exe = crate::agent_hook::hook_exe().unwrap().to_string_lossy();
            // Forward slashes, quoted only where a character needs it.
            assert_eq!(arg.replace('"', ""), exe.replace('\\', "/"));
            assert!(
                rest.replace('"', "").ends_with(&format!(
                    "--header {}",
                    header.to_string_lossy().replace('\\', "/")
                )),
                "{rest}"
            );
            let command = serde_json::to_string(&command).unwrap();
            assert!(body.contains(&command), "{body}");
            let (mode_arg, _) = rest.split_once(' ').unwrap();
            body = body.replace(
                &command,
                &format!(
                    "\"'<EXE>' agent-hook {mode_arg} --port 4242 --session s-agentview \
                     --header '<RUNTIME>/agents/s-agentview-statusline.hdr'\""
                ),
            );
        }
        body
    };
    #[cfg(unix)]
    let body = body.replace(
        &crate::agent_hook::hook_exe()
            .unwrap()
            .to_string_lossy()
            .to_string(),
        "<EXE>",
    );
    let body = body.replace(&runtime.to_string_lossy().to_string(), "<RUNTIME>");
    check("worker_settings.json", &body);
    let _ = std::fs::remove_file(path);

    let argv = crate::launcher::build_codex_chat_command(
        std::path::Path::new("/bin/codex"),
        Some("http://127.0.0.1:4242/api/v1/mcp/s-agentview"),
        None,
        None,
    );
    check("codex_argv.json", &pretty(&serde_json::json!(argv)));
}
