use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::json;

use crate::session_view::sessions_json;
use crate::AppState;

#[derive(Deserialize)]
pub(crate) struct SessionQuery {
    #[serde(default)]
    for_update: bool,
}

/// GET /api/v1/sessions. Only the update probe may omit idle, restorable
/// chats. Older daemons ignore the flag and count all live sessions.
pub(crate) async fn list_sessions(
    State(state): State<Arc<AppState>>,
    Query(query): Query<SessionQuery>,
) -> Response {
    // Mid-restore the roster is a lie — and this endpoint feeds the remote
    // update decision, where an undercount reads as "safe to replace the
    // daemon" and would kill the very sessions being resurrected.
    state.wait_restored().await;
    let rows = sessions_json(&state);
    if query.for_update {
        // Work the roster does not show: a plugin job, an agent install or
        // update (a launch's background one included), a sign-in.
        if state.plugin_platform.jobs.blocks_update()
            || crate::agent_setup::blocks_update(&state)
            || crate::agent_auth::blocks_update(&state)
        {
            return StatusCode::CONFLICT.into_response();
        }
        if idle_for_update(&state, &rows).await {
            return Json(json!([])).into_response();
        }
    }
    Json(rows).into_response()
}

/// Check the whole host, keeping the full roster for a manual restart
/// warning if any session is busy. A prompt can still have background jobs.
async fn idle_for_update(state: &Arc<AppState>, rows: &[serde_json::Value]) -> bool {
    if !crate::lock(&state.settings).restore_sessions() {
        return false;
    }
    let mut roots = std::collections::HashSet::new();
    #[cfg(unix)]
    let mut shells = std::collections::HashSet::new();
    for row in rows {
        if row["alive"] == false {
            continue;
        }
        let Some(id) = row["id"].as_str() else {
            return false;
        };
        if row["alive"] != true || !row["workspace_id"].is_string() {
            return false;
        }
        if row["ui"] == "chat" {
            match crate::chat::sleep::can_sleep(state, id).await {
                Ok(false) if state.chat.is_asleep(id) => continue,
                Ok(true) => {
                    let Some(pid) = state.chat.process_group(id) else {
                        return false;
                    };
                    roots.insert(pid);
                }
                _ => return false,
            }
        } else if row["kind"] == "shell" && row["phase"] == "ready" && row["exec_stage"].is_null() {
            let Some(pid) = row["pid"].as_u64().and_then(|p| u32::try_from(p).ok()) else {
                return false;
            };
            if state.sessions.foreground_pid(id) != i32::try_from(pid).ok() {
                return false;
            }
            #[cfg(unix)]
            shells.insert(pid);
            roots.insert(pid);
        } else {
            return false;
        }
    }
    if roots.is_empty() {
        return true;
    }
    // A command may already have returned after starting a watcher. Check
    // children, process groups and each shell's session, which also holds
    // a job its subshell left reparented to init (`(job &)`).
    #[cfg(unix)]
    {
        // The session column is procps's. macOS's ps has none (its `sess`
        // is a kernel pointer), and asking for one fails the whole table,
        // which would hold every update there: off Linux the session rule
        // is left out and the child and group rules decide alone.
        #[cfg(target_os = "linux")]
        const COLUMNS: &[&str] = &["pid=", "ppid=", "pgid=", "sid="];
        #[cfg(not(target_os = "linux"))]
        const COLUMNS: &[&str] = &["pid=", "ppid=", "pgid="];
        if let Some(table) = crate::compute::process_table(COLUMNS).await {
            return tokio::task::spawn_blocking(move || {
                #[cfg(not(target_os = "linux"))]
                let table = without_sessions(&table);
                can_restart_roots(&table, &roots, &shells, independent_job)
            })
            .await
            .unwrap_or(false);
        }
    }
    false
}

/// A `pid ppid pgid` table as [`can_restart_roots`] reads one, every row in
/// session 0: no shell leads it, so the session rule finds nothing. A row
/// that was malformed stays malformed.
#[cfg(any(all(unix, not(target_os = "linux")), test))]
fn without_sessions(table: &str) -> String {
    table.lines().map(|row| format!("{row} 0\n")).collect()
}

/// Whether nothing but `roots` runs of the work they started, from a
/// `pid ppid pgid sid` table. Nothing may share a root's group. `shells` are
/// the roots that lead their terminal's session (the pty's `setsid`); a
/// shell's work is its children and every other process in its session,
/// wherever it was reparented (`(job &)` leaves one under init). Each such
/// process blocks unless `independent` vets it with its parent from the
/// table (at most 16 in all), it is nobody's parent or group leader, and a
/// direct child is a single process in its own group (a pipeline or worker
/// tree needs the user's decision). A chat agent is a group leader in the
/// daemon's own session: any child of one blocks.
#[cfg(any(unix, test))]
fn can_restart_roots(
    table: &str,
    roots: &std::collections::HashSet<u32>,
    shells: &std::collections::HashSet<u32>,
    independent: impl Fn(u32, u32) -> bool,
) -> bool {
    let mut seen = std::collections::HashSet::new();
    let mut jobs = Vec::new();
    let mut parents_and_groups = std::collections::HashSet::new();
    for line in table.lines() {
        let mut fields = line.split_whitespace().map(str::parse::<u32>);
        let (Some(Ok(pid)), Some(Ok(parent)), Some(Ok(group)), Some(Ok(session))) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return false;
        };
        if fields.next().is_some() || (pid != group && roots.contains(&group)) {
            return false;
        }
        parents_and_groups.insert(parent);
        if group != pid {
            parents_and_groups.insert(group);
        }
        let child = roots.contains(&parent);
        if child || (pid != session && shells.contains(&session)) {
            // Bound the /proc work.
            if (child && (!shells.contains(&parent) || pid != group)) || jobs.len() >= 16 {
                return false;
            }
            jobs.push((pid, parent));
        }
        if roots.contains(&pid) {
            seen.insert(pid);
        }
    }
    seen == *roots
        && jobs
            .into_iter()
            .all(|(pid, parent)| !parents_and_groups.contains(&pid) && independent(pid, parent))
}

// The shell has already returned to its prompt. GNU nohup typically execs
// the job, so its name says nothing about whether it still needs the PTY.
#[cfg(target_os = "linux")]
fn independent_job(pid: u32, parent: u32) -> bool {
    use std::fs;
    use std::path::Path;

    fn probe(pid: u32, parent: u32) -> Option<bool> {
        let dir = std::path::PathBuf::from(format!("/proc/{pid}"));
        let status = fs::read_to_string(dir.join("status")).ok()?;
        let field = |name: &str| {
            status
                .lines()
                .find_map(|line| line.strip_prefix(name))
                .map(str::trim)
        };
        // SIGHUP is bit zero of SigIgn. A stopped job may need interactive
        // input later, even when its standard streams currently look safe.
        if field("PPid:")?.parse::<u32>().ok()? != parent
            || u64::from_str_radix(field("SigIgn:")?, 16).ok()? & 1 == 0
            || !matches!(field("State:")?.bytes().next()?, b'R' | b'S')
        {
            return Some(false);
        }
        let mut stdio = [false; 3];
        for (i, fd) in fs::read_dir(dir.join("fd")).ok()?.enumerate() {
            if i >= 32 {
                return None;
            }
            let fd = fd.ok()?;
            let n = fd.file_name().to_str()?.parse::<usize>().ok()?;
            // Check every descriptor, including saved copies of a terminal.
            // Pipes and sockets can depend on the shell or another process.
            if fs::read_link(fd.path()).ok()? != Path::new("/dev/null")
                && !fs::metadata(fd.path()).ok()?.is_file()
            {
                return Some(false);
            }
            if let Some(open) = stdio.get_mut(n) {
                *open = true;
            }
        }
        Some(stdio == [true; 3])
    }

    probe(pid, parent).unwrap_or(false)
}

