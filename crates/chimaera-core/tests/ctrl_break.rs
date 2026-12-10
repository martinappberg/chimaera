//! Windows: `proc::terminate_pid` reaches a child spawned with
//! `TREE_CREATION_FLAGS` as Ctrl+Break, from a process without a console,
//! which is how the daemon runs. The test runs itself again detached
//! (`DETACHED_CREATION_FLAGS`, no console), so the console `cargo test` may
//! have is never touched.
#![cfg(windows)]
#![allow(
    clippy::disallowed_methods,
    reason = "a test; every spawn here goes through proc::command"
)]

use std::io::{BufRead, BufReader};
use std::os::windows::process::CommandExt;
use std::process::Stdio;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use chimaera_core::proc;

/// Set in the detached copy of this test: it runs the scenario.
const AS_DAEMON: &str = "CHIMAERA_TEST_CTRL_BREAK_DETACHED";

#[test]
fn terminate_pid_sends_ctrl_break_into_the_childs_own_console() {
    if std::env::var_os(AS_DAEMON).is_some() {
        return break_a_witness();
    }
    let exe = std::env::current_exe().expect("test binary");
    let mut copy = proc::command(exe);
    copy.args([
        "--exact",
        "terminate_pid_sends_ctrl_break_into_the_childs_own_console",
        "--nocapture",
        "--test-threads=1",
    ])
    .env(AS_DAEMON, "1")
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .creation_flags(proc::DETACHED_CREATION_FLAGS);
    let out = copy.output().expect("run the detached copy");
    assert!(
        out.status.success(),
        "the detached copy failed: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Set in the console child that [`break_witness`] is: it reports the break.
const AS_WITNESS: &str = "CHIMAERA_TEST_CTRL_BREAK_WITNESS";
/// What the witness prints once its handler is installed, and when a break
/// reached it. Plain words of this file's own: no program's localized output.
const READY: &str = "witness: ready";
const BROKEN: &str = "witness: break";

static BROKEN_IN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

unsafe extern "system" fn on_ctrl(kind: u32) -> i32 {
    use windows_sys::Win32::System::Console::CTRL_BREAK_EVENT;
    if kind == CTRL_BREAK_EVENT {
        BROKEN_IN.store(true, std::sync::atomic::Ordering::Release);
        return 1;
    }
    0
}

/// Not a test of its own (ignored): the child the real test starts. It
/// installs a Ctrl+Break handler, says so, and prints when a break arrived.
#[test]
#[ignore = "a fixture terminate_pid_sends_ctrl_break_into_the_childs_own_console starts"]
fn break_witness() {
    use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
    if std::env::var_os(AS_WITNESS).is_none() {
        return;
    }
    // SAFETY: `on_ctrl` is a plain handler that only stores a flag.
    assert_ne!(unsafe { SetConsoleCtrlHandler(Some(on_ctrl), 1) }, 0);
    println!("\n{READY}");
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if BROKEN_IN.load(std::sync::atomic::Ordering::Acquire) {
            println!("\n{BROKEN}");
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn break_a_witness() {
    assert!(
        !proc::terminate_pid(std::process::id()),
        "never this process itself"
    );
    let exe = std::env::current_exe().expect("test binary");
    let mut child = proc::command(exe)
        .args([
            "--exact",
            "break_witness",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(AS_WITNESS, "1")
        .creation_flags(proc::TREE_CREATION_FLAGS)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn the witness");
    let tree = proc::ProcessTree::adopt(child.id()).expect("adopt");
    let (lines, seen) = mpsc::channel();
    let stdout = child.stdout.take().expect("stdout");
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if lines.send(line).is_err() {
                break;
            }
        }
    });
    let wait_for = |what: &str| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match seen.recv_timeout(left) {
                Ok(line) if line.contains(what) => return true,
                Ok(_) => {}
                Err(_) => return false,
            }
        }
        false
    };
    assert!(wait_for(READY), "the witness never installed its handler");
    assert!(proc::terminate_pid(child.id()), "the break was not sent");
    let arrived = wait_for(BROKEN);
    tree.kill();
    let _ = child.wait();
    assert!(arrived, "the witness never saw the break");
}
