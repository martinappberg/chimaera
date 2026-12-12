//! Unix only: SIGHUP is a Unix signal (a Windows daemon is stopped in-band).
//! A `chimaera serve` whose terminal goes away (SIGHUP) stops the way
//! SIGTERM stops it: exit 0 with its manifest removed, which only the graceful
//! stop does (a killed daemon leaves it behind). A daemon that started with
//! SIGHUP ignored (`--daemonize`, `nohup`) keeps ignoring it.
#![cfg(unix)]
#![allow(
    clippy::disallowed_methods,
    reason = "integration tests spawn the binary under test directly"
)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use nix::sys::signal::{kill, signal, SigHandler, Signal};
use nix::unistd::Pid;

struct Daemon {
    child: Child,
    home: PathBuf,
}

impl Daemon {
    /// `chimaera serve` on a home of its own, once it answers HTTP and its
    /// shutdown signals are being listened for.
    fn start(test: &str, ignore_sighup: bool) -> Daemon {
        let home = chimaera_core::test_support::temp_path(format!(
            "chimaera-serve-hangup-{test}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&home).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_chimaera"));
        cmd.arg("serve")
            .env("CHIMAERA_HOME", &home)
            .env_remove("PORT")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if ignore_sighup {
            // SAFETY: only `signal(2)` runs between fork and exec, which is
            // async-signal-safe; `SigIgn` installs no handler.
            unsafe {
                cmd.pre_exec(|| {
                    signal(Signal::SIGHUP, SigHandler::SigIgn)
                        .map(drop)
                        .map_err(std::io::Error::from)
                });
            }
        }
        let mut child = cmd.spawn().expect("spawn chimaera serve");
        let (port_tx, port_rx) = mpsc::channel();
        let out = child.stdout.take().unwrap();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if let Some(port) = line
                    .split("listening on ")
                    .nth(1)
                    .and_then(|rest| rest.trim().rsplit(':').next()?.parse::<u16>().ok())
                {
                    let _ = port_tx.send(port);
                }
            }
        });
        let port = port_rx
            .recv_timeout(Duration::from_secs(60))
            .expect("the daemon never said where it listens");
        let deadline = Instant::now() + Duration::from_secs(60);
        while !answers(port) {
            assert!(Instant::now() < deadline, "the daemon never answered");
            assert!(
                child.try_wait().unwrap().is_none(),
                "the daemon exited while starting"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        // The signal futures install their handlers on their first poll, as
        // serving starts; a SIGHUP before that takes the default action and
        // kills the daemon. SIGTERM's is installed in every case, SIGHUP's
        // only where it isn't ignored.
        let mut wanted = vec![Signal::SIGTERM];
        if !ignore_sighup {
            wanted.push(Signal::SIGHUP);
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            match caught(child.id(), &wanted) {
                Some(true) => break,
                Some(false) => {
                    assert!(
                        Instant::now() < deadline,
                        "the daemon never installed its signal handlers"
                    );
                    std::thread::sleep(Duration::from_millis(20));
                }
                // No procfs (macOS): give the futures their first poll.
                None => {
                    std::thread::sleep(Duration::from_millis(500));
                    break;
                }
            }
        }
        Daemon { child, home }
    }

    fn signal(&self, sig: Signal) {
        kill(Pid::from_raw(self.child.id() as i32), sig).unwrap();
    }

    fn exits_within(&mut self, secs: u64) -> Option<std::process::ExitStatus> {
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return Some(status);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn data(&self, name: &str) -> PathBuf {
        self.home.join("data").join(name)
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn answers(port: u16) -> bool {
    let Ok(mut conn) = TcpStream::connect(("127.0.0.1", port)) else {
        return false;
    };
    let _ = conn.set_read_timeout(Some(Duration::from_secs(5)));
    if conn.write_all(b"GET / HTTP/1.0\r\n\r\n").is_err() {
        return false;
    }
    let mut first = [0u8; 4];
    conn.read_exact(&mut first).is_ok() && &first == b"HTTP"
}

/// Whether `pid` has a handler installed for every one of `signals`, read
/// from the caught-signal mask in `/proc/<pid>/status`. `None` where there
/// is no procfs to read it from.
fn caught(pid: u32, signals: &[Signal]) -> Option<bool> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let mask = status
        .lines()
        .find_map(|line| line.strip_prefix("SigCgt:"))
        .and_then(|hex| u64::from_str_radix(hex.trim(), 16).ok())?;
    Some(
        signals
            .iter()
            .all(|&sig| mask & (1u64 << (sig as i32 - 1)) != 0),
    )
}

fn exists(path: &Path) -> bool {
    path.try_exists().unwrap_or(false)
}

#[test]
fn a_hangup_is_a_graceful_stop() {
    let mut daemon = Daemon::start("stop", false);
    assert!(
        exists(&daemon.data("manifest.json")),
        "no manifest while serving"
    );
    daemon.signal(Signal::SIGHUP);
    let status = daemon
        .exits_within(30)
        .expect("still running 30 s after SIGHUP");
    assert!(status.success(), "SIGHUP ended the daemon with {status:?}");
    assert!(
        !exists(&daemon.data("manifest.json")),
        "the graceful stop removes the manifest"
    );
}

#[test]
fn a_daemon_started_with_sighup_ignored_ignores_it() {
    let mut daemon = Daemon::start("ignored", true);
    daemon.signal(Signal::SIGHUP);
    assert!(
        daemon.exits_within(2).is_none(),
        "a daemon started like `--daemonize` must survive a hangup"
    );
    daemon.signal(Signal::SIGTERM);
    let status = daemon
        .exits_within(30)
        .expect("still running 30 s after SIGTERM");
    assert!(status.success(), "SIGTERM ended the daemon with {status:?}");
    assert!(!exists(&daemon.data("manifest.json")));
}