#[cfg(all(unix, not(target_os = "linux")))]
fn independent_job(_pid: u32, _parent: u32) -> bool {
    false
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn a_linux_job_needs_both_hangup_protection_and_independent_io() {
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let parent = std::process::id();
    for (script, output, expected) in [
        ("trap '' HUP; exec sleep 15", Stdio::null(), true),
        ("trap '' HUP; exec sleep 15", Stdio::piped(), false),
        (
            "trap '' HUP; exec sleep 15 3>&1 >/dev/null",
            Stdio::piped(),
            false,
        ),
        ("trap - HUP; exec sleep 15", Stdio::null(), false),
    ] {
        // The test runner can pass extra pipes through exec. Give the fixture
        // exactly the descriptors the case specifies, as a fresh PTY would.
        let setup = r#"for path in /proc/$$/fd/*; do
            fd=${path##*/}
            if (( fd > 2 )); then exec {fd}>&-; fi
        done
        "#;
        let mut child = chimaera_core::proc::command("/bin/bash")
            .arg("-c")
            .arg(format!("{setup}{script}"))
            .stdin(Stdio::null())
            .stdout(output)
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        let deadline = Instant::now() + Duration::from_secs(5);
        // Wait for sleep to finish loading and close transient descriptors.
        let stat = format!("/proc/{pid}/stat");
        let ready = loop {
            if std::fs::read_to_string(&stat).is_ok_and(|s| s.contains(" (sleep) S ")) {
                break true;
            }
            if Instant::now() >= deadline {
                break false;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let actual = independent_job(pid, parent);
        let wrong_parent = independent_job(pid, 0);
        let _ = child.kill();
        child.wait().unwrap();
        assert!(ready);
        assert!(!wrong_parent);
        assert_eq!(actual, expected, "{script}");
    }
}

#[test]
fn a_prompt_is_not_proof_that_its_jobs_finished() {
    // 8 and 12 are shells, each leading its terminal's session; 5 is the
    // daemon's session.
    let roots = std::collections::HashSet::from([8, 12]);
    let shells = roots.clone();
    let roots_are_alone = |table: &str| can_restart_roots(table, &roots, &shells, |_, _| false);
    let idle = "8 1 8 8\n12 1 12 12\n";
    assert!(roots_are_alone(idle));
    for other in ["13 8 13 8", "14 1 12 12", "bad row"] {
        assert!(!roots_are_alone(&format!("{idle}{other}")));
    }
    assert!(!roots_are_alone("8 1 8 8"));
    assert!(!roots_are_alone("8\n12\n"));
    // The old three-column shape and a row with a field too many fail too.
    assert!(!roots_are_alone("8 1 8\n12 1 12\n"));
    assert!(!roots_are_alone(&format!("{idle}30 1 30 30 7")));
    let allowed = |extra: &str| {
        can_restart_roots(&format!("{idle}{extra}"), &roots, &shells, |pid, parent| {
            (pid, parent) == (13, 8)
        })
    };
    assert!(allowed("13 8 13 8"));
    for jobs in [
        "13 8 8 8",
        "13 12 13 12",
        "13 8 13 8\n14 8 14 8",
        "14 13 14 8\n13 8 13 8",
        "13 8 13 8\n14 1 13 8",
    ] {
        assert!(!allowed(jobs));
    }
    // A process in another session is someone else's: a `setsid` job, the
    // daemon, another login.
    assert!(allowed("30 1 30 30\n31 30 30 30\n5 1 5 5"));
    assert!(allowed("13 8 13 8\n30 1 30 30"));
}

/// Where ps has no session column the child and group rules still hold, and
/// a reparented job is not seen.
#[test]
fn a_table_without_sessions_keeps_the_child_and_group_rules() {
    let roots = std::collections::HashSet::from([8, 12]);
    let shells = roots.clone();
    let check = |table: &str, vetted: &[(u32, u32)]| {
        can_restart_roots(&without_sessions(table), &roots, &shells, |pid, parent| {
            vetted.contains(&(pid, parent))
        })
    };
    let idle = "8 1 8\n12 1 12\n";
    assert!(check(idle, &[]));
    assert!(!check(&format!("{idle}13 8 13"), &[]));
    assert!(check(&format!("{idle}13 8 13"), &[(13, 8)]));
    assert!(!check(&format!("{idle}14 1 12"), &[]));
    assert!(
        check(&format!("{idle}20 1 20"), &[]),
        "reparented: not seen"
    );
    assert!(!check(&format!("{idle}bad row"), &[]));
    assert!(!check("8 1 8 8\n12 1 12 12\n", &[]), "a fourth column");
}

/// A job a subshell left at a prompt, `(job &)`: the subshell is gone, the
/// job was reparented to init and is still in the shell's session. It holds
/// the host exactly when the same test a direct child gets fails.
#[test]
fn a_reparented_job_in_a_shells_session_is_vetted_like_a_child() {
    let roots = std::collections::HashSet::from([8, 12]);
    let shells = roots.clone();
    let idle = "8 1 8 8\n12 1 12 12\n";
    let check = |extra: &str, vetted: &[(u32, u32)]| {
        can_restart_roots(&format!("{idle}{extra}"), &roots, &shells, |pid, parent| {
            vetted.contains(&(pid, parent))
        })
    };
    // `(nohup job > out.log 2>&1 &)`: in the dead subshell's group, or its
    // own; its parent is init or a subreaper, as the table says.
    for (row, job) in [
        ("20 1 19 8", (20, 1)),
        ("20 1 20 8", (20, 1)),
        ("21 77 21 12", (21, 77)),
    ] {
        assert!(check(row, &[job]), "{row}");
        // `(job > /dev/tty &)` fails the test: busy.
        assert!(!check(row, &[]), "{row}");
    }
    // With a vetted direct child too; each is vetted on its own.
    assert!(check("13 8 13 8\n20 1 19 8", &[(13, 8), (20, 1)]));
    assert!(!check("13 8 13 8\n20 1 19 8", &[(13, 8)]));
    // A vetted process that something else runs under is not alone.
    assert!(!check("20 1 20 8\n22 20 22 8", &[(20, 1), (22, 20)]));
    // Another session's process is never asked about.
    assert!(check("30 1 30 30", &[]));
    // Sixteen vetted jobs at most, then the check fails closed.
    let many = |n: u32| {
        (0..n)
            .map(|i| format!("{} 1 {} 8\n", 100 + i, 100 + i))
            .collect::<String>()
    };
    let all = |_: u32, _: u32| true;
    assert!(can_restart_roots(
        &format!("{idle}{}", many(16)),
        &roots,
        &shells,
        all
    ));
    assert!(!can_restart_roots(
        &format!("{idle}{}", many(17)),
        &roots,
        &shells,
        all
    ));
}

/// A chat agent leads its own group in the daemon's session, not a session
/// of its own: the daemon and that session's other processes never hold
/// it, and any child of it does, however independent.
#[test]
fn a_chat_root_is_held_by_its_children_and_group_only() {
    let roots = std::collections::HashSet::from([8, 40]);
    let shells = std::collections::HashSet::from([8]);
    let check = |extra: &str| {
        can_restart_roots(
            &format!("8 1 8 8\n5 1 5 5\n40 5 40 5\n{extra}"),
            &roots,
            &shells,
            |_, _| true,
        )
    };
    assert!(check(""));
    assert!(check("41 1 41 5"));
    assert!(!check("41 40 41 5"));
    assert!(!check("41 1 40 5"));
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SessionKind {
    #[default]
    Shell,
    Agent,
}

#[derive(Deserialize)]
pub(crate) struct CreateSession {
    workspace_id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    kind: SessionKind,
    /// Which agent CLI a kind "agent" session runs; "claude" when omitted.
    #[serde(default)]
    agent: Option<String>,
    /// Model id passed as `--model <id>` (curated list per agent from
    /// GET /api/v1/agents); the agent's own default when omitted.
    #[serde(default)]
    model: Option<String>,
    /// Native conversation handle to resume (Claude session id / Codex thread
    /// id / Antigravity conversation id), from Recents or the Claude
    /// transcript catalog.
    #[serde(default)]
    resume: Option<String>,
    /// A display title to seed a resumed conversation with — the recents row's
    /// title, carried across the fresh session id an "open recent" mints. Seeds
    /// the soft `ai_title` (a later `generate_session_title` can still refine
    /// it), unlike `name`, which pins `custom_title`. Bounded server-side.
    #[serde(default)]
    title_hint: Option<String>,
    /// Initial PTY size, clamped to sane bounds. The UI passes the focused
    /// pane's fitted size so TUIs never boot at a wrong size (claude's boot
    /// banner rendered at 80x24 then reflowed was a real observed artifact).
    #[serde(default)]
    cols: Option<u16>,
    #[serde(default)]
    rows: Option<u16>,
    /// The client's current color scheme ("light"|"dark", from
    /// prefers-color-scheme at spawn). Drives `CHIMAERA_THEME` in the
    /// session env and the per-CLI theme injection; defaults to dark.
    #[serde(default)]
    theme: Option<String>,
    /// Which surface an agent session runs behind: "term" (default — the
    /// real TUI in a PTY) or "chat" (the structured stream-json driver).
    /// Old clients never send it and keep getting terminals.
    #[serde(default)]
    ui: Option<String>,
    /// Launch-scope environment prelude: opaque shell text run once before
    /// this session's shell/agent, after the host + workspace preludes (see
    /// `environment`). Old clients never send it; nothing changes shape.
    #[serde(default)]
    prelude: Option<String>,
    /// A program to run in the terminal in place of the user's shell (kind
    /// "shell" only): spawned as given, its first word found on the
    /// daemon's PATH. No shell integration and no launch-scope prelude
    /// (nothing would source one), so never together with `prelude`; on
    /// Windows the Environment prelude's variables are still laid over the
    /// program, as over every session there. The session ends when
    /// the program does, and a daemon restart brings it back as a shell. Old
    /// clients never send it.
    #[serde(default)]
    argv: Option<Vec<String>>,
    /// Where the session starts, when not the workspace root: a folder
    /// inside the workspace or one of its repository's worktrees (validated —
    /// never an arbitrary path). Old clients never send it.
    #[serde(default)]
    cwd: Option<String>,
    /// Start this agent in a NEW Chimaera-managed worktree of its own (a
    /// fresh `chimaera/<agent>-<hex>` branch off the workspace repository's
    /// HEAD; see `git::create_session_worktree`). Agents only, never with
    /// `resume` or `cwd`. Old clients never send it.
    #[serde(default)]
    worktree: bool,
    /// Start this agent as a THREAD of the live agent session with this id
    /// (same workspace): the rail nests it under that session. Without a
    /// `cwd`, `worktree` or `resume` of its own it starts in the parent's
    /// folder, and without a `model`, on the parent's (same agent only).
    /// Agents only. Old clients never send it.
    #[serde(default)]
    parent: Option<String>,
    /// The first message, sent as the user's once the chat is up (a thread
    /// started from a suggestion card or the composer). Chats only, and
    /// never with `resume`.
    prompt: Option<String>,
    /// The id of the thread suggestion this start answers, in the chat of
    /// `parent`, or of `suggested_by` when the user starts it as a session
    /// of its own. That card is marked started with the new session.
    suggestion: Option<String>,
    /// With `suggestion` and no `parent`: the live chat (same workspace)
    /// whose card this start answers. The new session is not nested.
    suggested_by: Option<String>,
    /// With `parent`: start the thread context-linked. Its first message
    /// opens with the daemon's bounded look at where the conversation it is
    /// started from stands (`thread_context`), ahead of `prompt` when there
    /// is one. Chats only, never with `resume`. Nothing is asked of the
    /// parent.
    #[serde(default)]
    context: bool,
}

/// What a new thread takes from the session it is started from.
struct ThreadParent {
    lineage: crate::agent_state::Lineage,
    kind: crate::agents::AgentKind,
    /// Where the parent runs: a chat's recipe folder, else a terminal
    /// agent's spawn folder.
    cwd: Option<std::path::PathBuf>,
    /// A chat parent's current model.
    model: Option<String>,
}

/// The live agent session `parent` in `workspace_id`, as a new thread sees
/// it. `None` when it is not an agent running in that workspace. Each lock
/// is taken and dropped by itself.
fn thread_parent(state: &AppState, workspace_id: &str, parent: &str) -> Option<ThreadParent> {
    let lineage = crate::agents::thread_lineage(state, workspace_id, parent)?;
    let (kind, spawn_cwd) = {
        let agents = crate::lock(&state.agents);
        let record = agents.get(parent)?;
        (record.kind, record.spawn_cwd.clone())
    };
    let cwd = crate::lock(&state.chat_recipes)
        .get(parent)
        .map(|r| r.workspace_root.clone())
        .or(spawn_cwd);
    let model = state.chat.get(parent).and_then(|c| c.model);
    Some(ThreadParent {
        lineage,
        kind,
        cwd,
        model,
    })
}

/// Whether `argv` may be spawned as a session's program: a named program,
/// no NUL (it would cut the word short), and no more text than a prelude.
fn program_argv_ok(argv: &[String]) -> Result<(), &'static str> {
    if argv.first().is_none_or(|program| program.trim().is_empty()) {
        return Err("argv names no program");
    }
    if argv.iter().any(|word| word.contains('\0')) {
        return Err("argv contains a NUL byte");
    }
    if argv.iter().map(|word| word.len() + 1).sum::<usize>() > crate::environment::MAX_SCOPE_BYTES {
        return Err("argv is too long");
    }
    Ok(())
}

/// POST /api/v1/sessions — spawn a shell (kind "shell", the default) or an
/// agent TUI (kind "agent") at the workspace root. Claude agents get the
/// injected hook settings (and `--model`/`--resume` when given); codex and
/// gemini spawn their TUIs as plain PTY sessions — hook-driven attention
/// state stays claude-only until their integrations land. Validation lives
/// here; the spawn itself is `spawn::spawn_session`, shared with boot
/// resurrection.
pub(crate) async fn create_session(
    State(state): State<Arc<AppState>>,
    Json(mut body): Json<CreateSession>,
) -> Response {
    // Touch doubles as the lookup: activity in a workspace is what "recently
    // used" means on the home screen.
    let Some(workspace) = crate::lock(&state.workspaces).touch(&body.workspace_id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": format!("unknown workspace {}", body.workspace_id)})),
        )
            .into_response();
    };

    let bad_request =
        |msg: String| (StatusCode::BAD_REQUEST, Json(json!({"error": msg}))).into_response();

    // The client's scheme at spawn; dark when it does not say. Owned (not a
    // borrow of `body`) so the chat path can move `body` while still naming it.
    let theme_owned: String = match body.theme.as_deref() {
        None => "dark".to_string(),
        Some(t @ ("light" | "dark")) => t.to_string(),
        Some(other) => {
            return bad_request(format!("invalid theme {other:?} (expected light or dark)"));
        }
    };

    // Launch-scope prelude: opaque shell text by design, so only size and
    // NUL are policed (the same caps the stored scopes get on PUT).
    if let Some(p) = &body.prelude {
        if p.len() > crate::environment::MAX_SCOPE_BYTES {
            return bad_request(format!(
                "prelude exceeds {} bytes",
                crate::environment::MAX_SCOPE_BYTES
            ));
        }
        if p.contains('\0') {
            return bad_request("prelude text contains a NUL byte".to_string());
        }
    }

    if let Some(argv) = &body.argv {
        if let Err(msg) = program_argv_ok(argv) {
            return bad_request(msg.to_string());
        }
        if body.kind != SessionKind::Shell || body.ui.as_deref() == Some("chat") {
            return bad_request("argv requires kind \"shell\"".to_string());
        }
        if body
            .prelude
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty())
        {
            return bad_request("argv cannot be combined with prelude".to_string());
        }
    }
    // A thread of a live agent session. Refused when that session is gone:
    // the rail offers it only on a running row, so this is a row that ended
    // under the click.
    let thread = match body.parent.as_deref() {
        None => None,
        Some(_) if body.kind != SessionKind::Agent => {
            return bad_request("parent requires kind \"agent\"".to_string());
        }
        Some(parent) => match thread_parent(&state, &workspace.id, parent) {
            Some(thread) => Some(thread),
            None => {
                return (
                    StatusCode::CONFLICT,
                    Json(json!({"error": "that agent is no longer running in this workspace"})),
                )
                    .into_response();
            }
        },
    };
    // A first message needs a chat to say it in, and a fresh conversation.
    let prompt = body
        .prompt
        .take()
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty());
    if let Some(p) = &prompt {
        if body.kind != SessionKind::Agent || body.ui.as_deref() != Some("chat") {
            return bad_request("prompt requires an agent chat (ui \"chat\")".to_string());
        }
        if body.resume.is_some() {
            return bad_request("prompt cannot be combined with resume".to_string());
        }
        if p.len() > chimaera_agent::model::THREAD_SUGGESTION_PROMPT_MAX || p.contains('\0') {
            return bad_request(format!(
                "prompt exceeds {} bytes or holds a NUL byte",
                chimaera_agent::model::THREAD_SUGGESTION_PROMPT_MAX
            ));
        }
    }
    if body.context {
        if thread.is_none() {
            return bad_request("context requires a parent".to_string());
        }
        if body.ui.as_deref() != Some("chat") {
            return bad_request("context requires an agent chat (ui \"chat\")".to_string());
        }
        if body.resume.is_some() {
            return bad_request("context cannot be combined with resume".to_string());
        }
    }
    let context_of = body.context.then(|| body.parent.clone()).flatten();
    let suggestion = body
        .suggestion
        .take()
        .filter(|s| crate::agent_state::is_lineage_id(s));
    // The chat holding the card: the parent, or the one a session of its
    // own names. Only a session of this workspace is ever written to.
    let proposed_by_parent = suggestion.is_some() && body.parent.is_some();
    let suggested_by = suggestion.as_ref().and(body.parent.clone()).or_else(|| {
        let by = body.suggested_by.take()?;
        suggestion.as_ref()?;
        let here = crate::lock(&state.session_workspaces)
            .get(&by)
            .is_some_and(|ws| *ws == body.workspace_id);
        here.then_some(by)
    });
    let same_agent = thread.as_ref().is_some_and(|t| {
        crate::agents::AgentKind::parse(body.agent.as_deref().unwrap_or("claude")) == Some(t.kind)
    });
    if body.model.is_none() && body.resume.is_none() && same_agent {
        body.model = thread.as_ref().and_then(|t| t.model.clone());
    }

    // A requested starting folder must sit inside the workspace or one of
    // its worktrees; resolved (canonical) before either surface spawns.
    let mut start_cwd = match body.cwd.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
        None => None,
        Some(raw) => match crate::git::allowed_session_cwd(&state, &workspace, raw).await {
            Ok(path) if path == workspace.root => None,
            Ok(path) => Some(path),
            Err(msg) => return bad_request(msg),
        },
    };
    // A thread with no folder of its own works where its parent does. A
    // parent folder that no longer passes (a worktree removed under it)
    // leaves the thread at the root rather than refusing it.
    let names_folder = body.cwd.as_deref().is_some_and(|c| !c.trim().is_empty());
    if !names_folder && !body.worktree && body.resume.is_none() {
        if let Some(dir) = thread.as_ref().and_then(|t| t.cwd.as_ref()) {
            let raw = dir.to_string_lossy().into_owned();
            start_cwd = crate::git::allowed_session_cwd(&state, &workspace, &raw)
                .await
                .ok()
                .filter(|path| *path != workspace.root);
        }
    }

    // A new agent in a worktree of its own. Its branch and folder are settled
    // here, before either surface spawns. A terminal waits for the checkout;
    // a chat opens at once and its process starts once the files are there
    // (`AppState::worktree_setups`): the checkout grows with the repository,
    // and a click that shows nothing for seconds reads as a click that
    // didn't take.
    let mut made: Option<crate::git::Created> = None;
    let mut setup: Option<WorktreeSetup> = None;
    if body.worktree {
        if body.kind != SessionKind::Agent {
            return bad_request("worktree requires kind \"agent\"".to_string());
        }
        if body.resume.is_some() || body.cwd.is_some() {
            return bad_request("worktree cannot be combined with resume or cwd".to_string());
        }
        let name = body.agent.as_deref().unwrap_or("claude");
        let Some(kind) = crate::agents::AgentKind::parse(name) else {
            return bad_request(format!("unknown agent {name:?}"));
        };
        // Refuse before the worktree exists: a missing agent must not leave
        // an empty worktree and branch behind.
        if let Err(msg) = crate::launcher::detect(&state, kind, false).await.path {
            return (StatusCode::CONFLICT, Json(json!({"error": msg}))).into_response();
        }
        let plan = match crate::git::plan_session_worktree(&state, &workspace, kind.as_str()).await
        {
            Ok(plan) => plan,
            Err((status, msg)) => return (status, Json(json!({"error": msg}))).into_response(),
        };
        start_cwd = Some(plan.path.clone());
        if body.ui.as_deref() == Some("chat") {
            setup = Some(WorktreeSetup::hold(&state, plan));
        } else {
            match plan.check_out(&state).await {
                Ok(created) => {
                    tracing::info!(workspace = %workspace.id, branch = %created.branch,
                        path = %created.path.display(), "new agent session worktree");
                    made = Some(created);
                }
                Err((status, msg)) => return (status, Json(json!({"error": msg}))).into_response(),
            }
        }
    }

    // Everything past this point can fail; a worktree made for this spawn
    // must not outlive a spawn that never happened (it is new, clean and
    // empty, so the fenced removal takes it, branch included). One still to
    // be checked out simply never is.
    // A chat that gets a first message is given its id here, so the message
    // can follow the spawn.
    let preset_id = setup.as_ref().map(|s| s.id.clone()).or_else(|| {
        (prompt.is_some() || context_of.is_some()).then(crate::agents::fresh_session_id)
    });
    // A context-linked thread: the look at its parent is taken now, before
    // the spawn, so it shows the conversation as the user left it. A parent
    // with nothing to show yet starts the thread as a plain one.
    let lead = match &context_of {
        None => None,
        Some(parent) => crate::mcp::session_digest(&state, parent, crate::thread_context::ITEMS)
            .await
            .map(|digest| {
                let name = crate::session_view::display_name_now(&state, parent)
                    .unwrap_or_else(|| parent.clone());
                crate::thread_context::message(
                    &name,
                    parent,
                    &digest,
                    crate::comms::enabled(&state),
                    prompt.as_deref(),
                )
            }),
    };
    let first = match (lead, prompt) {
        (Some(lead), _) => Some((lead, Some(chimaera_agent::model::ORIGIN_THREAD))),
        // The user's own first message (no origin: it reads as typed).
        (None, Some(prompt)) => Some((prompt, None)),
        (None, None) => None,
    }
    .zip(preset_id.clone());
    let response = spawn_requested(
        &state,
        body,
        workspace.clone(),
        theme_owned,
        start_cwd,
        preset_id,
        thread.map(|t| crate::agent_state::Lineage {
            // Started from the parent agent's own suggestion card.
            proposed: proposed_by_parent,
            ..t.lineage
        }),
    )
    .await;
    if !response.status().is_success() {
        if let Some(created) = made {
            crate::git::discard_session_worktree(&state, &workspace, &created).await;
        }
        if let Some(setup) = setup {
            crate::lock(&state.worktree_setups).remove(&setup.id);
        }
        return response;
    }
    if let Some(setup) = setup {
        tokio::spawn(setup.finish(Arc::clone(&state), workspace));
    }
    if let Some(((text, origin), id)) = first {
        // A chat still waiting on its worktree keeps it until it starts.
        let send = chimaera_agent::model::AgentCommand::Send {
            blocks: vec![chimaera_agent::model::ContentBlock::Text { text }],
        };
        if let Err(err) = state.chat.command_as(&id, send, origin).await {
            tracing::warn!(session = %id, %err, "a new thread's first message was not sent");
        }
        if let (Some(suggestion), Some(parent)) = (suggestion, suggested_by) {
            // The card in the parent's chat now shows the thread. A fresh
            // conversation's origin is its own id.
            let started = chimaera_agent::model::AgentEvent::thread_suggestion(
                &suggestion,
                "",
                "",
                None,
                None,
                None,
                Some(&id),
                None,
            );
            if let Err(err) = state.chat.annotate(&parent, started) {
                tracing::warn!(session = %parent, %err, "a started thread's card was not updated");
            }
        }
    }
    response
}

