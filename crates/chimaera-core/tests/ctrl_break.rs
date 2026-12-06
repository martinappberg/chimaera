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
        return break_a_ping();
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

fn break_a_ping() {
    assert!(
        !proc::terminate_pid(std::process::id()),
        "never this process itself"
    );
    // ping prints "Control-Break" (and keeps going) on each break: a witness
    // that the break arrived, with no handler of our own to write.
    let mut child = proc::command("ping.exe")
        .args(["-n", "30", "127.0.0.1"])
        .creation_flags(proc::TREE_CREATION_FLAGS)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn ping");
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
    // Its first reply: ping is running and has its handler in place.
    assert!(wait_for("127.0.0.1:"), "ping never replied");
    assert!(proc::terminate_pid(child.id()), "the break was not sent");
    let arrived = wait_for("Control-Break");
    tree.kill();
    let _ = child.wait();
    assert!(arrived, "ping never saw the break");
}
