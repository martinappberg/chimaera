//! The terminal bridge (`chimaera relay-terminal`) as a real process on a
//! real pty, a ConPTY on Windows (there through `cmd.exe /d /c`, as the app
//! starts it): what the console layer does, which only a real terminal
//! shows. Raw input, both directions, a resize, and the remote status as its
//! own. The endpoint is the real one; the remote terminal behind it is the
//! test's.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chimaera_remote::terminal_bridge::{self, BoxFuture, PtyInput, RemotePty, Size};
use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, oneshot};

/// How long the bridge may take to come up. Its first start after a build
/// can be slow for reasons that are not the bridge's: an antivirus reads a
/// new debug executable of a hundred megabytes whole before it runs (seconds
/// to a minute on Windows). The app's bridge is the running app's own
/// executable, long since read.
const FIRST_START: Duration = Duration::from_secs(180);

struct Typed {
    typed: mpsc::UnboundedSender<Vec<u8>>,
    sizes: mpsc::UnboundedSender<Size>,
}

impl PtyInput for Typed {
    fn write<'a>(&'a self, bytes: &'a [u8]) -> BoxFuture<'a, Result<(), String>> {
        let _ = self.typed.send(bytes.to_vec());
        Box::pin(async { Ok(()) })
    }

    fn resize(&self, size: Size) {
        let _ = self.sizes.send(size);
    }
}

/// What the pty shows, collected on a thread as it arrives; answers the
/// cursor-position query a ConPTY asks at start (the daemon does that for
/// its sessions).
fn screen(
    mut reader: Box<dyn Read + Send>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
) -> Arc<Mutex<Vec<u8>>> {
    let shown = Arc::new(Mutex::new(Vec::new()));
    std::thread::spawn({
        let shown = Arc::clone(&shown);
        move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                if buf[..n].windows(4).any(|w| w == b"\x1b[6n") {
                    let _ = writer.lock().unwrap().write_all(b"\x1b[1;1R");
                }
                shown.lock().unwrap().extend_from_slice(&buf[..n]);
            }
        }
    });
    shown
}

async fn until(what: &str, done: impl Fn() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "no {what} in 20 s"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_bridge_carries_a_real_terminal_raw_both_ways_and_exits_with_the_remote_status() {
    let home = chimaera_core::test_support::temp_path(format!(
        "chimaera-relay-terminal-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&home).unwrap();
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_chimaera"));
    // The bridge finds its ticket in its runtime dir, which follows
    // CHIMAERA_HOME: the endpoint writes there.
    let tickets = home.join("run").join("terminal-tickets");

    let (typed_tx, mut typed) = mpsc::unbounded_channel();
    let (sizes_tx, mut sizes) = mpsc::unbounded_channel();
    let (asked_tx, asked) = oneshot::channel();
    let (end, ended) = oneshot::channel::<Result<i32, String>>();
    let (mut far_output, output) = tokio::io::duplex(64 * 1024);
    let ticket = terminal_bridge::serve_in(&tickets, FIRST_START, move |size| {
        let _ = asked_tx.send(size);
        async move {
            Ok(RemotePty {
                output: Box::new(output),
                input: Box::new(Typed {
                    typed: typed_tx,
                    sizes: sizes_tx,
                }),
                ended: Box::pin(async move { ended.await.unwrap_or(Err("dropped".into())) }),
                hold: Box::new(()),
            })
        }
    })
    .await
    .unwrap();

    let pty = native_pty_system()
        .openpty(PtySize {
            rows: 30,
            cols: 100,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let mut cmd = if cfg!(windows) {
        let mut cmd = CommandBuilder::new("cmd.exe");
        cmd.args(["/d", "/c"]);
        cmd.arg(&exe);
        cmd
    } else {
        CommandBuilder::new(&exe)
    };
    cmd.arg("relay-terminal");
    cmd.args(&ticket.args()[1..]);
    cmd.env("CHIMAERA_HOME", &home);
    cmd.env_remove("CHIMAERA_RUNTIME_DIR");
    let mut child = pty.slave.spawn_command(cmd).unwrap();
    drop(pty.slave);
    let writer = Arc::new(Mutex::new(pty.master.take_writer().unwrap()));
    let shown = screen(pty.master.try_clone_reader().unwrap(), Arc::clone(&writer));

    let size = tokio::time::timeout(FIRST_START, asked)
        .await
        .expect("the bridge never connected")
        .unwrap();
    assert_eq!(
        size,
        Size {
            cols: 100,
            rows: 30
        }
    );

    // Raw: no echo, no line editing, and ^C is a byte like any other.
    let keys = "ab\x03\x1b[A\u{e9}\r";
    writer.lock().unwrap().write_all(keys.as_bytes()).unwrap();
    let mut got = Vec::new();
    while got.len() < keys.len() {
        let more = tokio::time::timeout(Duration::from_secs(20), typed.recv())
            .await
            .unwrap_or_else(|_| panic!("typed so far: {:?}", String::from_utf8_lossy(&got)))
            .unwrap();
        got.extend(more);
    }
    assert_eq!(String::from_utf8_lossy(&got), keys);

    pty.master
        .resize(PtySize {
            rows: 40,
            cols: 120,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let resized = tokio::time::timeout(Duration::from_secs(20), sizes.recv())
        .await
        .expect("no resize reached the far end")
        .unwrap();
    assert_eq!(
        resized,
        Size {
            cols: 120,
            rows: 40
        }
    );

    far_output
        .write_all("\x1b[1mhello-from-the-login-node \u{e9}\x1b[0m\r\n".as_bytes())
        .await
        .unwrap();
    let text = || String::from_utf8_lossy(&shown.lock().unwrap()).into_owned();
    until("output", || {
        text().contains("hello-from-the-login-node \u{e9}")
    })
    .await;
    assert!(
        !text().contains("ab"),
        "the bridge echoed what was typed: {}",
        text()
    );

    drop(far_output);
    end.send(Ok(7)).unwrap();
    let status = tokio::task::spawn_blocking(move || child.wait().unwrap())
        .await
        .unwrap();
    assert_eq!(status.exit_code(), 7, "{}", text());
}