/// A chat's own worktree, planned but not yet checked out: the chat's id,
/// minted ahead so its driver finds the gate at spawn, and the sender that
/// opens it.
struct WorktreeSetup {
    id: String,
    plan: crate::git::PlannedWorktree,
    ready: tokio::sync::watch::Sender<Option<Result<(), String>>>,
}

impl WorktreeSetup {
    fn hold(state: &AppState, plan: crate::git::PlannedWorktree) -> Self {
        let id = crate::agents::fresh_session_id();
        let (ready, gate) = tokio::sync::watch::channel(None);
        crate::lock(&state.worktree_setups).insert(
            id.clone(),
            crate::state::WorktreeSetupGate {
                gate: chimaera_agent::driver::StartGate {
                    waiting: "Setting up worktree…".to_string(),
                    ready: gate,
                },
                mirrors: plan.source().to_path_buf(),
            },
        );
        Self { id, plan, ready }
    }

    /// The slow half, after the chat has opened: check the worktree out,
    /// then let the chat's process start there, or end its startup with
    /// git's words. A chat closed while it waited never used the worktree
    /// (nothing holds the gate any more), so the worktree goes again.
    async fn finish(self, state: Arc<AppState>, workspace: crate::workspaces::Workspace) {
        let Self { id, plan, ready } = self;
        let checked_out = plan.check_out(&state).await;
        crate::lock(&state.worktree_setups).remove(&id);
        match checked_out {
            Ok(created) => {
                tracing::info!(workspace = %workspace.id, branch = %created.branch,
                    path = %created.path.display(), "new agent session worktree");
                if ready.send(Some(Ok(()))).is_err() {
                    crate::git::discard_session_worktree(&state, &workspace, &created).await;
                    return;
                }
                // The tracker may already have looked while the folder was
                // no repository yet.
                state.git.sessions.recheck(&id);
                state.changes.notify_waiters();
            }
            Err((_, msg)) => {
                tracing::warn!(workspace = %workspace.id, %msg,
                    "a chat's worktree could not be checked out");
                let _ = ready.send(Some(Err(format!(
                    "Couldn't set up this chat's worktree: {msg}"
                ))));
            }
        }
    }
}

