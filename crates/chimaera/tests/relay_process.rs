//! `chimaera relay` as a real process, driven over its stdin and stdout the
//! way the one ssh connection drives it — without ssh. The protocol itself is
//! covered in `chimaera-remote`; this is the process: the hidden subcommand,
//! real pipes, and that it goes away (with what it started) when its input
//! closes.
#![allow(
    clippy::disallowed_methods,
    reason = "integration tests spawn under the test runner's console"
)]

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use chimaera_remote::relay::bootstrap::probe_line;
use chimaera_remote::relay::Client;
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};

/// The binary under test. On Windows a copy of it: a running `.exe` cannot
/// be replaced, and the build output is shared with other builds.
fn chimaera(test: &str) -> PathBuf {
    let built = PathBuf::from(env!("CARGO_BIN_EXE_chimaera"));
    if !cfg!(windows) {
        return built;
    }
    let dir = chimaera_core::test_support::temp_path(format!(
        "chimaera-relay-process-{test}-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let copy = dir.join("chimaera.exe");
    std::fs::copy(&built, &copy).unwrap();
    copy
}

/// The binary under test in a folder of its own on every platform, for the
/// tests of what a relay leaves beside itself.
fn chimaera_alone(test: &str) -> PathBuf {
    if cfg!(windows) {
        return chimaera(test);
    }
    let dir = chimaera_core::test_support::temp_path(format!(
        "chimaera-relay-process-{test}-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let copy = dir.join("chimaera");
    std::fs::copy(env!("CARGO_BIN_EXE_chimaera"), &copy).unwrap();
    copy
}

/// The files of copies under way in `dir`.
fn staged(dir: &std::path::Path) -> Vec<String> {
    let names = std::fs::read_dir(dir).unwrap().flatten();
    names
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".part-"))
        .collect()
}

/// Start a copy to `dest` that stops half way, and wait for its file. The
/// returned end keeps the copy's source open.
async fn half_a_copy(
    client: &std::sync::Arc<Client>,
    dest: &std::path::Path,
) -> tokio::io::DuplexStream {
    let (mut feed, body) = tokio::io::duplex(64 * 1024);
    feed.write_all(&[7u8; 40_000]).await.unwrap();
    tokio::spawn({
        let client = std::sync::Arc::clone(client);
        let dest = dest.to_str().unwrap().to_string();
        async move { client.put(body, &dest).await }
    });
    let dir = dest.parent().unwrap();
    for _ in 0..2400 {
        if !staged(dir).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        staged(dir).len(),
        1,
        "the copy is written beside its target"
    );
    feed
}

fn relay(exe: &PathBuf) -> Child {
    Command::new(exe)
        .arg("relay")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("chimaera relay did not start")
}

/// A command line for the shell the relay runs commands through here.
fn line(sh: &str, cmd: &str) -> String {
    if cfg!(unix) {
        format!("sh -c '{sh}'")
    } else {
        cmd.to_string()
    }
}

async fn exited(child: &mut Child, secs: u64) -> std::process::ExitStatus {
    tokio::time::timeout(Duration::from_secs(secs), child.wait())
        .await
        .expect("chimaera relay was still running")
        .unwrap()
}

#[tokio::test]
async fn probe_prints_the_protocol_versions_and_exits() {
    let exe = chimaera("probe");
    let out = Command::new(&exe)
        .args(["relay", "--probe"])
        .stdin(Stdio::null())
        .output()
        .await
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), probe_line());
}

#[tokio::test]
async fn it_serves_commands_over_its_pipes_and_exits_when_its_input_closes() {
    let exe = chimaera("serve");
    let mut child = relay(&exe);
    let stdin = child.stdin.take().unwrap();
    let stdout = BufReader::new(child.stdout.take().unwrap());
    let client = Client::connect(stdout, stdin).await.unwrap();
    assert_eq!(client.theirs.version, env!("CARGO_PKG_VERSION"));

    let out = client
        .exec(
            &line(
                "echo out; echo err >&2; exit 7",
                "echo out& echo err 1>&2& exit /b 7",
            ),
            None,
            1 << 20,
            1 << 20,
        )
        .await
        .unwrap();
    assert_eq!(out.close.code, Some(7));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "out");
    assert_eq!(String::from_utf8_lossy(&out.stderr).trim(), "err");

    // Stdin a megabyte past the window, and all of it back.
    let body: Vec<u8> = (0..1_300_000u32).map(|i| b'a' + (i % 26) as u8).collect();
    let mut lines = Vec::with_capacity(body.len() + body.len() / 64);
    for chunk in body.chunks(64) {
        lines.extend_from_slice(chunk);
        lines.push(b'\n');
    }
    let out = client
        .exec(&line("cat", "findstr x*"), Some(&lines), 4 << 20, 1 << 20)
        .await
        .unwrap();
    assert_eq!(out.close.code, Some(0));
    let back: Vec<u8> = out.stdout.into_iter().filter(|b| *b != b'\r').collect();
    assert_eq!(back.len(), lines.len());
    assert!(back == lines);

    client.ping().await.unwrap();

    // The client goes away: the relay has no reason to stay.
    client.shutdown("done");
    drop(client);
    assert!(exited(&mut child, 10).await.success());
}

