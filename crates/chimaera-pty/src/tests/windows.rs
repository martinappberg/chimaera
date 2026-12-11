//! Real ConPTY sessions on Windows: Windows PowerShell 5.1 (always in
//! System32) and cmd.exe. Each test drives a shell that has no client
//! attached until the test chooses to attach, the state the daemon spawns
//! every session in.

use std::time::Duration;

use alacritty_terminal::index::Point;
use bytes::Bytes;

use super::{
    opts, replay_snapshot, visible_cells, visible_text, wait_for_event, wait_gone, CellSnap,
};
use crate::{ExecMode, ExecOptions, SessionEvent, SessionManager, ShellPhase};

/// Windows PowerShell takes 8-16 s to reach its first prompt in the test
/// VM, more with several starting at once.
const TIMEOUT: Duration = Duration::from_secs(90);

fn powershell() -> Option<Vec<String>> {
    Some(vec![
        "powershell.exe".to_string(),
        "-NoLogo".to_string(),
        "-NoProfile".to_string(),
    ])
}

/// Poll the server-side screen (no attachment, so no live receiver) until
/// it shows `needle`.
async fn wait_screen(mgr: &SessionManager, id: &str, needle: &str) -> String {
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    loop {
        let text = mgr.screen_text(id, 200).expect("session vanished");
        if text.contains(needle) {
            return text;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("timed out waiting for {needle:?} on screen; screen: {text:?}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn type_line(mgr: &SessionManager, id: &str, line: &str) {
    mgr.session(id)
        .expect("session vanished")
        .input()
        .send(Bytes::from(format!("{line}\r")))
        .await
        .expect("input send failed");
}

async fn wait_phase(mgr: &SessionManager, id: &str, phase: ShellPhase) {
    let marks = mgr.marks(id).expect("session vanished");
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while marks.phase() != phase {
        if tokio::time::Instant::now() >= deadline {
            panic!(
                "timed out waiting for phase {phase:?}; screen: {:?}",
                mgr.screen_text(id, 50)
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn exec_opts(command: &str) -> ExecOptions {
    ExecOptions {
        command: command.to_string(),
        queue_timeout: Duration::from_secs(15),
        timeout: Duration::from_secs(90),
        allow_sentinel_over_running: false,
        stage: None,
    }
}

/// ConPTY asks for the cursor position at startup and draws nothing until
/// answered. With no client attached the headless terminal must answer, or
/// the prompt never appears. Then the shell takes input, follows a resize,
/// and a snapshot rebuilds the live grid.
#[tokio::test]
async fn headless_powershell_prompts_runs_resizes_and_snapshots() {
    let mgr = SessionManager::new();
    let info = mgr.spawn(opts(powershell())).expect("spawn failed");

    wait_screen(&mgr, &info.id, "PS ").await;
    // $(6*7) keeps the typed line distinct from its output.
    type_line(&mgr, &info.id, "echo chimaera-$(6*7)").await;
    wait_screen(&mgr, &info.id, "chimaera-42").await;

    let mut att = mgr.attach(&info.id).expect("attach failed");
    mgr.resize(&info.id, 100, 30).expect("resize failed");
    match wait_for_event(&mut att.events, |e| {
        matches!(e, SessionEvent::Resized { .. })
    })
    .await
    {
        SessionEvent::Resized { cols, rows } => assert_eq!((cols, rows), (100, 30)),
        other => panic!("unexpected event: {other:?}"),
    }
    drop(att);
    type_line(
        &mgr,
        &info.id,
        "echo \"size=$([Console]::WindowWidth)x$([Console]::WindowHeight)\"",
    )
    .await;
    wait_screen(&mgr, &info.id, "size=100x30").await;
    let info = mgr.get(&info.id).expect("session present");
    assert_eq!((info.cols, info.rows), (100, 30));

    // Snapshot round-trip once the shell is idle: ConPTY repaints, so the
    // grid is compared after the output settles.
    let session = mgr.session(&info.id).expect("session present");
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    loop {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let att = mgr.attach(&info.id).expect("attach failed");
        let (live, cursor): (Vec<Vec<CellSnap>>, Point) =
            session.with_term(|t| (visible_cells(t), t.grid().cursor.point));
        let replayed = replay_snapshot(&att.snapshot, info.cols, info.rows);
        if visible_cells(&replayed) == live && replayed.grid().cursor.point == cursor {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "snapshot replay never matched the live grid"
        );
    }

    mgr.kill(&info.id).expect("kill failed");
    wait_gone(&mgr, &info.id).await;
}

/// Killing a session ends the shell's whole process tree, not just the
/// shell: a ping started from it dies too.
#[tokio::test]
async fn kill_ends_the_process_tree() {
    let mgr = SessionManager::new();
    let info = mgr.spawn(opts(powershell())).expect("spawn failed");
    wait_screen(&mgr, &info.id, "PS ").await;
    type_line(
        &mgr,
        &info.id,
        "$p = Start-Process ping -ArgumentList '-n','30','127.0.0.1' -NoNewWindow -PassThru; \"ping-pid=$($p.Id);\"",
    )
    .await;
    // The typed line also shows `ping-pid=$(`; only the output has digits.
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    let pid: u32 = loop {
        let screen = mgr.screen_text(&info.id, 200).expect("session vanished");
        if let Some(pid) = screen
            .split("ping-pid=")
            .skip(1)
            .find_map(|rest| rest.split(';').next()?.trim().parse().ok())
        {
            break pid;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no ping pid on screen: {screen:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let _reap = Reap(vec![pid]);
    assert!(chimaera_core::proc::pid_alive(pid), "ping not running");

    mgr.kill(&info.id).expect("kill failed");
    wait_gone(&mgr, &info.id).await;
    assert!(
        ends_within(pid, HANGUP_END).await,
        "ping {pid} outlived its session"
    );
}

/// A program that prints and exits at once still leaves what it printed in
/// the session's last words: the console may draw the output after the
/// program is gone, and the snapshot waits a console's grace for it.
#[tokio::test]
async fn fast_death_leaves_readable_last_words() {
    let mgr = SessionManager::new();
    let info = mgr
        .spawn(opts(Some(vec![
            "cmd.exe".to_string(),
            "/d".to_string(),
            "/c".to_string(),
            "echo doomed& exit 3".to_string(),
        ])))
        .expect("spawn failed");

    wait_gone(&mgr, &info.id).await;

    let words = mgr.last_words(&info.id).expect("last words remembered");
    assert!(!words.info.alive);
    assert_eq!(words.info.exit_status, Some(3));
    let term = replay_snapshot(&words.snapshot, words.info.cols, words.info.rows);
    let text = visible_text(&term).join("\n");
    assert!(
        text.contains("doomed"),
        "final screen missing output: {text:?}"
    );
}

/// Set on the copy of this test binary that runs [`ctrl_c_helper`].
const CTRL_C_HELPER_ENV: &str = "CHIMAERA_TEST_PTY_CTRL_C_HELPER";
/// What [`ctrl_c_helper`] prints once the interrupted shell took a line.
const CTRL_C_DONE: &str = "ctrl-c-helper: interrupted";

/// A typed Ctrl+C interrupts the running program even when the daemon
/// ignores Ctrl+C, as one started in its own process group does: the
/// attribute is inherited, and a session must not hand it to its shell.
/// The daemon is a copy of this test binary ([`ctrl_c_helper`]) that
/// ignores Ctrl+C right before its one spawn. In this process the attribute
/// would be shared with the other tests' spawns on parallel threads, any of
/// which takes it back and could let this pass with the fix gone, and it
/// would stay set for every later spawn.
#[tokio::test]
async fn ctrl_c_interrupts_a_program_when_the_daemon_ignores_it() {
    let exe = std::env::current_exe().expect("test binary");
    let output = tokio::task::spawn_blocking(move || {
        std::process::Command::new(exe)
            .args([
                "--exact",
                "tests::windows::ctrl_c_helper",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CTRL_C_HELPER_ENV, "1")
            .stdin(std::process::Stdio::null())
            .output()
    })
    .await
    .expect("run the helper")
    .expect("start the helper");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains(CTRL_C_DONE),
        "the helper ran nothing: {stdout}"
    );
}

/// The daemon [`ctrl_c_interrupts_a_program_when_the_daemon_ignores_it`]
/// starts; a no-op unless [`CTRL_C_HELPER_ENV`] is set.
#[tokio::test]
#[ignore = "a fixture ctrl_c_interrupts_a_program_when_the_daemon_ignores_it starts"]
async fn ctrl_c_helper() {
    use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
    if std::env::var_os(CTRL_C_HELPER_ENV).is_none() {
        return;
    }
    // SAFETY: a null handler registers nothing; TRUE only sets this
    // process's ignore-Ctrl+C attribute, as CREATE_NEW_PROCESS_GROUP does.
    assert_ne!(unsafe { SetConsoleCtrlHandler(None, 1) }, 0);

    let (mgr, id) = mgr_spawn(opts(powershell()));
    wait_screen(&mgr, &id, "PS ").await;
    type_line(&mgr, &id, "ping -t 127.0.0.1").await;
    // Only ping's replies carry TTL=, in every display language.
    wait_screen(&mgr, &id, "TTL=").await;
    mgr.session(&id)
        .expect("session vanished")
        .input()
        .send(Bytes::from_static(b"\x03"))
        .await
        .expect("input send failed");
    // The prompt is back once ping stops; until then every line it prints
    // is a reply. Type only then: a Ctrl+C flushes the console's pending input.
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    loop {
        let screen = mgr.screen_text(&id, 200).expect("session vanished");
        if screen.trim_end().ends_with('>') {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "ping ignored the Ctrl+C; screen: {screen:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    type_line(&mgr, &id, "echo after-$(2*21)").await;
    wait_screen(&mgr, &id, "after-42").await;

    mgr.kill(&id).expect("kill failed");
    wait_gone(&mgr, &id).await;
    // libtest may already have written `test … ... ` on this line.
    println!("\n{CTRL_C_DONE}");
}

/// Set on the copy of this test binary that runs [`env_helper`].
const ENV_HELPER_ENV: &str = "CHIMAERA_TEST_PTY_ENV_HELPER";
/// A variable only the helper daemon's own environment holds.
const DAEMON_ONLY_ENV: &str = "CHIMAERA_TEST_PTY_DAEMON_ONLY";
/// What [`env_helper`] prints once its terminal's environment was checked.
const ENV_DONE: &str = "env-helper: checked";

/// A terminal's environment is the daemon's, not the registry's laid over
/// it: `PROCESSOR_IDENTIFIER`, which Windows keeps in
/// `HKLM\…\Session Manager\Environment`, taken out of the daemon's
/// environment does not come back in its terminal, and a variable only the
/// daemon holds is there. The daemon is a copy of this test binary
/// ([`env_helper`]) started without the variable, so nothing in the
/// registry or this process's environment is changed.
#[tokio::test]
async fn a_terminal_gets_the_daemons_environment_not_the_registrys() {
    let exe = std::env::current_exe().expect("test binary");
    let output = tokio::task::spawn_blocking(move || {
        std::process::Command::new(exe)
            .args([
                "--exact",
                "tests::windows::env_helper",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(ENV_HELPER_ENV, "1")
            .env(DAEMON_ONLY_ENV, "daemon-value")
            .env_remove("PROCESSOR_IDENTIFIER")
            .stdin(std::process::Stdio::null())
            .output()
    })
    .await
    .expect("run the helper")
    .expect("start the helper");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains(ENV_DONE),
        "the helper ran nothing: {stdout}"
    );
}

/// The daemon [`a_terminal_gets_the_daemons_environment_not_the_registrys`]
/// starts; a no-op unless [`ENV_HELPER_ENV`] is set.
#[tokio::test]
#[ignore = "a fixture a_terminal_gets_the_daemons_environment_not_the_registrys starts"]
async fn env_helper() {
    if std::env::var_os(ENV_HELPER_ENV).is_none() {
        return;
    }
    assert!(std::env::var_os("PROCESSOR_IDENTIFIER").is_none());
    let (mgr, id) = mgr_spawn(opts(Some(vec![
        "cmd.exe".to_string(),
        "/d".to_string(),
        "/c".to_string(),
        format!("echo id=[%PROCESSOR_IDENTIFIER%] own=[%{DAEMON_ONLY_ENV}%]"),
    ])));
    wait_gone(&mgr, &id).await;
    let words = mgr.last_words(&id).expect("last words remembered");
    let term = replay_snapshot(&words.snapshot, words.info.cols, words.info.rows);
    // cmd.exe leaves an undefined `%NAME%` as typed.
    let text = visible_text(&term).join("\n");
    assert!(
        text.contains("id=[%PROCESSOR_IDENTIFIER%]"),
        "the registry's value reached the terminal: {text:?}"
    );
    assert!(
        text.contains("own=[daemon-value]"),
        "the daemon's variable is missing: {text:?}"
    );
    // libtest may already have written `test … ... ` on this line.
    println!("\n{ENV_DONE}");
}

/// The PowerShell integration's marks survive ConPTY: the prompt reads as
/// ready, a typed command lands in the journal with its command line and
/// native exit code, and an agent exec runs in integrated mode.
#[tokio::test]
async fn powershell_integration_marks_reach_the_journal() {
    let base = chimaera_core::test_support::temp_path(format!(
        "chimaera-pty-psint-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&base).unwrap();
    let launch =
        chimaera_core::shellint::shell_launch_for("powershell.exe", &base).expect("shell launch");
    let mut o = opts(Some(launch.argv));
    o.env = launch.env;
    let info = mgr_spawn(o);
    let (mgr, id) = (&info.0, info.1.as_str());

    wait_phase(mgr, id, ShellPhase::Ready).await;
    type_line(mgr, id, "cmd /c exit 3").await;
    let marks = mgr.marks(id).expect("marks");
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    let record = loop {
        if let Some(r) = marks.journal(10).into_iter().find(|r| !r.running) {
            break r;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no finished record; screen: {:?}",
            mgr.screen_text(id, 50)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(record.command.as_deref(), Some("cmd /c exit 3"));
    assert_eq!(record.exit_code, Some(3));
    let cwd = record.cwd.expect("OSC 7 cwd");
    assert!(
        cwd.as_bytes().get(1) == Some(&b':') && !cwd.contains('\\'),
        "cwd not in wire form: {cwd}"
    );

    // A program stopped by Ctrl+C exits with STATUS_CONTROL_C_EXIT; the
    // integration reports it as 130, as a POSIX shell does.
    type_line(mgr, id, "cmd /c exit -1073741510").await;
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    let stopped = loop {
        let found = marks
            .journal(10)
            .into_iter()
            .find(|r| !r.running && r.command.as_deref() == Some("cmd /c exit -1073741510"));
        if let Some(r) = found {
            break r;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no record for the stopped command; screen: {:?}",
            mgr.screen_text(id, 50)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(stopped.exit_code, Some(130));

    let outcome = mgr
        .exec(id, exec_opts("echo agent-$(2+3)"))
        .await
        .expect("exec");
    assert_eq!(outcome.mode, ExecMode::Integrated);
    assert_eq!(outcome.record.exit_code, Some(0));
    assert!(
        outcome.record.output.contains("agent-5"),
        "{:?}",
        outcome.record.output
    );

    mgr.kill(id).expect("kill failed");
    wait_gone(mgr, id).await;
}

/// Without integration, execs fall back to the sentinel line in the
/// shell's own language and still carry the output and the exit code.
#[tokio::test]
async fn sentinel_execs_in_plain_powershell_and_cmd() {
    for (shell, ready, command, output, code) in [
        (
            powershell(),
            "PS ",
            "echo ps-$(3*3); cmd /c exit 4",
            "ps-9",
            4,
        ),
        (
            Some(vec!["cmd.exe".to_string()]),
            ">",
            "echo cmd-out & cmd /c exit 5",
            "cmd-out",
            5,
        ),
    ] {
        let (mgr, id) = mgr_spawn(opts(shell));
        wait_screen(&mgr, &id, ready).await;
        let outcome = match mgr.exec(&id, exec_opts(command)).await {
            Ok(o) => o,
            Err(e) => panic!("{command}: {e}; screen: {:?}", mgr.screen_text(&id, 50)),
        };
        assert_eq!(outcome.mode, ExecMode::Sentinel);
        assert_eq!(outcome.record.exit_code, Some(code), "{command}");
        assert!(
            outcome.record.output.contains(output),
            "{command}: {:?}",
            outcome.record.output
        );
        mgr.kill(&id).expect("kill failed");
        wait_gone(&mgr, &id).await;
    }
}

fn mgr_spawn(o: crate::SpawnOpts) -> (std::sync::Arc<SessionManager>, String) {
    let mgr = SessionManager::new();
    let id = mgr.spawn(o).expect("spawn failed").id;
    (mgr, id)
}

/// A program with windows of its own that stays up without showing one:
/// `wscript.exe` (a Windows-subsystem image, unlike `cscript.exe`) running a
/// script that only sleeps. Written to a temp file the test owns.
fn sleeping_script() -> std::path::PathBuf {
    let path = chimaera_core::test_support::temp_path(format!(
        "chimaera-pty-gui-{}-{}.vbs",
        std::process::id(),
        chimaera_core::generate_token()
    ));
    std::fs::write(&path, "WScript.Sleep 120000\r\n").expect("write the script");
    path
}

/// A terminal whose program starts a windowed program (`Start-Process`,
/// which never waits for it) and a console one attached to the terminal
/// (`ping -t` with `-NoNewWindow`), prints both pids and waits on the ping.
fn opener(script: &std::path::Path) -> Option<Vec<String>> {
    let command = format!(
        "$w = Start-Process wscript.exe -ArgumentList '\"{}\"' -PassThru; \
         $p = Start-Process ping.exe -ArgumentList '-t','127.0.0.1' -NoNewWindow -PassThru; \
         Write-Host \"pids=$($w.Id),$($p.Id);\"; Wait-Process -Id $p.Id",
        script.display()
    );
    Some(vec![
        "powershell.exe".to_string(),
        "-NoLogo".to_string(),
        "-NoProfile".to_string(),
        "-Command".to_string(),
        command,
    ])
}

/// The `(windowed, console)` pids [`opener`] printed.
fn opened_pids(screen: &str) -> Option<(u32, u32)> {
    let rest = screen.split("pids=").nth(1)?;
    let (w, p) = rest.split(';').next()?.split_once(',')?;
    Some((w.trim().parse().ok()?, p.trim().parse().ok()?))
}

/// Ends the processes a test started that are meant to outlive their
/// terminal, however the test ends.
struct Reap(Vec<u32>);

impl Drop for Reap {
    fn drop(&mut self) {
        for &pid in &self.0 {
            chimaera_core::proc::kill_pid(pid);
        }
    }
}

/// Whether `pid` is gone within `limit`.
async fn ends_within(pid: u32, limit: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + limit;
    while chimaera_core::proc::pid_alive(pid) {
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    true
}

/// How long a console program may take to end after its console closed:
/// Windows gives its handler for the close event up to 5 s.
const HANGUP_END: Duration = Duration::from_secs(10);

/// Closing a terminal is its hangup, as on Unix: the console program
/// attached to it ends, and a program with windows started from it (an
/// editor, a browser, `Start-Process notepad`) lives on.
#[tokio::test]
async fn a_closed_terminal_ends_its_console_programs_and_spares_windowed_ones() {
    let script = sleeping_script();
    let (mgr, id) = mgr_spawn(opts(opener(&script)));
    let screen = wait_screen(&mgr, &id, "pids=").await;
    let (windowed, console) = opened_pids(&screen).expect("pids on screen");
    let _reap = Reap(vec![windowed, console]);
    assert!(chimaera_core::proc::pid_alive(console), "ping not running");

    mgr.kill(&id).expect("kill failed");
    wait_gone(&mgr, &id).await;
    assert!(
        ends_within(console, HANGUP_END).await,
        "the console program outlived its terminal"
    );
    assert!(
        chimaera_core::proc::pid_alive(windowed),
        "the windowed program died with its terminal"
    );
}

/// A terminal hung up the moment it started (a tab closed at once, a test's
/// state dropped) leaves nothing running: the console's close never reaches
/// a program still starting, so its host is ended once the programs have had
/// their time. Several at once, since the close is lost only when it lands in
/// a program's first milliseconds; each pid is checked after the settle.
#[tokio::test]
async fn a_terminal_hung_up_while_its_program_starts_leaves_nothing_running() {
    let mgr = SessionManager::new();
    let mut pids = Vec::new();
    for _ in 0..6 {
        let info = mgr.spawn(opts(powershell())).expect("spawn failed");
        mgr.session(&info.id).expect("session present").hang_up();
        pids.push(info.pid.expect("a pid"));
    }
    let _reap = Reap(pids.clone());
    for pid in pids {
        assert!(
            ends_within(pid, crate::console::CLOSE_SETTLE + HANGUP_END).await,
            "{pid} outlived its terminal's hangup"
        );
    }
}

/// Set on the copy of this test binary that [`daemon_ends`] starts as a
/// stand-in daemon: `graceful` or `crash`.
const DAEMON_HELPER_ENV: &str = "CHIMAERA_TEST_PTY_DAEMON_HELPER";
/// The script [`opener`] starts, passed to that helper.
const DAEMON_HELPER_SCRIPT_ENV: &str = "CHIMAERA_TEST_PTY_DAEMON_SCRIPT";

/// Not a test of its own: a no-op unless [`DAEMON_HELPER_ENV`] is set, when
/// it is a daemon that owns one terminal running [`opener`]. It prints the
/// two pids, then either stops as a planned daemon stop does
/// (`hang_up_all_for_exit`, then exit) or waits to be killed outright.
#[tokio::test]
#[ignore = "a fixture daemon_ends starts"]
async fn daemon_helper() {
    let Some(how) = std::env::var_os(DAEMON_HELPER_ENV) else {
        return;
    };
    let script = std::env::var_os(DAEMON_HELPER_SCRIPT_ENV).expect("the script");
    let (mgr, id) = mgr_spawn(opts(opener(std::path::Path::new(&script))));
    let screen = wait_screen(&mgr, &id, "pids=").await;
    let (windowed, console) = opened_pids(&screen).expect("pids on screen");
    // libtest may already have written `test … ... ` on this line.
    println!("\nPIDS={windowed},{console};");
    if how == "graceful" {
        mgr.hang_up_all_for_exit();
        std::process::exit(0);
    }
    tokio::time::sleep(TIMEOUT).await;
}

/// Run [`daemon_helper`], end it `how`, and return the pids it printed.
async fn daemon_ends(how: &str, script: &std::path::Path) -> (u32, u32) {
    use std::io::{BufRead, BufReader};
    let exe = std::env::current_exe().expect("test binary");
    let mut helper = std::process::Command::new(exe)
        .args([
            "--exact",
            "tests::windows::daemon_helper",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(DAEMON_HELPER_ENV, how)
        .env(DAEMON_HELPER_SCRIPT_ENV, script)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn the helper");
    let stdout = BufReader::new(helper.stdout.take().expect("stdout"));
    // Read up to the pids, never to the end: the terminal's programs may
    // hold a copy of the helper's stdout.
    let pids = tokio::task::spawn_blocking(move || {
        stdout
            .lines()
            .map_while(Result::ok)
            .find_map(|line| opened_pids(&line.replace("PIDS=", "pids=")))
    })
    .await
    .expect("read the helper")
    .expect("the helper's pids");
    if how == "crash" {
        let _ = helper.kill();
    }
    let _ = tokio::task::spawn_blocking(move || helper.wait()).await;
    pids
}

/// A planned daemon stop (a restart, an update) hangs its terminals up as
/// it exits: the console program ends and the windowed one lives on.
#[tokio::test]
async fn a_planned_daemon_stop_spares_windowed_programs() {
    let script = sleeping_script();
    let (windowed, console) = daemon_ends("graceful", &script).await;
    let _reap = Reap(vec![windowed, console]);
    assert!(
        ends_within(console, HANGUP_END).await,
        "the console program outlived the daemon"
    );
    assert!(
        chimaera_core::proc::pid_alive(windowed),
        "the windowed program died with the daemon"
    );
}

/// A daemon killed outright (a crash, a forced kill) leaves nothing of its
/// terminals behind: the job ends both, the windowed program included.
#[tokio::test]
async fn a_killed_daemon_ends_everything_its_terminals_started() {
    let script = sleeping_script();
    let (windowed, console) = daemon_ends("crash", &script).await;
    let _reap = Reap(vec![windowed, console]);
    assert!(
        ends_within(console, HANGUP_END).await,
        "the console program outlived a killed daemon"
    );
    assert!(
        ends_within(windowed, HANGUP_END).await,
        "the windowed program outlived a killed daemon"
    );
}