/// The rest of `create_session` once the workspace, theme, prelude and
/// starting folder are settled: resume placement, then the chat or TUI
/// spawn. Split out so the caller can undo a worktree it made for a spawn
/// that failed here, on whichever path.
async fn spawn_requested(
    state: &Arc<AppState>,
    body: CreateSession,
    workspace: crate::workspaces::Workspace,
    theme_owned: String,
    start_cwd: Option<std::path::PathBuf>,
    preset_id: Option<String>,
    thread: Option<crate::agent_state::Lineage>,
) -> Response {
    let bad_request =
        |msg: String| (StatusCode::BAD_REQUEST, Json(json!({"error": msg}))).into_response();
    let theme: &str = &theme_owned;

    // A reopened conversation comes back where it was among threads: under
    // its own origin, so its threads find it again, and under its parent.
    // A `parent` named by this request wins over the remembered one.
    let remembered = body
        .resume
        .as_deref()
        .filter(|r| !r.is_empty())
        .and_then(|id| crate::lock(&state.recents).lineage_of(&workspace.id, id))
        .unwrap_or_default();
    let lineage = match thread {
        Some(thread) => crate::agent_state::Lineage {
            origin: remembered.origin,
            parent: thread.parent,
            rank: None,
            proposed: thread.proposed,
        },
        None => {
            let mut lineage = remembered;
            // One level, as for a new thread: a parent that has itself
            // become a thread since (the user nested it while this one was
            // ended) hands this one to its own parent.
            let parent = lineage.parent.as_ref().and_then(|origin| {
                crate::agents::running_origins(state, &workspace.id).remove(origin)
            });
            if let Some(resolved) =
                parent.and_then(|sid| crate::agents::thread_lineage(state, &workspace.id, &sid))
            {
                lineage.parent = resolved.parent;
            }
            lineage
        }
    };

    // Reopening a conversation that ran in a worktree (its Recents row
    // remembers where) resumes it there while that folder still exists and
    // still belongs to the workspace; otherwise at the root.
    let resume_cwd = match body.resume.as_deref().filter(|_| start_cwd.is_none()) {
        Some(id) => {
            let remembered = crate::lock(&state.recents).cwd_of(&workspace.id, id);
            match remembered {
                Some(dir) => {
                    let raw = chimaera_core::paths::wire_path(&dir);
                    crate::git::allowed_session_cwd(state, &workspace, &raw)
                        .await
                        .ok()
                        .filter(|p| *p != workspace.root)
                }
                None => None,
            }
        }
        None => None,
    };

    // Resuming an archived conversation brings it back: it is live again,
    // and once it ends it belongs in Recents like any other.
    if let Some(resume) = body.resume.as_deref().filter(|r| !r.is_empty()) {
        crate::recents_archive::forget_resumed(state, &workspace.id, resume).await;
    }

    // Structured chat surface: an agent driven over stream-json/app-server,
    // not a PTY. It is resolved and spawned here (returning early); the TUI
    // path — shells and terminal agents — flows through spawn::spawn_session
    // below, shared with boot resurrection.
    let chat_ui = match body.ui.as_deref() {
        None | Some("term") => false,
        Some("chat") => {
            if body.kind != SessionKind::Agent {
                return bad_request("ui \"chat\" requires kind \"agent\"".to_string());
            }
            true
        }
        Some(other) => {
            return bad_request(format!("invalid ui {other:?} (expected chat or term)"));
        }
    };
    if chat_ui {
        return spawn_chat_ui(
            state, body, workspace, theme, start_cwd, resume_cwd, preset_id, lineage,
        )
        .await;
    }

    let kind = match body.kind {
        SessionKind::Shell => match body.argv {
            Some(argv) => crate::spawn::SpawnKind::Program(argv),
            None => crate::spawn::SpawnKind::Shell,
        },
        SessionKind::Agent => {
            let agent_kind = match &body.agent {
                None => crate::agents::AgentKind::Claude,
                Some(name) => match crate::agents::AgentKind::parse(name) {
                    Some(kind) => kind,
                    None => {
                        // Derived, not hand-written: the catalog moves.
                        let known: Vec<&str> = crate::agents::AgentKind::ALL
                            .iter()
                            .map(|k| k.as_str())
                            .collect();
                        return bad_request(format!(
                            "unknown agent {name:?} (expected one of {})",
                            known.join(", ")
                        ));
                    }
                },
            };
            if body.resume.is_some() && !agent_kind.terminal_resume() {
                return bad_request(format!(
                    "resume is not supported for {} sessions",
                    agent_kind.as_str()
                ));
            }
            // Argv cannot shell-inject, but flag-shaped or control-byte values
            // have no business in --model/--resume.
            for (field, value, valid) in [
                (
                    "model",
                    &body.model,
                    crate::launcher::safe_model_arg as fn(&str) -> bool,
                ),
                ("resume", &body.resume, crate::launcher::safe_arg),
            ] {
                if let Some(value) = value {
                    if !valid(value) {
                        return bad_request(format!("invalid {field} {value:?}"));
                    }
                }
            }
            crate::spawn::SpawnKind::Agent {
                kind: agent_kind,
                model: body.model,
                resume: body.resume,
            }
        }
    };

    let spec = crate::spawn::SpawnSpec {
        shell: None,
        workspace,
        id: None,
        name: body.name,
        cwd: start_cwd.or(resume_cwd),
        cols: body.cols,
        rows: body.rows,
        theme: theme.to_string(),
        title_hint: body
            .title_hint
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(crate::agents::truncate_prompt),
        prelude: body.prelude.filter(|p| !p.trim().is_empty()),
        kind,
        started_by: crate::history::StartedBy::You,
        lineage,
    };
    match crate::spawn::spawn_session(state, spec).await {
        Ok(session) => Json(session).into_response(),
        Err(crate::spawn::SpawnFailure::AgentUnavailable(msg)) => {
            (StatusCode::CONFLICT, Json(json!({"error": msg}))).into_response()
        }
        Err(crate::spawn::SpawnFailure::Internal(err)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": err.to_string()})),
        )
            .into_response(),
    }
}

