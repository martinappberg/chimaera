//! `chimaera agent-hook` run as an agent runs it: the real binary, so the
//! status line's detached post (a copy of this binary) is the real one,
//! which the server crate's unit tests can't start.
#![allow(
    clippy::disallowed_methods,
    reason = "integration tests spawn under the test runner's console"
)]

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const EXE: &str = env!("CARGO_BIN_EXE_chimaera");

/// The tests take turns: a timed run must not share the machine with
/// another test starting shells.
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A daemon that reads the post but never answers: the status line ends
/// without waiting for it (and, on Unix, prints the user's own line), its
/// output ends with it (the copy holds none of its pipes), and the post
/// still arrives.
#[test]
fn the_status_line_never_waits_for_a_stalled_daemon() {
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let dir = chimaera_core::test_support::temp_path("chimaera-hook-detached");
    std::fs::create_dir_all(&dir).unwrap();
    let header = dir.join("s-int1-statusline.hdr");
    std::fs::write(&header, "Authorization: Bearer STALLKEY\n").unwrap();
    let input = br#"{"model":{"id":"opus"}}"#;

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (posted, request) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        conn.set_read_timeout(Some(Duration::from_secs(10))).ok();
        let mut got = Vec::new();
        let mut chunk = [0u8; 4096];
        while let Ok(n) = conn.read(&mut chunk) {
            got.extend_from_slice(&chunk[..n]);
            if n == 0 || got.ends_with(b"}}") {
                break;
            }
        }
        posted
            .send((String::from_utf8_lossy(&got).into_owned(), Instant::now()))
            .ok();
        // Never answers; the copy gives up at its own budget.
        std::thread::sleep(Duration::from_secs(5));
    });

    // A freshly linked binary's first start can take seconds (a virus
    // scanner's first look on Windows): started once before the timed run.
    let warm = Command::new(EXE)
        .args(["agent-hook", "statusline"])
        .output()
        .unwrap();
    assert_eq!(warm.status.code(), Some(2), "{warm:?}");

    let mut command = Command::new(EXE);
    command
        .args(["agent-hook", "statusline", "--port", &port.to_string()])
        .args(["--session", "s-int1", "--header"])
        .arg(&header);
    #[cfg(unix)]
    {
        let user = dir.join("s-int1-statusline.user");
        std::fs::write(&user, "printf 'line:'; cat").unwrap();
        command.arg("--passthrough-file").arg(&user);
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    // Reads stdout and stderr to their end, as an agent does.
    let output = child.wait_with_output().unwrap();
    let ended = Instant::now();

    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let (request, arrived) = request.recv_timeout(Duration::from_secs(10)).unwrap();
    // Timed from the post's arrival, not the start, so no process start
    // (the hook's, the detached copy's, a virus scan of either) counts. A
    // hook that waited for the post would end the post's whole 2 s budget
    // after it arrived; one that doesn't ends at most a shell start after
    // it, or before it. A second either side of the line.
    let after = ended.saturating_duration_since(arrived);
    assert!(
        after < Duration::from_secs(1),
        "ended {after:?} after the post"
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    if cfg!(unix) {
        assert_eq!(stdout, "line:{\"model\":{\"id\":\"opus\"}}\n");
    } else {
        assert_eq!(stdout, "");
    }

    assert!(
        request.starts_with("POST /api/v1/agent-events/s-int1?event=statusline HTTP/1.1\r\n"),
        "{request}"
    );
    assert!(
        request.contains("\r\nAuthorization: Bearer STALLKEY\r\n"),
        "{request}"
    );
    assert!(request.ends_with(std::str::from_utf8(input).unwrap()));
}

/// Windows: the user's own status line runs through the shell that ran the
/// command, as the agent runs it: Git Bash's syntax under Git Bash,
/// PowerShell's under PowerShell. The command rides its file, so quotes,
/// `$(…)` and backslashes reach that shell as written.
#[cfg(windows)]
#[test]
fn the_users_line_runs_in_the_shell_that_ran_the_command() {
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let dir = chimaera_core::test_support::temp_path("chimaera-hook-shells");
    std::fs::create_dir_all(&dir).unwrap();
    let header = dir.join("s-int2-statusline.hdr");
    std::fs::write(&header, "Authorization: Bearer K\n").unwrap();
    let user = dir.join("s-int2-statusline.user");
    // Nothing listens: the post fails quietly, the line still renders.
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let exe = EXE.replace('\\', "/");
    let header_arg = header.to_str().unwrap().replace('\\', "/");
    let user_arg = user.to_str().unwrap().replace('\\', "/");
    let hook = format!(
        "\"{exe}\" agent-hook statusline --port {port} --session s-int2 --header \"{header_arg}\" \
         --passthrough-file \"{user_arg}\""
    );
    let input = "{\"model\":{\"id\":\"opus\"},\"cwd\":\"C:\\\\a b\"}";
    let run = |shell: &str, args: &[&str]| {
        let mut child = Command::new(shell)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8_lossy(&output.stdout)
            .trim_end()
            .to_string()
    };

    // One untimed start of each shell first. A fresh CI VM's first Windows
    // PowerShell 5.1 took about 30 s across the two launches of one run, and
    // that is the VM warming up, not the line under test.
    let warm = |shell: &str, args: &[&str]| {
        Command::new(shell)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .ok();
    };
    let system = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    let powershell = system.join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    warm(
        powershell.to_str().unwrap(),
        &[
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "'{}' | ConvertFrom-Json | Out-Null",
        ],
    );
    std::fs::write(
        &user,
        "$j = [Console]::In.ReadToEnd() | ConvertFrom-Json\n\"ps: $($j.model.id) in $($j.cwd)\"",
    )
    .unwrap();
    assert_eq!(
        run(
            powershell.to_str().unwrap(),
            &[
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                &format!("& {hook}")
            ],
        ),
        "ps: opus in C:\\a b"
    );

    let bash = r"C:\Program Files\Git\bin\bash.exe";
    if std::path::Path::new(bash).exists() {
        warm(bash, &["-c", "true"]);
        std::fs::write(&user, "j=$(cat); printf 'sh:%s' \"${j:0:22}\"").unwrap();
        assert_eq!(run(bash, &["-c", &hook]), "sh:{\"model\":{\"id\":\"opus\"}");
    }
}

/// `agent-hook build-id` is how a daemon checks its pinned copy before any
/// command names it: the binary says its own build and exits 0.
#[test]
fn the_binary_says_its_build() {
    let output = Command::new(EXE)
        .args(["agent-hook", "build-id"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        chimaera_core::BUILD_ID
    );
}

/// The daemon's own check on a pinned copy, run for real: a copy of this
/// build under a build-named folder passes; a program that runs but says
/// something else, and a file that is no program, do not.
#[test]
fn only_a_copy_of_this_build_passes_the_pin_check() {
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let dir = chimaera_core::test_support::temp_path("chimaera-hook-pin-check");
    let builds = dir.join("builds").join(chimaera_core::BUILD_ID);
    std::fs::create_dir_all(&builds).unwrap();
    let name = std::path::Path::new(EXE).file_name().unwrap();
    let copy = builds.join(name);
    std::fs::copy(EXE, &copy).unwrap();
    assert!(chimaera_server::agent_hook_runs_as_this_build(&copy));

    // This test binary: it runs `agent-hook build-id` as test filters,
    // matches none, exits 0 and prints its harness's summary.
    let other = std::env::current_exe().unwrap();
    assert!(!chimaera_server::agent_hook_runs_as_this_build(&other));

    let not_a_program = builds.join(if cfg!(windows) { "text.exe" } else { "text" });
    std::fs::write(&not_a_program, "not a program").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&not_a_program, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert!(!chimaera_server::agent_hook_runs_as_this_build(
        &not_a_program
    ));
}

/// Windows: the status line command naming a pinned copy (under a home with
/// a space and an apostrophe, a build-named folder) means the same through
/// Git Bash, `cmd.exe /d /s /c` (Node's `shell: true`) and PowerShell, and
/// each renders the user's line.
#[cfg(windows)]
#[test]
fn a_pinned_copy_runs_through_every_shell() {
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let dir = chimaera_core::test_support::temp_path("chimaera-hook-pinned");
    let builds = dir
        .join("O'Brien x")
        .join(".chimaera")
        .join("builds")
        .join(chimaera_core::BUILD_ID);
    std::fs::create_dir_all(&builds).unwrap();
    let pinned = builds.join("chimaera.exe");
    std::fs::hard_link(EXE, &pinned)
        .or_else(|_| std::fs::copy(EXE, &pinned).map(|_| ()))
        .unwrap();
    let header = dir.join("s-int3-statusline.hdr");
    std::fs::write(&header, "Authorization: Bearer K\n").unwrap();
    let user = dir.join("s-int3-statusline.user");
    std::fs::write(&user, "echo pinned").unwrap();
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let hook = chimaera_server::agent_hook_statusline_command(
        &pinned,
        port,
        "s-int3",
        &header,
        Some(&user),
    )
    .unwrap();
    assert!(
        hook.contains(r#"O"'"Brien" "x/.chimaera/builds/"#),
        "{hook}"
    );

    let run = |shell: &str, args: &[&str], raw: Option<&str>| {
        let mut command = Command::new(shell);
        command.args(args);
        if let Some(raw) = raw {
            use std::os::windows::process::CommandExt;
            command.raw_arg(raw);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(b"{}").unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{shell}: {output:?}");
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    };
    let system = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    let cmd = system.join(r"System32\cmd.exe");
    assert_eq!(
        run(
            cmd.to_str().unwrap(),
            &[],
            Some(&format!("/d /s /c \"{hook}\""))
        ),
        "pinned"
    );
    let powershell = system.join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    assert_eq!(
        run(
            powershell.to_str().unwrap(),
            &["-NoProfile", "-NonInteractive", "-Command", &hook],
            None
        ),
        "pinned"
    );
    let bash = r"C:\Program Files\Git\bin\bash.exe";
    if std::path::Path::new(bash).exists() {
        assert_eq!(run(bash, &["-c", &hook], None), "pinned");
    }
}

/// Windows: an agent ends a status line run that a newer repaint replaced
/// (`taskkill /T`, which finds only processes whose parent still runs);
/// a process the user's line left behind its exited shell ends with the
/// run, not 30 s later or never.
#[cfg(windows)]
#[test]
fn a_superseded_run_takes_its_lines_orphans_along() {
    use std::io::BufRead;
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let dir = chimaera_core::test_support::temp_path("chimaera-hook-orphan");
    std::fs::create_dir_all(&dir).unwrap();
    let header = dir.join("s-int4-statusline.hdr");
    std::fs::write(&header, "Authorization: Bearer K\n").unwrap();
    let user = dir.join("s-int4-statusline.user");
    // Through cmd.exe (no shell ran this test's hook): `start /b` leaves a
    // PowerShell behind cmd, which exits at once.
    std::fs::write(
        &user,
        "start \"\" /b powershell -NoProfile -NonInteractive -Command \"$PID; Start-Sleep 60\"",
    )
    .unwrap();
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let mut hook = Command::new(EXE)
        .args(["agent-hook", "statusline", "--port", &port.to_string()])
        .args(["--session", "s-int4", "--header"])
        .arg(&header)
        .arg("--passthrough-file")
        .arg(&user)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    hook.stdin.take().unwrap().write_all(b"{}").unwrap();
    let mut first = String::new();
    std::io::BufReader::new(hook.stdout.take().unwrap())
        .read_line(&mut first)
        .unwrap();
    let orphan: u32 = first.trim().parse().unwrap();
    assert!(chimaera_core::proc::pid_alive(orphan));

    hook.kill().unwrap();
    hook.wait().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while chimaera_core::proc::pid_alive(orphan) {
        assert!(
            Instant::now() < deadline,
            "the line's {orphan} outlived its run"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}