#[tokio::test]
async fn what_it_started_ends_with_it() {
    let exe = chimaera("hangup");
    let mut child = relay(&exe);
    let stdin = child.stdin.take().unwrap();
    let stdout = BufReader::new(child.stdout.take().unwrap());
    let client = Client::connect(stdout, stdin).await.unwrap();
    let sleeper = line(
        "echo $$; exec sleep 60",
        "powershell -NoProfile -Command \"$PID; Start-Sleep 60\"",
    );
    let mut running = client.spawn(&sleeper).await.unwrap();
    let mut out = running.stdout.take().unwrap();
    let mut pid = String::new();
    let mut byte = [0u8; 1];
    while out.read(&mut byte).await.unwrap() == 1 && byte[0] != b'\n' {
        pid.push(byte[0] as char);
    }
    let pid: u32 = pid.trim().parse().expect("the command's pid");
    assert!(chimaera_core::proc::pid_alive(pid));

    client.shutdown("the link dropped");
    assert!(exited(&mut child, 10).await.success());
    let gone = async {
        while chimaera_core::proc::pid_alive(pid) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), gone)
        .await
        .expect("the command outlived the relay that ran it");
}

#[tokio::test]
async fn a_copy_cut_off_with_the_connection_is_gone_when_the_relay_has_exited() {
    let exe = chimaera("put-cut");
    let mut child = relay(&exe);
    let stdin = child.stdin.take().unwrap();
    let stdout = BufReader::new(child.stdout.take().unwrap());
    let client = std::sync::Arc::new(Client::connect(stdout, stdin).await.unwrap());
    let dir = chimaera_core::test_support::temp_path(format!(
        "chimaera-relay-process-put-cut-to-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let dest = dir.join("chimaera");
    std::fs::write(&dest, b"the build in use").unwrap();
    let _feed = half_a_copy(&client, &dest).await;

    // The link drops mid-copy. Once the process is gone nothing is left to
    // remove the file, so it is gone by then.
    client.shutdown("the link dropped");
    assert!(exited(&mut child, 10).await.success());
    assert_eq!(staged(&dir), Vec::<String>::new());
    assert_eq!(std::fs::read(&dest).unwrap(), b"the build in use");
}

#[tokio::test]
async fn what_a_killed_relay_was_copying_is_removed_by_the_next_relay() {
    let exe = chimaera_alone("put-killed");
    let dir = exe.parent().unwrap().to_path_buf();
    let dest = dir.join("chimaera-sent");
    let mut child = relay(&exe);
    let stdin = child.stdin.take().unwrap();
    let stdout = BufReader::new(child.stdout.take().unwrap());
    let client = std::sync::Arc::new(Client::connect(stdout, stdin).await.unwrap());
    let _feed = half_a_copy(&client, &dest).await;

    // Killed outright: it removes nothing.
    child.kill().await.unwrap();
    assert_eq!(staged(&dir).len(), 1);

    // The next relay installed there does, before it serves anything.
    let mut next = relay(&exe);
    let stdin = next.stdin.take().unwrap();
    let stdout = BufReader::new(next.stdout.take().unwrap());
    let client = Client::connect(stdout, stdin).await.unwrap();
    assert_eq!(staged(&dir), Vec::<String>::new());
    assert!(!dest.exists(), "half a copy never takes its target's name");
    client.shutdown("done");
    drop(client);
    assert!(exited(&mut next, 10).await.success());
}

#[tokio::test]
async fn anything_but_a_hello_ends_it_with_an_error_and_runs_nothing() {
    let exe = chimaera("garbage");
    let mut child = relay(&exe);
    let mut stdin = child.stdin.take().unwrap();
    // What a person typing at it, or a wrong program on the other end, sends.
    stdin
        .write_all(b"GET / HTTP/1.1\r\nHost: example\r\n\r\n")
        .await
        .unwrap();
    stdin.flush().await.unwrap();
    // No handshake came first here, so the bound also covers the process
    // starting: a freshly copied exe on a busy Windows machine takes seconds.
    let status = exited(&mut child, 60).await;
    assert!(!status.success());
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .await
        .unwrap();
    assert!(stderr.contains("relay"), "{stderr}");
}