/// Spawn an agent on the structured chat surface (claude stream-json / codex
/// app-server), returning the same JSON `GET /sessions` lists it with. Same
/// identity plumbing as `spawn::spawn_session`'s agent arm (id, hook key,
/// settings/mcp files, AgentRecord, workspace mapping, watcher), but the
/// process is a driver owned by the chat manager, not a PTY. The caller has
/// already validated that this is an agent session with `ui:"chat"`.
#[allow(clippy::too_many_arguments)] // one per settled spawn input
async fn spawn_chat_ui(
    state: &Arc<AppState>,
    body: CreateSession,
    workspace: crate::workspaces::Workspace,
    theme: &str,
    start_cwd: Option<std::path::PathBuf>,
    resume_cwd: Option<std::path::PathBuf>,
    preset_id: Option<String>,
    lineage: crate::agent_state::Lineage,
) -> Response {
    let bad_request =
        |msg: String| (StatusCode::BAD_REQUEST, Json(json!({"error": msg}))).into_response();
    let internal = |err: anyhow::Error| {
        tracing::error!(%err, "failed to spawn chat session");
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": err.to_string()})),
        )
            .into_response()
    };

    let agent_kind = match &body.agent {
        None => crate::agents::AgentKind::Claude,
        Some(name) => match crate::agents::AgentKind::parse(name) {
            Some(kind) => kind,
            None => {
                let known: Vec<&str> = crate::agents::AgentKind::ALL
                    .iter()
                    .map(|k| k.as_str())
                    .collect();
                return bad_request(format!(
                    "unknown agent {name:?} (expected one of {})",
                    known.join(", ")
                ));
            }
        },
    };
    // Only chat-capable agents (claude stream-json / codex app-server) reach
    // the chat surface. Both support resume here — claude via its transcript
    // store, codex in-protocol (thread/resume) — so no separate resume guard
    // is needed past this point (gemini et al. are refused outright).
    if !agent_kind.chat_capable() {
        return bad_request(format!(
            "chat view not yet available for {}",
            agent_kind.as_str()
        ));
    }
    for (field, value, valid) in [
        (
            "model",
            &body.model,
            crate::launcher::safe_model_arg as fn(&str) -> bool,
        ),
        ("resume", &body.resume, crate::launcher::safe_arg),
    ] {
        if let Some(value) = value {
            if !valid(value) {
                return bad_request(format!("invalid {field} {value:?}"));
            }
        }
    }

    // No resume: the shared fresh-spawn plumbing (also the mastermind PUT's
    // and the Mastermind spawn_agent tool's path). Everything below this
    // point is the resume story: journal seeding + the TUI fallback.
    if body.resume.is_none() {
        return match crate::chat::spawn_fresh_chat_at(
            state,
            workspace,
            crate::chat::FreshChat {
                id: preset_id,
                kind: agent_kind,
                model: body.model,
                name: body.name,
                title_hint: body.title_hint,
                theme: theme.to_string(),
                prelude: body.prelude.filter(|p| !p.trim().is_empty()),
                mastermind: None,
                fork: None,
                started_by: crate::history::StartedBy::You,
                lineage,
            },
            start_cwd,
        )
        .await
        {
            Ok(row) => Json(row).into_response(),
            Err(crate::chat::ChatSpawnFailure::AgentUnavailable(msg)) => {
                (StatusCode::CONFLICT, Json(json!({"error": msg}))).into_response()
            }
            Err(crate::chat::ChatSpawnFailure::Internal(err)) => internal(err),
        };
    }

    // A resumed chat reopens where its conversation lives (claude files
    // transcripts by folder); a different starting folder would lose it.
    if start_cwd.is_some() {
        return bad_request("cwd cannot be combined with resume for a chat".to_string());
    }
    let id = crate::agents::fresh_session_id();
    // Take the path AND its probed version from one detection so the chat
    // driver's version notice reflects the binary it actually spawns.
    let detection = crate::launcher::detect(state, agent_kind, false).await;
    let agent_version = detection.version.clone();
    let bin = match detection.path {
        Ok(path) => path,
        Err(msg) => return (StatusCode::CONFLICT, Json(json!({"error": msg}))).into_response(),
    };
    let key = crate::agents::fresh_agent_key();
    // Hook injection + theme (claude-only), unless the user's settings pick a
    // theme themselves. A resumed recent is never a Mastermind (masterminds
    // never retire into recents), so no mastermind gating here.
    let (settings, mcp_config) = if agent_kind == crate::agents::AgentKind::Claude {
        let compaction = crate::chat::claude_compaction(state, body.resume.as_deref());
        match crate::agents::write_claude_launch_files(
            state,
            &id,
            &key,
            &workspace.id,
            &workspace.root,
            theme,
            None,
            compaction,
            crate::agents::chimaera_mcp_enabled(state, agent_kind).await,
        )
        .await
        {
            Ok((settings, mcp)) => (Some(settings), mcp),
            Err(err) => {
                crate::agents::remove_session_files_later(state.runtime_dir_later(), &id);
                return internal(err);
            }
        }
    } else {
        (None, None)
    };

    let mut record = crate::agents::AgentRecord::new(key, agent_kind);
    record.resumed_from = body.resume.clone();
    record.lineage = lineage;
    // A name supplied at creation pins the row (customTitle authority), the
    // same as the TUI path's SpawnOpts.name — otherwise it is silently dropped
    // for chat sessions.
    if let Some(name) = body
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        record.custom_title = Some(name.to_string());
    }
    // A resumed recent carries its rail title so the restored conversation is
    // not a bare "claude" until a new turn regenerates one. Seed the soft
    // ai_title (a later `generate_session_title` still refines it) unless the
    // caller also pinned a name above, which outranks it.
    if record.custom_title.is_none() {
        if let Some(hint) = body
            .title_hint
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            record.ai_title = Some(crate::agents::truncate_prompt(hint));
        }
    }
    crate::lock(&state.agents).insert(id.clone(), record.clone());
    crate::lock(&state.session_workspaces).insert(id.clone(), workspace.id.clone());
    let recipe = crate::chat::ChatRecipe {
        // Where the conversation last ran (a worktree that still exists),
        // else the root — claude resumes by id from either.
        workspace_root: resume_cwd.unwrap_or_else(|| workspace.root.clone()),
        workspace_id: workspace.id.clone(),
        kind: agent_kind,
        bin,
        version: agent_version,
        settings,
        mcp_config,
        model: body.model.clone(),
        resume: body.resume.clone(),
        fork_at: None,
        rollback_turns: None,
        revert_before_turn: None,
        remote_control: crate::chat::RemoteControlAtStart::Setting,
        carry_ultracode: false,
        carried: Default::default(),
        theme: theme.to_string(),
        prelude: body.prelude.clone().filter(|p| !p.trim().is_empty()),
        // A resumed recent is never the Mastermind: retiring one clears the
        // binding and skips Recents, so there is no binding to resolve here.
        mastermind: None,
        portable_context: None,
        // A fresh session id resuming an old conversation — "now" is correct.
        created_at_ms: None,
        auto_compact: None,
        mode_override: None,
    };

    // A resumed recent replays no history over the wire — seed the new journal
    // now (copy a prior chimaera journal, or reconstruct claude's own transcript)
    // so the chat can replay it. If a CLAUDE recent has nothing we can put in the
    // chat surface (transcript gone / unreadable / too old), open it in the
    // TERMINAL instead of a blank chat — claude's own TUI renders the resumed
    // conversation natively. codex resumes in-protocol, so it always chats.
    let seeded =
        tokio::task::block_in_place(|| crate::chat::seed_resumed_journal(state, &id, &recipe));
    if agent_kind == crate::agents::AgentKind::Claude && recipe.resume.is_some() && !seeded {
        tracing::info!(%id, "resumed claude chat history could not be loaded");
        crate::lock(&state.agents).remove(&id);
        crate::lock(&state.session_workspaces).remove(&id);
        // Discard the chat-only scaffolding (the temp settings/mcp for the id we drop).
        for path in [recipe.settings.as_deref(), recipe.mcp_config.as_deref()]
            .into_iter()
            .flatten()
        {
            let _ = std::fs::remove_file(path);
        }
        return (StatusCode::CONFLICT, Json(json!({"error":
            "This conversation's chat history could not be loaded. Its terminal conversation is still available; reopen it in terminal."
        }))).into_response();
    }

    match crate::chat::spawn_chat_session(state, id.clone(), recipe, None).await {
        Ok(info) => {
            crate::agents::spawn_agent_watch(
                state.clone(),
                id.clone(),
                crate::history::StartedBy::You,
            );
            state.changes.notify_waiters();
            // The spawn judged the record (`shares_conversations`).
            let record = crate::lock(&state.agents)
                .get(&id)
                .cloned()
                .unwrap_or(record);
            Json(crate::chat::chat_session_json(
                &info,
                Some(workspace.id),
                Some(&record),
                false,
            ))
            .into_response()
        }
        Err(err) => {
            crate::lock(&state.agents).remove(&id);
            crate::lock(&state.session_workspaces).remove(&id);
            internal(err)
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct CloseSuggestion {
    state: String,
}

/// POST /api/v1/sessions/{id}/thread-suggestions/{suggestion} {state} —
/// settle a thread suggestion of the chat `id` without starting it:
/// `dismissed` (the user closed its card) or `here` (they asked for the
/// work in the conversation itself). Journaled, so every window and a
/// reopened chat show the same card.
pub(crate) async fn close_thread_suggestion(
    State(state): State<Arc<AppState>>,
    Path((id, suggestion)): Path<(String, String)>,
    Json(body): Json<CloseSuggestion>,
) -> Response {
    let fail =
        |status: StatusCode, msg: &str| (status, Json(json!({"error": msg}))).into_response();
    if !matches!(body.state.as_str(), "dismissed" | "here") {
        return fail(
            StatusCode::BAD_REQUEST,
            "state is \"dismissed\" or \"here\"",
        );
    }
    if !crate::agent_state::is_lineage_id(&suggestion) {
        return fail(StatusCode::BAD_REQUEST, "not a suggestion id");
    }
    if state.chat.get(&id).is_none() {
        return fail(StatusCode::NOT_FOUND, "no such chat");
    }
    let closed = chimaera_agent::model::AgentEvent::thread_suggestion(
        &suggestion,
        "",
        "",
        None,
        None,
        None,
        None,
        Some(&body.state),
    );
    match state.chat.annotate(&id, closed) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => fail(StatusCode::CONFLICT, "that chat is not running"),
    }
}

#[derive(Deserialize)]
pub(crate) struct RenameSession {
    /// Pin this display name.
    name: Option<String>,
    /// Move the agent's rail row (see [`MoveSession`]). One or the other.
    #[serde(rename = "move")]
    place: Option<MoveSession>,
}

/// Where a rail row is dropped: under the session `parent` (null: a row of
/// its own; absent: the parent it has, so a reorder never changes whose
/// thread it is) and just above the session `before` among the workspace's
/// agents (absent or null: after the last).
#[derive(Deserialize)]
pub(crate) struct MoveSession {
    #[serde(default, deserialize_with = "present")]
    parent: Option<Option<String>>,
    before: Option<String>,
}

/// A field that was sent, null included (`Some(None)`), apart from one left
/// out (`None`, through `#[serde(default)]`).
fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// PATCH /api/v1/sessions/{id} — pin a user-chosen display name. Works for
/// EVERY session kind (shells, codex, gemini, agy — not just claude, whose
/// own /rename happens to flow through OSC titles); the pin outranks every
/// derived name on every surface. With `move` instead, it places an agent's
/// rail row: under another agent or on its own, and where among the rest
/// (`agents::move_session`).
pub(crate) async fn rename_session(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<RenameSession>,
) -> Response {
    if let Some(place) = &body.place {
        use crate::agents::{MoveError, Place};
        let parent = match &place.parent {
            None => Place::Keep,
            Some(parent) => match parent.as_deref().filter(|p| !p.is_empty()) {
                Some(pid) => Place::Under(pid),
                None => Place::Own,
            },
        };
        return match crate::agents::move_session(
            &state,
            &id,
            parent,
            place.before.as_deref().filter(|b| !b.is_empty()),
        ) {
            Ok(()) => StatusCode::NO_CONTENT.into_response(),
            Err(MoveError::Unknown) => (
                StatusCode::NOT_FOUND,
                Json(json!({"error": format!("unknown agent session {id}")})),
            )
                .into_response(),
            Err(MoveError::Refused(why)) => {
                (StatusCode::CONFLICT, Json(json!({"error": why}))).into_response()
            }
        };
    }
    let name = body.name.as_deref().unwrap_or_default().trim();
    if name.is_empty() || name.len() > 200 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "name must be 1-200 characters"})),
        )
            .into_response();
    }
    // Chat sessions have no PTY row, so the pin lives on the AgentRecord —
    // `customTitle` outranks every derived name (same field claude's own
    // /rename writes). This is what makes `/rename` and the rail's inline
    // rename work for chat sessions, codex included (it has no in-agent
    // rename at all).
    if state.chat.get(&id).is_some() {
        let mut agents = crate::lock(&state.agents);
        return match agents.get_mut(&id) {
            Some(record) => {
                record.custom_title = Some(name.to_string());
                drop(agents);
                state.changes.notify_waiters();
                StatusCode::NO_CONTENT.into_response()
            }
            None => (
                StatusCode::NOT_FOUND,
                Json(json!({"error": format!("unknown session {id}")})),
            )
                .into_response(),
        };
    }
    match state.sessions.rename(&id, name.to_string()) {
        Ok(()) => {
            state.changes.notify_waiters();
            StatusCode::NO_CONTENT.into_response()
        }
        Err(err) => (
            StatusCode::NOT_FOUND,
            Json(json!({"error": err.to_string()})),
        )
            .into_response(),
    }
}

/// DELETE /api/v1/sessions/{id}
pub(crate) async fn delete_session(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    // Chat sessions: ask the driver to stop (the exit path retires the
    // record). A driver already dead (kept visible after a protocol error)
    // or asleep is removed and retired directly.
    if let Some(info) = state.chat.get(&id) {
        if info.has_process() {
            state.chat.kill(&id);
        } else {
            crate::chat::close_without_process(&state, &info);
        }
        state.changes.notify_waiters();
        return StatusCode::NO_CONTENT.into_response();
    }
    match state.sessions.kill(&id) {
        Ok(()) => {
            // Shells never pass through `recents::retire` (that hook is
            // agent-only), so their uploads (and prelude file) are pruned
            // here.
            crate::upload::prune_session_uploads(&state, &id);
            crate::environment::remove_prelude_file(&state.runtime_dir(), &id);
            state.changes.notify_waiters();
            StatusCode::NO_CONTENT.into_response()
        }
        Err(err) => (
            StatusCode::NOT_FOUND,
            Json(json!({"error": err.to_string()})),
        )
            .into_response(),
    }
}
